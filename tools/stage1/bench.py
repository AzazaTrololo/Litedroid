"""Measure what one and three idle phones cost the host.

Run on an otherwise idle computer: the numbers are host-wide differences.
"""
import argparse
import json
import time

import emu
import lab
import metrics

API = "android-37.2"
# The engine raises API 37 phones to 4096 MB unless -lowram is given.
MODES = {"light": ("-lowram", "-memory", "2048"), "full": ("-memory", "4096")}
RESULTS = lab.DATA / "results" / "bench.jsonl"
SETTLE, SAMPLE = 30, 10


def prepare(mode, count):
    """Create missing phones and get their slow first boot out of the way."""
    names = [f"s1-bench-{mode}-{i}" for i in range(count)]
    fresh = [n for n in names if not (lab.AVD_HOME / f"{n}.avd").exists()]
    phones = []
    try:
        for i, name in enumerate(fresh):
            emu.create(emu.Spec(name, API, "google_apis", 1080, 2400, 420, 2048, 2))
            phones.append(emu.Emulator(name, 5600 + 2 * i, extra=MODES[mode]))
            phones[-1].start()
        for phone in phones:
            phone.wait_boot()
        if phones:
            time.sleep(60)
    finally:
        for phone in phones:
            phone.stop()
    return names


def sample():
    time.sleep(SETTLE)
    return {**metrics.memory(), "cores": metrics.busy_cores(SAMPLE)}


def measure(mode, names):
    phones = [emu.Emulator(n, 5600 + 2 * i, extra=MODES[mode]) for i, n in enumerate(names)]
    base = sample()
    rows, running = [], []
    try:
        for group in (phones[:1], phones[1:]):
            for phone in group:
                running.append(phone)
                phone.start()
            ready = max(phone.wait_boot() for phone in group)
            now = sample()
            rows.append({"runner": mode, "count": len(running), "ready_s": round(ready, 1),
                         "ram_mb": round(base["available_mb"] - now["available_mb"]),
                         "commit_mb": round(now["commit_mb"] - base["commit_mb"]),
                         "cpu_cores": round(now["cores"] - base["cores"], 2)})
            print(rows[-1], flush=True)
    finally:
        for phone in running:
            phone.stop()
    return rows


def show():
    rows = [json.loads(line) for line in RESULTS.read_text(encoding="utf-8").splitlines()]
    columns = ["runs", "ready_s", "ram_mb", "commit_mb", "cpu_cores"]
    print("| mode | phones | " + " | ".join(columns) + " |")
    print("|---" * (len(columns) + 2) + "|")
    for (mode, count), values in sorted(metrics.summarize(rows).items()):
        print(f"| {mode} | {count} | " + " | ".join(str(values[c]) for c in columns) + " |")


def main():
    cli = argparse.ArgumentParser()
    cli.add_argument("mode", choices=[*MODES, "show"])
    cli.add_argument("--runs", type=int, default=3)
    opts = cli.parse_args()
    if opts.mode != "show":
        RESULTS.parent.mkdir(parents=True, exist_ok=True)
        names = prepare(opts.mode, 3)
        for _ in range(opts.runs):
            with open(RESULTS, "a", encoding="utf-8") as out:
                for row in measure(opts.mode, names):
                    out.write(json.dumps(row) + "\n")
    show()


if __name__ == "__main__":
    main()
