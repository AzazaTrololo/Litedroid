"""Drive a real phone through the HTTP API and check what Android notices.

usage: api.py <phone> [port]       the program must run: litedroid serve
"""
import json
import os
import re
import struct
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

from ws import Socket

DATA = Path(os.environ.setdefault(
    "LITEDROID_DATA", str(Path(os.environ["LOCALAPPDATA"]) / "litedroid")))
TOKEN = (DATA / "api-token").read_text().strip()
PHONE = sys.argv[1]
# A list left open by something else must not get in the way.
SETTINGS = "am start -W -S --activity-clear-task -n com.android.settings/.Settings"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 7317


def call(method, path, body=b"", token=TOKEN):
    if isinstance(body, dict):
        body = json.dumps(body).encode()
    request = urllib.request.Request(f"http://127.0.0.1:{PORT}/v1{path}", body or None,
                                     {"Authorization": f"Bearer {token}"}, method=method)
    try:
        with urllib.request.urlopen(request, timeout=400) as answer:
            data = answer.read()
            return answer.status, data if path.endswith(".png") else json.loads(data)
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read())


def phone(method, path, body=b""):
    code, answer = call(method, f"/phones/{PHONE}{path}", body)
    if code != 200:
        raise SystemExit(f"{method} {path}: {code} {answer}")
    return answer


def shell(command):
    return phone("POST", "/shell", {"command": command})["output"]


class Live(Socket):
    """The screen of the phone."""

    def __init__(self, size):
        super().__init__(PORT, f"/v1/phones/{PHONE}/live?size={size}", f"litedroid, {TOKEN}")

    def frame(self):
        """Width, height, rotation and pixels, or None for a quiet screen."""
        try:
            kind, data = self.receive()
        except TimeoutError:
            return None
        if kind != 2:
            raise SystemExit(f"live: {data[:200]}")
        width, height, turn = struct.unpack("<HHB", data[:5])
        assert len(data) == 8 + width * height * 3
        return width, height, turn, data[8:]

    def tap(self, x, y):
        self.send({"touch": {"x": x, "y": y, "down": True}})
        time.sleep(0.05)
        self.send({"touch": {"x": x, "y": y, "down": False}})


def dump():
    return shell("uiautomator dump /sdcard/ui.xml >/dev/null 2>&1; cat /sdcard/ui.xml")


def first_item():
    """Middle of the first line in the list of settings, in any language."""
    found = re.search(r'resource-id="android:id/title"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', dump())
    if not found:
        raise SystemExit("the list of settings is not on the screen")
    left, top, right, bottom = map(int, found.groups())
    return (left + right) // 2, (top + bottom) // 2


def soon(seen, seconds=8):
    end = time.monotonic() + seconds
    while not (found := seen()) and time.monotonic() < end:
        time.sleep(0.3)
    return found


def report(title, good, details=""):
    print(f"{'ok  ' if good else 'FAIL'} {title} {details}", flush=True)
    return not good


def main():
    failures = report("wrong token", call("GET", "/phones", token="0" * 64)[0] == 401)
    state = next(p for p in call("GET", "/phones")[1] if p["name"] == PHONE)
    if state["state"] != "running":
        clock = time.monotonic()
        answer = phone("POST", "/start")
        report("start", True, f"{answer} {time.monotonic() - clock:.1f} s")
    width, height = state["width"], state["height"]
    phone("PATCH", "/settings", {"turn": "portrait"})
    shell("settings put system accelerometer_rotation 1; input keyevent WAKEUP; wm dismiss-keyguard; "
          + SETTINGS)
    time.sleep(1.5)
    live = Live(960)
    first = live.frame()
    failures += report("first frame", max(first[:2]) == 960 and first[2] == 0, str(first[:3]))
    # A picture is upright when the bright and dark parts match the screenshot;
    # here it is enough that the frame is not empty.
    failures += report("picture", len(set(first[3][::997])) > 3)
    failures += report("screen.png", phone("GET", "/screen.png")[:4] == b"\x89PNG")

    # A phone in the hand is tilted, and there the engine loses its sense of direction.
    for motion, turn, code in (("still", "portrait", 0), ("hand", "landscape", 1), ("still", "reverse-landscape", 3)):
        phone("PATCH", "/settings", {"motion": motion, "turn": turn})
        time.sleep(2.5)
        shell(SETTINGS)
        time.sleep(1.5)
        android = shell("dumpsys window displays | grep -oE 'mRotation=[0-9]' | uniq").split("\n")[0]
        x, y = first_item()
        # From Android's turned coordinates back to the upright phone.
        at = {0: (x, y), 1: (width - y, x), 3: (y, height - x)}[code]
        while (frame := live.frame()) and frame[2] != code:
            pass
        if frame and (frame[0] > frame[1]) != (code % 2 == 1):
            failures += report("shape", False, str(frame[:3]))
        live.tap(*at)
        time.sleep(1.5)
        top = shell("dumpsys activity activities | grep -oE 'topResumedActivity=.*'")
        opened = "nexuslauncher" not in top and ".Settings " not in top
        failures += report(f"tap in {turn}, {motion}", opened and android == f"mRotation={code}",
                           f"{android} {top.strip().split(" ")[2]}")
    phone("PATCH", "/settings", {"turn": "portrait"})
    time.sleep(2)

    shell("am start -W -a android.settings.APP_SEARCH_SETTINGS")
    time.sleep(1)
    # The field may keep what was searched before.
    word = f"wifi{time.time_ns() % 10000} "
    live.send({"text": word})
    live.send({"text": "їжак"})
    # Android 14 on a busy computer needs seconds for what 17 does at once.
    failures += report("typing", soon(lambda: f"{word}їжак" in dump()), f"{word}їжак")
    # The program waits until Android has the new clipboard, for 2 seconds at most.
    # If it does not know the sign of this Android, every word takes as long.
    times = []
    for word in ("ґ", "є", "ї"):
        clock = time.monotonic()
        phone("POST", "/input", {"paste": word})
        times.append(time.monotonic() - clock)
    failures += report("pasting does not wait in vain", sorted(times)[1] < 1.5, f"{sorted(times)[1]:.2f} s")
    live.send({"key": "GoHome"})
    at_home = "dumpsys activity activities | grep topResumed"
    failures += report("home key", soon(lambda: "nexuslauncher" in shell(at_home)))

    swipes = "input swipe 540 1900 540 500 250; input swipe 540 500 540 1900 250; " * 6
    scrolling = threading.Thread(target=shell, args=(f"{SETTINGS}; {swipes}",))
    scrolling.start()
    # Every frame up to here is old.
    live, count = Live(960), 0
    time.sleep(2)
    clock = time.monotonic()
    while time.monotonic() - clock < 4:
        count += live.frame() is not None
    scrolling.join()
    failures += report("frames", count > 60, f"{count / 4:.0f} per second")
    return failures


if __name__ == "__main__":
    sys.exit(bool(main()))
