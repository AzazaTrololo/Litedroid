"""Does a device profile survive reboot, cold start and snapshot?"""
import argparse
import json
import time

import emu
import lab
import props

FILES = ["/system/build.prop", "/system_ext/etc/build.prop", "/product/etc/build.prop",
         "/vendor/build.prop", "/odm/etc/build.prop", "/vendor/odm/etc/build.prop",
         "/vendor_dlkm/etc/build.prop", "/system_dlkm/etc/build.prop"]
WARNING = "Mismatched fingerprints"


def root(phone):
    phone.adb("root", check=False)
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        if phone.adb("shell", "id -u", check=False).strip() == "0":
            return
        time.sleep(1)
    raise RuntimeError("adb root is not available on this image")


def make_writable(phone):
    """Use the documented developer flow; it may need one reboot."""
    for _ in range(3):
        root(phone)
        print(phone.adb("remount", timeout=180, check=False).strip())
        test = "touch /system/.lab && rm /system/.lab && echo WRITABLE"
        if "WRITABLE" in phone.adb("shell", test, check=False):
            return
        phone.reboot()
    raise RuntimeError("system partitions stay read-only")


def write_profile(phone, profile):
    changed = []
    local = lab.DATA / f"{phone.name}.prop"
    for path in FILES:
        if phone.adb("shell", f"[ -f {path} ] && echo yes", check=False).strip() != "yes":
            continue
        old = phone.adb("exec-out", "cat", path).replace("\r\n", "\n")
        new = props.apply_profile(old, profile)
        if new == old:
            continue
        local.write_bytes(new.encode("utf-8"))
        phone.adb("push", local, "/data/local/tmp/new.prop")
        # Redirecting keeps the owner, mode and SELinux label of the original.
        phone.adb("shell", f"cat /data/local/tmp/new.prop > {path}")
        if phone.adb("exec-out", "cat", path).replace("\r\n", "\n") != new:
            raise RuntimeError(f"{path} was not written correctly")
        changed.append(path)
    if not changed:
        raise RuntimeError("no build.prop contained device identity")
    local.unlink()
    phone.adb("shell", "rm /data/local/tmp/new.prop; sync")
    return changed


def probe(phone):
    phone.adb("logcat", "-c", check=False)
    phone.adb("shell", "am start -W -n dev.litedroid.probe/.Probe")
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        for line in phone.adb("logcat", "-d", "-v", "raw", "-s", "LITEPROBE:I").splitlines():
            if line.startswith("{"):
                return json.loads(line)
        time.sleep(1)
    raise RuntimeError("probe app gave no answer")


def check(step, phone, profile, seconds, results):
    # Read before probe(), which clears the log.
    warnings = [line for line in phone.adb("logcat", "-d", check=False).splitlines() if WARNING in line]
    seen = probe(phone)
    want = {"brand": profile.brand, "manufacturer": profile.manufacturer, "model": profile.model,
            "product": profile.name, "device": profile.device}
    wrong = {k: [v, seen[k]] for k, v in want.items() if seen[k] != v}
    prefix = f"{profile.brand}/{profile.name}/{profile.device}:"
    if not seen["fingerprint"].startswith(prefix):
        wrong["fingerprint"] = [prefix, seen["fingerprint"]]
    results.append({"step": step, "ok": not wrong and not warnings, "mismatches": wrong,
                    "warnings": warnings, "seconds": round(seconds, 1), "seen": seen})
    print(step, "OK" if results[-1]["ok"] else f"FAILED {wrong} {warnings}", f"{seconds:.1f}s")


def main():
    cli = argparse.ArgumentParser()
    cli.add_argument("--api", default="android-37.2")
    cli.add_argument("--profile", choices=props.PROFILES, default="pixel8")
    cli.add_argument("--port", type=int, default=5582, help="even; differs between parallel runs")
    opts = cli.parse_args()
    profile = props.PROFILES[opts.profile]
    name = f"s1-{opts.profile}-{opts.api.replace('android-', '').replace('.', '-')}-{int(time.time())}"
    emu.create(emu.Spec(name, opts.api, "google_apis", 1080, 2400, 420, 2048, 2))
    results, changed, error = [], [], None

    def session(steps, **flags):
        phone = emu.Emulator(name, opts.port, **flags)
        phone.start()
        try:
            steps(phone, phone.wait_boot())
        finally:
            phone.stop()

    def prepare(phone, _):
        phone.adb("install", "-r", lab.DATA / "probe" / "probe.apk", timeout=180)
        make_writable(phone)
        changed.extend(write_profile(phone, profile))
        begin = time.monotonic()
        phone.reboot()
        check("reboot", phone, profile, time.monotonic() - begin, results)

    try:
        session(prepare, writable=True)
        session(lambda p, s: check("cold start", p, profile, s, results), writable=True)
        session(lambda p, s: check("before snapshot", p, profile, s, results), writable=True, snapshot=True)
        session(lambda p, s: check("from snapshot", p, profile, s, results), writable=True, snapshot=True)
        session(lambda p, s: check("without writable flag", p, profile, s, results))
    except Exception as failure:  # the partial result is itself a finding
        error = f"{type(failure).__name__}: {failure}"
        print("STOPPED:", error)
    folder = lab.DATA / "results"
    folder.mkdir(parents=True, exist_ok=True)
    target = folder / f"profile-{opts.api}-{opts.profile}.json"
    target.write_text(json.dumps({"instance": name, "changed": changed, "error": error,
                                  "checks": results}, indent=2, ensure_ascii=False), encoding="utf-8")
    print(target)


if __name__ == "__main__":
    main()
