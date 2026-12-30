"""Compare what an app sees on a running phone with its profile and settings.

usage: check.py <phone> [--install]
"""
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DATA = Path(os.environ.setdefault(
    "LITEDROID_DATA", str(Path(os.environ["LOCALAPPDATA"]) / "litedroid")))
PROGRAM = Path(os.environ.get("LITEDROID_PROGRAM", ROOT / "target" / "release" / "litedroid.exe"))
PERMISSIONS = ["ACCESS_FINE_LOCATION", "ACCESS_COARSE_LOCATION", "CAMERA", "READ_PHONE_STATE",
               "READ_PHONE_NUMBERS"]
# In a file, as Android throws lines of its log away while it is busy.
RUN = """answers() { su 0 cat /data/data/dev.litedroid.probe/files/answers 2>/dev/null; }
su 0 rm -f /data/data/dev.litedroid.probe/files/answers
am start -W -n dev.litedroid.probe/.Probe >/dev/null
for i in $(seq 25); do sleep 1; answers | grep -q '^done {' && break; done
answers"""
# TelephonyManager.NETWORK_TYPE_*
GB = 10 ** 9
# What an image for tests promises although nobody has it.
ABSENT = ["android.hardware.uwb", "android.hardware.thread_network",
          "android.hardware.sensor.ambient_temperature", "android.hardware.sensor.relative_humidity",
          "android.software.adoptable_storage"]
GOOGLE_ONLY = ["com.google.android.feature.GOOGLE_BUILD",
               "com.google.android.feature.GOOGLE_EXPERIENCE", "android.hardware.context_hub"]
CELLULAR = {"5g": {20}, "lte": {13, 19}, "3g": {3, 8, 9, 10, 15}}


def litedroid(*args):
    run = subprocess.run([PROGRAM, "--json", *args], capture_output=True, text=True,
                         encoding="utf-8", timeout=400)
    answer = json.loads(run.stdout)
    if "error" in answer:
        raise SystemExit(f"{args[0]}: {answer['error']}")
    return answer


def install(phone):
    litedroid("install", phone, str(DATA / "probe" / "probe.apk"))
    litedroid("shell", phone, "--", ";".join(
        f"pm grant dev.litedroid.probe android.permission.{name}" for name in PERMISSIONS))


def read(phone):
    seen = {}
    for line in litedroid("shell", phone, "--", RUN)["output"].splitlines():
        name, _, text = line.partition(" ")
        if text.startswith("{"):
            seen[name] = json.loads(text)
    return seen


def expected(phone):
    """Pairs of (section.field, wanted value); a set means any of its values."""
    record = json.loads((DATA / "phones" / phone / "phone.json").read_text(encoding="utf-8"))
    state = json.loads((DATA / "phones" / phone / "settings.json").read_text(encoding="utf-8"))
    profile, screen = record["profile"], record["profile"]["screen"]
    device = profile["device"]
    want = {f"build.{ours}": device[theirs] for ours, theirs in dict(
        brand="brand", manufacturer="manufacturer", model="model", product="name",
        device="device", board="board").items()}
    want["build.soc"] = f"{device['soc_manufacturer']} {device['soc_model']}"
    want["build.release"] = str(record["android"])
    want["build.one_fingerprint"] = True
    want.update({f"screen.{key}": screen[key] for key in ("width", "height", "density")})
    # What a phone does not know about its model comes from the engine.
    want["screen.dpi"] = float(screen.get("dpi") or screen["density"])
    want["build.bootloader"] = device.get("bootloader") or "unknown"
    want["build.radio"] = device.get("radio") or "1.0.0.0"
    want["screen.has_cutout"] = bool(screen["emulation"] or screen["cutout"])
    sim = profile.get("sim") or dict(numeric="310260", operator="T-Mobile", number="+15551234567")
    want["sim.sim_operator"] = sim["numeric"]
    if number := (record.get("identity") or {}).get("number") or sim.get("number"):
        want["sim.number"] = number
    if battery := state["battery"]:
        want["battery.level"] = battery["level"]
        # BatteryManager.isCharging() itself lags by minutes, also on real phones.
        want["battery.status"] = {2, 5} if battery["charging"] else 3
    kind = state["network"] or "wifi"
    want["sim.network_operator_name"] = sim["operator"] if kind != "none" else ""
    want["network.connected"] = kind != "none"
    if kind != "none":
        want["network.wifi"] = kind == "wifi"
        want["network.cellular"] = kind != "wifi"
    if kind in CELLULAR:
        want["sim.data_type"] = CELLULAR[kind]
    if state["language"]:
        want["locale.language"] = state["language"]
    if state["timezone"]:
        want["locale.timezone"] = state["timezone"]
    if place := state["place"]:
        want.update({f"location.{key}": place[key]
                     for key in ("latitude", "longitude", "altitude", "speed", "bearing")})
    want["gpu.draws"] = True
    # An older phone has the graphics card of the profile it was made from.
    shelf = {item["device"]["id"]: item.get("gpu") for item in litedroid("profiles")}
    if gpu := profile.get("gpu") or shelf.get(device["id"]):
        want.update({"gpu.vendor": gpu["vendor"], "gpu.renderer": gpu["renderer"]})
    want["motion"] = state["motion"] != "still"
    want["text.recognised"] = "phone"
    return want


def passport(phone, seen):
    """What an app sees of the hardware: pairs of a rule and whether it holds."""
    record = json.loads((DATA / "phones" / phone / "phone.json").read_text(encoding="utf-8"))
    profile = record["profile"]
    if not record.get("storage_gb"):
        return []  # made before there was one
    storage, battery, names = seen["storage"], seen["battery"], seen["sensor_list"]["sensors"]
    sensors = [f"{sensor['name']} / {sensor['vendor']}" for sensor in profile["sensors"]]
    if record["android"] < 15:
        # There is no room for longer names and for more than one maker.
        names = [name.split(" / ")[0] for name in names]
        found = [any(sensor.startswith(name) for name in names) for sensor in sensors]
    else:
        found = [sensor in names for sensor in sensors]
    full = (profile.get("battery") or {}).get("capacity_mah") or 5000
    charge = battery["counter"] / 1000 / full * 100
    google = profile["device"]["brand"].lower() == "google"
    extra = set(ABSENT + ([] if google else GOOGLE_ONLY)) & set(seen["features"]["names"])
    still = [seen[name]["spread"] for name in ("accelerometer", "gyroscope")]
    hardware, audio = profile.get("hardware") or {}, seen["audio"]
    speed = str((hardware.get("cpu_mhz") or 0) * 1000 or seen["build"]["cpu_khz"])
    ram = hardware.get("ram_mb", 0) * 2 ** 20 or seen["build"]["sold_ram"]
    numbers = dict(zip(names, seen["sensor_list"]["numbers"]))
    odd = []
    for sensor in profile["sensors"] if record["android"] >= 15 else []:
        name = f"{sensor['name']} / {sensor['vendor']}"
        told = [float(number) for number in numbers.get(name, "").split()]
        known = [sensor.get(name) for name in ("range", "resolution", "min_delay_us")]
        if sensor["type"] in ("light", "proximity"):
            known[2] = None  # the engine keeps no time between two values of these
        odd += [f"{sensor['name']}: {told}, not {known}"] if told and any(
            real is not None and abs(ours / real - 1) > 1e-4
            for ours, real in zip(told, known)) else []
    # A phone made before stage 16 has none of these.
    newer = [
        (f"a current that changes: {battery['currents']}", len(set(battery["currents"])) > 3),
        (f"an earpiece (1) for calls, a speaker (2) for music, no radio (16): {audio}",
         (audio["call"], audio["music"]) == (1, 2) and 16 not in audio["inputs"]
         and audio["played"] > 0),
        # Android counts 1000 for 1024 here.
        (f"sold with {ram} bytes of memory: {seen['build']['sold_ram']}",
         0.9 < seen["build"]["sold_ram"] / ram <= 1),
    ] if profile["screen"].get("dpi") else []
    return newer + [
        (f"storage of {record['storage_gb']} GB: {storage}",
         # Android rounds up to a size that is sold, but not from 1 TB on.
         (storage["sold_as"] == record["storage_gb"] * GB or record["storage_gb"] > 512)
         and 0.8 < storage["total"] / GB / record["storage_gb"] < 1
         and 0.9 < storage["free"] / GB < 69),
        (f"sensors: {names}", all(found) and not any("Goldfish" in name for name in names)),
        (f"a battery of {full} mAh: {battery}",
         abs(charge - battery["level"]) < 1.5 and 3300 < battery["voltage"] < 4500
         and (battery["current"] < 0) == (battery["status"] == 3)),
        (f"no keyboard: {seen['input']}",
         seen["input"]["keyboard"] == 1 and seen["input"]["navigation"] == 1),
        (f"features that it has not: {extra}", not extra),
        (f"no sensor is quite still: {still}", all(max(spread) > 0 for spread in still)),
        (f"some light: {seen['light']}", seen["light"].get("mean", [0])[0] > 5),
        (f"a processor of {speed} kHz: {seen['build']['cpu_khz']}",
         seen["build"]["cpu_khz"] == speed),
        ("numbers of the sensors: " + ", ".join(odd), not odd),
        (f"memory for one app: {seen['build']['heap_mb']}, {seen['build']['large_heap_mb']}",
         (seen["build"]["heap_mb"], seen["build"]["large_heap_mb"]) == (256, 512)),
    ]


def check(phone):
    seen, want = read(phone), expected(phone)
    if "build" not in seen:
        return seen, ["the test app did not start; is it installed and new? --install"], len(want)
    if "done" not in seen:
        return seen, [f"the test app did not finish in time, the last answer was {list(seen)[-1]}"], len(want)
    build = seen["build"]
    prints = {part.split("=", 1)[1] for part in build["partitions"]} | {build["fingerprint"]}
    build["one_fingerprint"] = len(prints) == 1
    seen["screen"]["has_cutout"] = bool(seen["screen"]["cutout"])
    # Even a phone at rest has some noise, here about 0.04 m/s2 and 0.001 rad/s.
    moving = [max(seen[name].get("spread", [0])) > limit
              for name, limit in (("accelerometer", 0.06), ("gyroscope", 0.005))]
    wrong = []
    for name, value in want.items():
        if name == "motion":
            got = moving
            good = got == [value, value]
        else:
            section, field = name.split(".")
            got = seen.get(section, {}).get(field)
            if isinstance(value, float):
                good = got is not None and abs(got - value) < 0.02
            else:
                good = got in value if isinstance(value, set) else got == value
        if not good:
            wrong.append(f"{name}: wanted {value}, the app sees {got}")
    rules = passport(phone, seen)
    wrong += [rule for rule, holds in rules if not holds]
    return seen, wrong, len(want) + len(rules)


if __name__ == "__main__":
    name = sys.argv[1]
    if "--install" in sys.argv:
        install(name)
    seen, wrong, total = check(name)
    if "--all" in sys.argv:
        print(json.dumps(seen, indent=1, ensure_ascii=False))
    print(f"{name}: {total - len(wrong)} of {total} as expected")
    print("\n".join(f"  {line}" for line in wrong), end="\n" if wrong else "")
    sys.exit(bool(wrong))
