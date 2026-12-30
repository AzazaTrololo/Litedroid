"""What running phones cost this computer. Leave the computer alone meanwhile.

usage: load.py <phone> [<phone> ...] [--runs 3]

Every run measures the empty computer, the first phone alone, then all of them,
always started from their saved state. Prints the medians. About 4 minutes per run.
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "stage1"))
import metrics  # noqa: E402

PROGRAM = Path(os.environ.get("LITEDROID_PROGRAM", ROOT / "target" / "release" / "litedroid.exe"))
# Windows goes on writing for up to a minute after a phone has closed.
SETTLE, SAMPLE = 50, 15


def litedroid(*args):
    run = subprocess.run([PROGRAM, "--json", *args], capture_output=True, encoding="utf-8")
    answer = json.loads(run.stdout)
    if "error" in answer:
        raise SystemExit(f"{args}: {answer['error']}")
    return answer


def resume(phone):
    started = litedroid("start", phone, "--headless")
    # A phone that has just booted is busy for minutes, and `stop` would save that.
    if started["recovered"] or started["warnings"]:
        raise SystemExit(f"{phone} did not simply resume: {started}; reset it and run again")
    return started["seconds"]


def sample():
    time.sleep(SETTLE)
    cores = metrics.busy_cores(SAMPLE)
    return {**metrics.memory(), "cores": cores}


def one_run(phones):
    empty = sample()
    rows = {}
    try:
        for count, group in ((1, phones[:1]), (len(phones), phones[1:])):
            if not group:
                continue
            seconds = max(resume(phone) for phone in group)
            now = sample()
            rows[count] = {"start_s": seconds,
                           "ram_mb": round(empty["available_mb"] - now["available_mb"]),
                           "commit_mb": round(now["commit_mb"] - empty["commit_mb"]),
                           "cores": round(now["cores"] - empty["cores"], 2)}
    finally:
        for phone in phones:
            litedroid("stop", phone)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phones", nargs="+")
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    runs = []
    for _ in range(args.runs):
        runs.append(one_run(args.phones))
        print(json.dumps(runs[-1]), flush=True)
    for count in runs[0]:
        middle = {key: round(statistics.median(run[count][key] for run in runs), 2)
                  for key in runs[0][count]}
        print(f"{count} running: {middle['ram_mb']:.0f} MB, commit {middle['commit_mb']:.0f} MB, "
              f"{middle['cores']:.2f} cores, start {middle['start_s']:.1f} s")


if __name__ == "__main__":
    main()
