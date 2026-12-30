"""Many phones through the Python client: copies, identifiers, groups, events, load.

usage: many.py <stopped phone> [--keep]

Makes three copies of the phone, about two minutes. The phone itself is only read.
"""
import argparse
import os
import re
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "clients" / "python"))
import check as app  # noqa: E402
from litedroid import Litedroid, LitedroidError  # noqa: E402

DATA = Path(os.environ.setdefault(
    "LITEDROID_DATA", str(Path(os.environ["LOCALAPPDATA"]) / "litedroid")))
PROGRAM = Path(os.environ.get("LITEDROID_PROGRAM", ROOT / "target" / "release" / "litedroid.exe"))
PACKAGE = "dev.litedroid.probe"
FIRST, OTHERS = "s6-first", ["s6-second", "s6-twin"]
SYSTEM = """getprop ro.serialno; settings get secure android_id
su 0 content query --uri content://telephony/siminfo --where 'sim_id>=0' --projection icc_id:imsi | tr ', ' '\\n\\n' | grep ="""
failures = []


def check(what, good, seen=""):
    print(f"{'ok  ' if good else 'FAIL'} {what} {seen}", flush=True)
    if not good:
        failures.append(what)


def timed(what, work):
    begun = time.monotonic()
    result = work()
    print(f"     {what}: {time.monotonic() - begun:.1f} s", flush=True)
    return result


def refused(work, hint):
    try:
        work()
    except LitedroidError as error:
        return hint in str(error)
    return False


def serve():
    server = subprocess.Popen([PROGRAM, "serve", "--port", "7391"], stderr=subprocess.PIPE, text=True)
    server.stderr.readline()
    threading.Thread(target=server.stderr.read, daemon=True).start()
    return server


def lost(phone):
    """Share of packets lost over Wi-Fi, in per cent. A single ping would not
    show that two phones with one address take packets from each other."""
    for _ in range(40):
        try:
            phone.shell("ping -c1 -W1 -I wlan0 8.8.8.8")
            break
        except LitedroidError:
            time.sleep(0.5)
    told = phone.shell("ping -c 25 -i 0.2 -W 2 -I wlan0 8.8.8.8 || true")
    found = re.search(r"([\d.]+)% packet loss", told)
    return float(found[1]) if found else 100.0


def check_network(phones):
    with ThreadPoolExecutor() as pool:
        losses = list(pool.map(lost, phones))
    check(f"{len(phones)} phones do not disturb each other's Wi-Fi", max(losses) <= 8, losses)


def identifiers(phone):
    """What an app sees, and what only Android itself does."""
    seen = {name: value for name, value in app.read(phone.name)["ids"].items()
            if value and value != "hidden" and name != "name"}
    serial, own, *sim = phone.shell(SYSTEM).split()
    # A new phone registers with Google some time after its start.
    registered = phone.shell("for i in $(seq 60); do su 0 cut -d: -f1 "
                             "/data/data/com.google.android.gms/files/checkin_id_token 2>/dev/null && break; sleep 1; done")
    return {**seen, "serial": serial, "own android_id": own, "registration": registered.strip(),
            **dict(line.split("=", 1) for line in sim)}


def check_identifiers(phones):
    with ThreadPoolExecutor() as pool:
        first, second, twin = pool.map(identifiers, phones)
    names = {"android_id", "advertising", "widevine", "number", "serial", "own android_id", "icc_id", "imsi",
             "registration"}
    check("all identifiers are known", all(first.get(name) for name in names),
          sorted(name for name in names if not first.get(name)))
    common = [name for name in first if first[name] == second.get(name)]
    check("a copy shares no identifier", not common, common)
    other = [name for name in first if first[name] != twin.get(name)]
    check("a copy with `same` shares all of them", not other, other)
    told = phones[1].info()["identity"]
    check("the list tells the truth", (told["serial"], told["iccid"]) == (second["serial"], second["icc_id"]), told)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phone")
    parser.add_argument("--keep", action="store_true", help="do not delete the copies")
    args = parser.parse_args()
    server = serve()
    lite = Litedroid("http://127.0.0.1:7391")
    everything, made = [FIRST, *OTHERS], False
    try:
        taken = [phone.name for phone in lite.phones() if phone.name in everything]
        if taken:
            raise SystemExit(f"these phones exist already, delete them first: {', '.join(taken)}")
        made = True
        source = lite.phone(args.phone)
        before = source.info()
        first = timed("copy", lambda: source.copy(FIRST))
        own = first.info()
        check("the copy looks like the original but is another one",
              {**own, "name": args.phone, "identity": before["identity"]} == before
              and own["identity"]["serial"] != (before["identity"] or {}).get("serial"))
        timed("first start of a copy", first.start)
        check_network([first])
        app.install(FIRST)
        app.read(FIRST)  # Android makes identifiers for an app when it asks
        first.shell("echo hello > /sdcard/Download/note.txt")
        check("a running phone is not copied", refused(lambda: first.copy("s6-x"), "running"))
        timed("stop", first.stop)

        with ThreadPoolExecutor() as pool:
            others = timed("two copies at once", lambda: list(pool.map(first.copy, OTHERS, [False, True])))
        phones = [first, *others]
        timed("three phones start together", lambda: lite.start_many(phones))
        for phone in others:
            check(f"{phone.name} has the app and the file",
                  PACKAGE in phone.shell(f"pm list packages {PACKAGE}")
                  and phone.shell("cat /sdcard/Download/note.txt").strip() == "hello")
        check_identifiers(phones)
        lite.host()
        check_network(phones)
        host = lite.host()
        loads = {name: load for name, load in host["phones"].items() if name in everything}
        check("the load is known", all(load["cores"] and load["ram_mb"] > 100 for load in loads.values()), loads)
        small = timed("small picture", lambda: first.screenshot(size=320))
        height = int.from_bytes(small[20:24], "big")
        check("the picture is small", height == 320 and len(small) < 200_000, f"{height} px, {len(small)} bytes")
        timed("three phones stop together", lambda: lite.stop_many(phones))
        timed("three phones start again", lambda: lite.start_many(phones))
        events = lite.request("GET", "/v1/events")["events"][-3:]
        check("they resumed", all(e["answer"]["recovered"] is False and not e["answer"]["warnings"]
                                  and e["seconds"] < 15 for e in events), [e["seconds"] for e in events])
        check_network(phones)
        lite.stop_many(phones)
        check("a group tells about every failure",
              refused(lambda: lite.start_many([FIRST, "s6-ghost"]), "start s6-ghost"))
        lite.stop_many([FIRST])
        check("the original is as it was", source.info() == before)
    finally:
        try:
            left = [phone for phone in lite.phones() if phone.name in everything]
            if made and left and not args.keep:
                lite.stop_many(left)
                lite.delete_many(left)
        finally:
            server.kill()
    print(f"\n{len(failures)} failed" if failures else "\nall ok")
    raise SystemExit(bool(failures))


if __name__ == "__main__":
    main()
