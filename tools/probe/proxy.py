"""Break the proxy of a phone in every way and check that nothing goes around it.

usage: proxy.py <phone> [full] [helper]     about two minutes; the phone is started and stopped
The proxy is this program itself, on 127.0.0.1. While it is broken, any answer the phone gets
has come through the connection of this computer. The phone saves traffic, with `full` it does
not, and the servers for the downloads of Google are there. `helper` also ends the program between the
phone and the proxy, which freezes the phone, so it is ended by force and boots afresh later.
"""
import json
import os
import random
import re
import socket
import string
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from check import DATA, PROGRAM

PHONE, FULL = sys.argv[1], "full" in sys.argv
LOGIN = (b"probe", "".join(random.choices(string.ascii_letters, k=12)).encode())
WAYS = {
    "works": "the proxy works",
    "offline": "the proxy has lost the internet",
    "silent": "the proxy hangs",
    "cuts": "the proxy cuts everything off",
    "closed": "the proxy is gone",
}
# Each line of an answer is `<what> <proof that it came>`; nothing after the name means no answer.
# The name is new every time, or Android would remember its address. `nc -u` never ends by itself.
ASK = r"""
http='GET / HTTP/1.1\r\nHost: %s\r\nConnection: close\r\n\r\n'
(echo "address $( (printf "$http" 1.1.1.1; sleep 6) | timeout 8 nc -w 6 1.1.1.1 80 2>/dev/null | head -1 | cut -c1-12)") &
(echo "name $( (printf "$http" example.com; sleep 6) | timeout 8 nc -w 6 example.com 80 2>/dev/null | head -1 | cut -c1-12)") &
(echo "lookup $(ping -c1 -W1 NAME.1.1.1.1.sslip.io 2>/dev/null | grep -oE '\(1\.1\.1\.1\)' | head -1)") &
(echo "time $( (printf '\x1b'; head -c 47 /dev/zero; sleep 3) | timeout 4 nc -u 216.239.35.0 123 2>/dev/null | wc -c | grep -v '^0$')") &
(echo "ping $(ping -c2 -W2 8.8.8.8 2>/dev/null | grep -oE '[12] received')") &
(echo "ipv6 $(ping6 -c1 -W2 2001:4860:4860::8888 2>/dev/null | grep -oE '1 received')") &
wait
"""


class Proxy:
    """SOCKS5 with a login."""

    def __init__(self):
        self.way, self.open, self.server = "works", set(), None
        self.port = 0
        self.turn("works")

    def turn(self, way):
        """Change what is wrong with it. Connections from before break off."""
        self.way = way
        for one in list(self.open):
            try:
                one.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        if way == "closed":
            # Wakes the thread that waits in `accept`, which closes it.
            server, self.server = self.server, None
            socket.create_connection(("127.0.0.1", self.port)).close()
            server.close()
        elif not self.server:
            self.server = socket.create_server(("127.0.0.1", self.port))
            self.port = self.server.getsockname()[1]
            threading.Thread(target=self.listen, args=(self.server,), daemon=True).start()

    def listen(self, server):
        while True:
            try:
                client = server.accept()[0]
            except OSError:
                return
            if server is not self.server:
                client.close()
                return
            threading.Thread(target=self.guard, args=(client,), daemon=True).start()

    def guard(self, client):
        self.open.add(client)
        try:
            with client:
                self.serve(client)
        except (OSError, ValueError):
            pass
        finally:
            self.open.discard(client)

    def serve(self, client):
        def take(count):
            data = b""
            while len(data) < count:
                more = client.recv(count - len(data))
                if not more:
                    raise ValueError
                data += more
            return data

        if self.way == "silent":
            while client.recv(4096):
                pass
            return
        take(take(2)[1])
        client.sendall(b"\5\2")
        take(1)
        login = tuple(take(take(1)[0]) for _ in range(2))
        client.sendall(b"\1" + bytes([login != LOGIN]))
        kind = take(4)[3]
        host = socket.inet_ntoa(take(4)) if kind == 1 else take(take(1)[0]).decode()
        port = int.from_bytes(take(2), "big")
        if self.way == "offline":
            client.sendall(b"\5\3\0\1" + bytes(6))
            return
        if self.way == "cuts":
            # Says yes and breaks off with the first data.
            client.sendall(b"\5\0\0\1" + bytes(6))
            client.recv(1)
            return
        try:
            server = socket.create_connection((host, port), 10)
        except OSError:
            client.sendall(b"\5\5\0\1" + bytes(6))
            return
        self.open.add(server)
        server.settimeout(None)
        client.sendall(b"\5\0\0\1" + bytes(6))
        with server:
            back = threading.Thread(target=self.pass_on, args=(server, client), daemon=True)
            back.start()
            self.pass_on(client, server)
            back.join()
        self.open.discard(server)

    @staticmethod
    def pass_on(one, other):
        try:
            while data := one.recv(65536):
                other.sendall(data)
            other.shutdown(socket.SHUT_WR)
        except OSError:
            pass


class Watch:
    """Everything outside this computer that the programs of the phone talk with."""

    def __init__(self):
        self.far, self.on, self.programs = set(), True, {}
        self.thread = threading.Thread(target=self.look, daemon=True)
        self.thread.start()

    def look(self):
        looked = 0
        while self.on:
            # The engine goes out in its first seconds, so it must be known by then.
            if time.monotonic() > looked + 1:
                self.programs.update(programs())
                looked = time.monotonic()
            for line in run("netstat", "-ano").splitlines():
                words = line.split()
                if len(words) < 4 or words[-1] not in self.programs:
                    continue
                # Windows does not tell where UDP goes, so it must not be open to the outside at all.
                end = words[1] if words[0] == "UDP" else words[2]
                if not re.match(r"127\.|\[::1\]|0\.0\.0\.0:0|\[::\]:0", end):
                    self.far.add((self.programs[words[-1]], words[0], end))
            time.sleep(0.15)

    def end(self):
        self.on = False
        self.thread.join()
        return sorted(self.far)


def run(*words, seconds=120, **more):
    try:
        return subprocess.run(words, capture_output=True, text=True, encoding="utf-8", errors="replace",
                              timeout=seconds, **more).stdout or ""
    except subprocess.TimeoutExpired:
        return ""


def litedroid(*words, seconds=400, **more):
    done = subprocess.run([PROGRAM, "--json", *words], capture_output=True, text=True, encoding="utf-8",
                          errors="replace", timeout=seconds, **more)
    return done.returncode == 0, done.stdout or done.stderr


def programs():
    """The engine of the phone, what it has started, and the helper: process number and name."""
    every = json.loads(run("powershell", "-NoProfile", "-Command",
                           "Get-CimInstance Win32_Process -Filter \"Name like 'qemu%' or Name like 'emulator%' or "
                           f"Name like 'netsim%' or Name = '{PROGRAM.name}'\" | "
                           "select ProcessId,Name,CommandLine | ConvertTo-Json") or "[]")
    every = every if isinstance(every, list) else [every]
    own = re.compile(rf"-avd\W+{PHONE}(\s|\"|$)|\brouter 0 .*\b{PHONE}\.avd")
    return {str(one["ProcessId"]): one["Name"] for one in every
            if own.search(one["CommandLine"] or "") or one["Name"].startswith("netsim")}


def report(title, good, details=""):
    print("ok  " if good else "FAIL", title, details, flush=True)
    return 0 if good else 1


def ask(names):
    """What gets an answer in the phone."""
    names.append("".join(random.choices(string.ascii_lowercase, k=12)))
    said = litedroid("shell", PHONE, ASK.replace("NAME", names[-1]))[1]
    said = json.loads(said).get("output", "") if said.startswith("{") else said
    return {line.split(" ", 1)[0] for line in said.splitlines() if line.partition(" ")[2].strip()}


def downloads():
    """Whether the phone knows where Google's apps download from, and Google itself."""
    command = "for name in redirector.gvt1.com dl.google.com www.google.com; do ping -c1 -W1 $name 2>/dev/null | head -1; done"
    said = litedroid("shell", PHONE, command)[1]
    found = {name for name in ("gvt1.com", "dl.google.com", "www.google.com") if f"{name} (" in said}
    wanted = {"gvt1.com", "dl.google.com", "www.google.com"} if FULL else {"www.google.com"}
    return report(f"servers it knows, {'full' if FULL else 'saving'}", found == wanted, ", ".join(sorted(found)))


def check(proxy, names, network):
    failures = 0
    for way, title in WAYS.items():
        proxy.turn(way)
        got = ask(names)
        # A proxy that says yes to everything makes no answer yet.
        wanted = {"address", "name", "lookup"} if way == "works" else set()
        failures += report(f"{network}: {title}", got == wanted, f"answers: {', '.join(sorted(got)) or 'none'}")
        if way != "works" and network == "wifi":
            good, said = litedroid("proxy", PHONE)
            failures += report("  a start would be refused", not good, json.loads(said).get("error", said))
    proxy.turn("works")
    end, got = time.monotonic() + 30, set()
    while time.monotonic() < end and "name" not in got:
        got = ask(names)
    return failures + report(f"{network}: the proxy is back", "name" in got)


def without_helper(port, names):
    """The phone freezes, and that is all."""
    helper = [number for number, name in programs().items() if name == PROGRAM.name]
    run("taskkill", "/F", "/PID", helper[0])
    said = run(str(Path(os.environ["LOCALAPPDATA"]) / "Android/Sdk/platform-tools/adb.exe"), "-s", f"emulator-{port}", "shell",
               ASK.replace("NAME", "frozen"), seconds=15)
    got = [line for line in said.splitlines() if line.partition(" ")[2].strip()]
    return report("the helper is gone", not got, f"answers: {got or 'none'}")


def main():
    known = {one["name"]: one for one in json.loads(litedroid("list")[1])}[PHONE]
    if known["state"] == "running":
        raise SystemExit(f"stop {PHONE} first")
    before, proxy, names = known["settings"]["proxy"], Proxy(), []
    address = f"socks5://{LOGIN[0].decode()}:{LOGIN[1].decode()}@127.0.0.1:{proxy.port}"
    failures = 0
    try:
        litedroid("proxy", PHONE, "-", input=address)
        litedroid("proxy", PHONE, "full" if FULL else "saving")
        watch = Watch()
        # Without what it knows about itself the engine would ask Google at once.
        with tempfile.TemporaryDirectory() as empty:
            good, said = litedroid("start", PHONE, "--headless", env={**os.environ, "ANDROID_EMULATOR_HOME": empty})
            asked = [file.name for file in Path(empty).glob("emu-*")]
        if not good:
            raise SystemExit(said)
        port = json.loads(said)["port"]
        failures += report("the engine has asked Google nothing", not asked, ", ".join(asked))
        failures += report("programs of the phone", len(watch.programs) >= 3, ", ".join(watch.programs.values()))
        failures += downloads()
        failures += check(proxy, names, "wifi")
        # Taken away while the phone runs, it stays until the next start.
        proxy.turn("offline")
        litedroid("proxy", PHONE, "off")
        failures += report("the setting is removed meanwhile", not ask(names))
        proxy.turn("works")
        litedroid("network", PHONE, "--type", "lte")
        failures += check(proxy, names, "lte")
        litedroid("network", PHONE, "--type", "wifi")
        if "helper" in sys.argv:
            failures += without_helper(port, names)
        far = watch.end()
        failures += report("nothing went around the proxy", not far, str(far or ""))
        cache = run("powershell", "-NoProfile", "-Command", "Get-DnsClientCache | select -Expand Entry")
        failures += report("Windows was asked for no name", not any(name in cache for name in names))
    finally:
        litedroid("stop", PHONE)
        litedroid("proxy", PHONE, "-" if before else "off", *([] if not before or before["follow"] else ["--no-follow"]),
                  input=before["address"] if before else "")
        if before:
            litedroid("proxy", PHONE, "saving" if before["saving"] else "full")
    return failures


if __name__ == "__main__":
    sys.exit(bool(main()))
