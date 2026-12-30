"""Apply a profile through a copy of the ramdisk; system partitions stay stock.

init reads /system/etc/ramdisk/build.prop before any partition, and does not
derive ro.product.* from partitions when it is already set. The kernel unpacks
concatenated archives, so the extra file is appended to an untouched copy.
"""
import argparse
import json
import struct
import time

import emu
import lab
import props

TARGET = "system/etc/ramdisk/build.prop"


def _entry(number, name, mode, data=b""):
    raw = name.encode() + b"\0"
    fields = [number, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(raw), 0]
    out = b"070701" + b"".join(b"%08x" % f for f in fields) + raw
    out += b"\0" * (-len(out) % 4) + data
    return out + b"\0" * (-len(out) % 4)


def cpio(files):
    folders = sorted({str.join("/", p.split("/")[:i]) for p in files for i in range(1, p.count("/") + 1)})
    items = [(f, 0o40755, b"") for f in folders] + [(p, 0o100644, d) for p, d in files.items()]
    items.append(("TRAILER!!!", 0, b""))
    return b"".join(_entry(900000 + i, *item) for i, item in enumerate(items))


def entries(data):
    at = 0
    while data[at:at + 6] == b"070701":
        size, name_size = int(data[at + 54:at + 62], 16), int(data[at + 94:at + 102], 16)
        start = at + 110 + name_size + (-(at + 110 + name_size) % 4)
        yield data[at + 110:at + 109 + name_size].decode(), data[start:start + size]
        at = start + size + (-(start + size) % 4)


def lz4_legacy(raw):
    """Valid LZ4 legacy frame made of one uncompressed (literal) run."""
    count = len(raw)
    if count < 15:
        head = bytes([count << 4])
    else:
        rest = count - 15
        head = b"\xf0" + b"\xff" * (rest // 255) + bytes([rest % 255])
    block = head + raw
    return struct.pack("<II", 0x184C2102, len(block)) + block


def properties(profile, build):
    values = {f"ro.product.{key}": getattr(profile, key)
              for key in ("brand", "manufacturer", "model", "name", "device")}
    values["ro.build.product"] = profile.device
    values["ro.build.fingerprint"] = f"{profile.brand}/{profile.name}/{profile.device}:{build}"
    return "".join(f"{k}={v}\n" for k, v in values.items())


def main():
    from profile_experiment import check
    cli = argparse.ArgumentParser()
    cli.add_argument("--profile", choices=props.PROFILES, default="pixel8")
    cli.add_argument("--port", type=int, default=5594)
    opts = cli.parse_args()
    api, profile = "android-37.2", props.PROFILES[opts.profile]
    image = lab.SDK / "system-images" / api / "google_apis" / "x86_64"
    stock = props.parse((image / "build.prop").read_text(encoding="utf-8"))
    build = stock["ro.system.build.fingerprint"].split(":", 1)[1]
    name = f"s1-rd-{opts.profile}-{int(time.time())}"
    emu.create(emu.Spec(name, api, "google_apis", 1080, 2400, 420, 2048, 2))
    custom = lab.AVD_HOME / f"{name}.avd" / "ramdisk-profile.img"
    custom.write_bytes((image / "ramdisk.img").read_bytes()
                       + lz4_legacy(cpio({TARGET: properties(profile, build).encode()})))
    extra = ("-ramdisk", str(custom), "-lowram", "-memory", "2048")
    results, error = [], None
    try:
        for step, snapshot in (("first boot", False), ("cold start", False),
                               ("before snapshot", True), ("from snapshot", True)):
            phone = emu.Emulator(name, opts.port, snapshot=snapshot, extra=extra)
            phone.start()
            try:
                seconds = phone.wait_boot()
                if step == "first boot":
                    phone.adb("install", "-r", lab.DATA / "probe" / "probe.apk", timeout=180)
                check(step, phone, profile, seconds, results)
            finally:
                phone.stop()
    except Exception as failure:  # the partial result is itself a finding
        error = f"{type(failure).__name__}: {failure}"
        print("STOPPED:", error)
    target = lab.DATA / "results" / f"ramdisk-{opts.profile}.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps({"instance": name, "error": error, "checks": results},
                                 indent=2, ensure_ascii=False), encoding="utf-8")
    print(target)


if __name__ == "__main__":
    main()
