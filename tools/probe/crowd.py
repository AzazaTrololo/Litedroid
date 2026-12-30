"""How many phones work well at once on this computer. Leave the computer alone meanwhile.

usage: crowd.py <phone> <phone> ... [--at 1,4,5,6] [--keep] [--minutes 40]

Phones are added one by one. At every number given with --at all of them rest for a moment and
then open apps and scroll at the same time. About a minute for each number. It ends by itself
when the memory of the computer runs low, and stops all phones it has started. With --keep they
go on running, and the next call measures them again. The memory is counted from its beginning.
With --minutes the phones then work in pairs for so long, and everything that goes wrong is told.
"""
import argparse
import ctypes
import json
import os
import re
import statistics
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from ctypes import wintypes
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "stage1"))
import metrics  # noqa: E402

PROGRAM = Path(os.environ.get("LITEDROID_PROGRAM", ROOT / "target" / "release" / "litedroid.exe"))
SETTLE, REST, LEAST_MB = 15, 8, 2500
SWIPES = "input swipe 540 1800 540 600 200; input swipe 540 600 540 1800 200; " * 8
WORK = f"""for app in com.android.settings/.Settings com.google.android.deskclock/com.android.deskclock.DeskClock \
com.android.chrome/com.google.android.apps.chrome.Main; do
am force-stop ${{app%%/*}}; am start -W -n $app | grep TotalTime; sleep 1; done
am start -W -n com.android.settings/.Settings >/dev/null; sleep 1
dumpsys gfxinfo com.android.settings reset >/dev/null; {SWIPES}
dumpsys gfxinfo com.android.settings | grep -E 'Total frames|Janky frames:|90th percentile' | head -3
input keyevent HOME"""
HOST = "connectivitycheck.gstatic.com"
ONLINE = (rf"printf 'GET /generate_204 HTTP/1.0\r\nHost: {HOST}\r\n\r\n' | timeout 10 nc {HOST} 80 | "
          "head -1 | cut -d' ' -f2")


def litedroid(*args):
    run = subprocess.run([PROGRAM, "--json", *args], capture_output=True, encoding="utf-8")
    return json.loads(run.stdout)


class Hiccups(threading.Thread):
    """How late a timer of an ordinary program comes, in milliseconds."""

    def __init__(self):
        super().__init__(daemon=True)
        self.late, self.on = [], True
        self.start()

    def run(self):
        while self.on:
            begun = time.perf_counter()
            time.sleep(0.005)
            self.late.append((time.perf_counter() - begun - 0.005) * 1000)

    def end(self):
        self.on = False
        self.join()
        return round(max(self.late))


def work(phone):
    begun = time.monotonic()
    answer = litedroid("shell", phone, "--", WORK)
    text = answer.get("output", "")
    opened = [int(value) for value in re.findall(r"TotalTime: (\d+)", text)]
    frames = re.search(r"rendered: (\d+)", text)
    janky = re.search(r"Janky frames: \d+ \(([\d.]+)%", text)
    slow = re.search(r"90th percentile: (\d+)ms", text)
    if len(opened) < 3 or not (frames and janky and slow):
        return {"failed": answer.get("error", text[-300:])}
    return {"open_ms": sum(opened), "frames": int(frames[1]), "janky": float(janky[1]),
            "p90_ms": int(slow[1]), "seconds": time.monotonic() - begun}


def measure(phones, empty):
    time.sleep(SETTLE)
    rest = metrics.busy_cores(REST)
    calm = metrics.memory()
    hiccups = Hiccups()
    with ThreadPoolExecutor(len(phones) + 1) as pool:
        busy = pool.submit(metrics.busy_cores, 18)
        rows = list(pool.map(work, phones))
        busy = busy.result()
    late, full = hiccups.end(), metrics.memory()
    failed = {phone: row["failed"] for phone, row in zip(phones, rows) if "failed" in row}
    good = [row for row in rows if "failed" not in row]
    middle = {key: [round(statistics.median(row[key] for row in good), 1), round(max(row[key] for row in good), 1)]
              for key in ("open_ms", "janky", "p90_ms", "seconds")} if good else {}
    return {"phones": len(phones), "rest_cores": round(rest, 2), "busy_cores": round(busy, 1),
            "rest_ram_mb": round(empty["available_mb"] - calm["available_mb"]),
            "busy_ram_mb": round(empty["available_mb"] - full["available_mb"]),
            "commit_mb": round(full["commit_mb"] - empty["commit_mb"]),
            "left_mb": round(full["available_mb"]), "late_ms": late, **middle, "failed": failed}


def windows(phones):
    """GDI objects of each engine: every hidden window of the graphics driver has some. About 200 is
    normal; when they go on growing, the phone gets slow."""
    names = "|".join(map(re.escape, phones))
    script = ("Get-CimInstance Win32_Process -Filter \"Name like 'qemu-system%'\" | % { "
              f"if ($_.CommandLine -match ' @?({names})( |$)') {{ $Matches[1] + ' ' + $_.ProcessId }} }}")
    run = subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, encoding="utf-8",
                         errors="replace")
    count, kernel = ctypes.WinDLL("user32").GetGuiResources, ctypes.WinDLL("kernel32")
    count.argtypes, kernel.CloseHandle.argtypes = [wintypes.HANDLE, wintypes.DWORD], [wintypes.HANDLE]
    kernel.OpenProcess.restype, found = wintypes.HANDLE, {}
    for name, pid in (line.split() for line in run.stdout.splitlines() if line.strip()):
        if handle := kernel.OpenProcess(0x0400, False, int(pid)):
            found[name] = count(handle, 0)
            kernel.CloseHandle(handle)
    return found


def stay(phones, minutes):
    """Pairs of phones work in turn. Tells about every failure, and once in a while how it goes."""
    end, turn, failures, times, least = time.monotonic() + minutes * 60, 0, 0, [], 10 ** 6
    while time.monotonic() < end:
        pair = [phones[turn % len(phones)], phones[(turn + 1) % len(phones)]]
        turn += 2
        with ThreadPoolExecutor(2) as pool:
            for phone, row in zip(pair, pool.map(work, pair)):
                if "failed" in row:
                    failures += 1
                    print(f"{time.strftime('%H:%M:%S')} FAIL {phone} {row['failed']}", flush=True)
                else:
                    times.append(row["open_ms"])
        least = min(least, metrics.memory()["available_mb"])
        if turn % (len(phones) * 5) < 2:
            net = {phone: litedroid("shell", phone, "--", ONLINE).get("output", "no answer").strip()
                   for phone in phones}
            lost = {phone: said for phone, said in net.items() if said != "204"}
            failures += len(lost)
            print(f"{time.strftime('%H:%M:%S')} rounds {turn // 2}, opened in {statistics.median(times):.0f} ms, "
                  f"slowest {max(times)}, least free {least:.0f} MB, commit {metrics.memory()['commit_mb']:.0f} MB, "
                  f"windows {max(windows(phones).values(), default=0)}, "
                  f"no internet: {lost or 'nobody'}", flush=True)
            times = []
        time.sleep(5)
    print(f"{turn // 2} rounds, {failures} failures", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("phones", nargs="+")
    parser.add_argument("--at", default="1,4,5,6")
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("--minutes", type=float, default=0)
    args = parser.parse_args()
    numbers = [int(number) for number in args.at.split(",")]
    empty, running = metrics.memory(), []
    before = {phone["name"] for phone in litedroid("list") if phone["state"] == "running"}
    print("median and worst of all phones; empty computer:", {k: round(v) for k, v in empty.items()}, flush=True)
    try:
        for phone in args.phones[:max(numbers)]:
            running.append(phone)
            if phone in before:
                if len(running) in numbers:
                    print(json.dumps(measure(running, empty)), flush=True)
                continue
            started = litedroid("start", phone, "--headless")
            if "error" in started:
                print(f"{phone}: {started['error']}")
                running.pop()
                break
            print(f"{phone}: {started['seconds']} s {'booted ' if started['recovered'] else ''}"
                  f"{started['warnings'] or ''}", flush=True)
            if len(running) in numbers:
                print(json.dumps(measure(running, empty)), flush=True)
            if metrics.memory()["available_mb"] < LEAST_MB:
                print(f"less than {LEAST_MB} MB left, no more phones")
                break
        if args.minutes:
            stay(running, args.minutes)
    finally:
        with ThreadPoolExecutor() as pool:
            list(pool.map(lambda phone: litedroid("stop", phone), [] if args.keep else running))


if __name__ == "__main__":
    sys.exit(main())
