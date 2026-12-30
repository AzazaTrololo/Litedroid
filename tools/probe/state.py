"""Change everything a phone can change and check that apps notice.

usage: state.py <phone> <commands|restart|cold|reboot|root>
"""
import json
import subprocess
import sys
import time
from pathlib import Path

import check
from check import litedroid

PICTURES = check.DATA / "probe"
MARK = "/sdcard/litedroid-check.txt"
COMMANDS = {
    "battery": [("--level", "42", "--charging"), ("--level", "9")],
    "gps": [("--point", "50.4501,30.5234", "--altitude", "150", "--speed", "36", "--bearing", "90"),
            ("--point", "-33.8568,151.2153")],
    "motion": [("--mode", "hand"), ("--mode", "walk"), ("--mode", "still")],
    "locale": [("--language", "de-DE", "--timezone", "Asia/Tokyo"),
               ("--language", "uk-UA", "--timezone", "Europe/Kyiv")],
    "network": [("--type", "5g"), ("--type", "lte"), ("--type", "3g"), ("--type", "none"),
                ("--type", "wifi")],
}


def pictures():
    """Two plain pictures and a video; colours are easy to recognise."""
    red, blue, green = (PICTURES / name for name in ("red.png", "blue.jpg", "green.mp4"))
    for path, colour, extra in ((red, "red", ["-frames:v", "1"]), (blue, "blue", ["-frames:v", "1"]),
                                (green, "green", ["-t", "2", "-pix_fmt", "yuv420p"])):
        if not path.exists():
            subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                            f"color={colour}:s=1280x960:r=15", *extra, path], check=True)
    # Limited-range YUV has red high in V, blue high in U, green low in both.
    return [(red, lambda u, v: v > 180), (blue, lambda u, v: u > 180),
            (green, lambda u, v: u < 110 and v < 110)]


def report(phone, title, problems, clock):
    print(f"{phone} {title}: {'ok' if not problems else problems} ({time.monotonic() - clock:.1f} s)",
          flush=True)
    return len(problems)


def verify(phone, title, clock):
    _, wrong, _ = check.check(phone)
    return report(phone, title, wrong, clock)


def camera(phone):
    failures = 0
    for path, expected in pictures():
        clock = time.monotonic()
        litedroid("camera", phone, "--picture", str(path))
        seen = check.read(phone).get("camera", {})
        colours = [tuple(int(part[1:]) for part in q.split()[1:]) for q in seen.get("quarters", [])]
        good = len(colours) == 4 and all(expected(u, v) for u, v in colours)
        failures += report(phone, f"camera {path.name}", [] if good else [str(seen)], clock)
    litedroid("camera", phone, "--default")
    return failures


def boot_id(phone):
    script = "getprop sys.boot_completed; cat /proc/sys/kernel/random/boot_id"
    try:
        return litedroid("shell", phone, "--", script)["output"].split()
    except SystemExit:
        return []


ROOT = """am force-stop dev.litedroid.probe; file=/data/data/dev.litedroid.probe/files/answers; su 0 rm -f $file
am start -W -n dev.litedroid.probe/.Probe >/dev/null
for i in $(seq 60); do su 0 grep '^root ' $file 2>/dev/null && break; sleep 0.3; done
echo "sleeping $(ps -A | grep -c ' sleep$')"; su 0 id -u; mount | grep -c "=/dev/litedroid/"
su 0 sh -c 'ls -d /dev/litedroid /data/local/tmp/litedroid-su 2>/dev/null | wc -l'"""


# What commands leave behind. Only our `su` understands a first word like `-c`.
COMMANDS_OF_ROOT = """alive() { ps -A -o ARGS | grep -c "^sleep $1"; }
su -c 'sleep 1001; true' & sleep 0.5; kill -9 $!; sleep 0.3; echo "closed app: $(alive 1001)"
su -c 'sleep 1002; true' & sleep 0.5; kill -INT $!; wait $!; echo "ctrl+c: $? $(alive 1002)"
echo "output is closed: $(su -c 'sleep 1003 </dev/null >/dev/null 2>&1 & echo yes' | cat) $(alive 1003)"
for i in 1 2 3; do su -s /nothing -c x 2>&1 | true; done; echo "after a closed pipe: $(su -c 'id -u')"
echo "another user from root: $(su -c 'su 2000 -c "id -u"; su 0 id -u' | tr '\n' ' ')"
su -c 'sleep 1004 & setsid sleep 1004 & sleep 1004; true' >/dev/null 2>&1 &
sleep 0.5; echo "for the end: $(alive 1004)" """
EXPECTED = ["closed app: 0", "ctrl+c: 130 0", "output is closed: yes 1", "after a closed pipe: 0", "another user from root: 2000 0 ",
            "for the end: 3"]


def root(phone):
    """Apps get root and lose it again, at once and over restarts."""
    def seen(what, on):
        clock = time.monotonic()
        text = litedroid("shell", phone, "--", ROOT)["output"]
        app, sleeping, own, mounts, files = text.removeprefix("root ").splitlines()
        app = json.loads(app)
        wrong = []
        if app["uid"] != ("0" if on else "none"):
            wrong.append(f"the app is {app}")
        if on and (app["errors"], app["code"], app["words"], app["private_lines"] > "0") != ("complaint", 7, "42", True):
            wrong.append(f"the command went wrong: {app}")
        if sleeping != "sleeping 0":
            wrong.append("a command outlived the app that ended it")
        if own != "0":
            wrong.append("adb has no root any more")
        if (int(mounts), int(files)) != ((1, 1) if on else (0, 0)):
            wrong.append(f"{mounts} mounts and {files} files are there")
        return report(phone, what, wrong, clock)

    def again(*how):
        litedroid("stop", phone)
        warnings = litedroid("start", phone, "--headless", *how)["warnings"]
        return report(phone, f"start {' '.join(how)}", warnings, time.monotonic())

    failures = seen("nobody asked for root", False)
    litedroid("root", phone, "on")
    litedroid("root", phone, "on")
    failures += seen("on", True)
    failures += again() + seen("on after a restart", True)
    litedroid("stop", phone)
    litedroid("root", phone, "off")
    litedroid("start", phone, "--headless")
    failures += seen("switched off while it was stopped", False)
    failures += again("--cold", "--root") + seen("start --cold --root", True)
    clock = time.monotonic()
    lines = litedroid("shell", phone, "--", COMMANDS_OF_ROOT)["output"].splitlines()
    failures += report(phone, "commands of root", [] if lines[:6] == EXPECTED else lines, clock)
    litedroid("root", phone, "off")
    litedroid("root", phone, "off")
    left = litedroid("shell", phone, "--", "ps -A -o ARGS | grep '^sleep 100'; true")["output"]
    failures += report(phone, "nothing runs on", left.splitlines(), clock)
    return failures + seen("off", False)


def main(phone, part):
    if part == "root":
        return root(phone)
    failures, clock = 0, time.monotonic()
    mark = f"written {time.time()}"
    kept = f"cat {MARK}"
    if part == "commands":
        for command, variants in COMMANDS.items():
            for values in variants:
                clock = time.monotonic()
                litedroid(command, phone, *values)
                time.sleep(1.5)
                failures += verify(phone, " ".join((command, *values)), clock)
        failures += camera(phone)
        return failures
    # Whatever was written just before must be there afterwards.
    if part in ("restart", "cold"):
        litedroid("shell", phone, "--", f"echo '{mark}' > {MARK}")
        litedroid("stop", phone)
        print(litedroid("start", phone, "--headless", *(["--cold"] if part == "cold" else [])))
    else:
        litedroid("shell", phone, "--", f"echo '{mark}' > {MARK}")
        before = boot_id(phone)[-1]
        litedroid("shell", phone, "--", "(sleep 1; svc power reboot) >/dev/null 2>&1 &")
        while (now := boot_id(phone))[:1] != ["1"] or now[-1] == before:
            time.sleep(2)
        time.sleep(15)
    if (found := litedroid("shell", phone, "--", kept)["output"].strip()) != mark:
        failures += report(phone, "last written file", [found], clock)
    if part == "reboot":
        # The name of the graphics card is gone until the next start.
        litedroid("stop", phone)
        litedroid("start", phone, "--headless")
    return failures + verify(phone, f"after {part}", clock)


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).parent))
    sys.exit(bool(main(sys.argv[1], sys.argv[2])))
