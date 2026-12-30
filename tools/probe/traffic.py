"""Create a phone behind a proxy that counts, and tell from where it downloads how much.

usage: traffic.py <new phone> [--android 14] [--full] [--minutes 3]      a first start, then so many minutes of rest
The proxy is this program itself, on 127.0.0.1. The phone is stopped at the end, not deleted.
"""
import argparse
import re
import sys
import threading
import time
from collections import Counter

import proxy
from proxy import LOGIN, litedroid


def name_in(data):
    """The server a connection is for: from the greeting of TLS or the head of HTTP."""
    for found in re.finditer(rb"\0\0(..)(..)\0(..)", data, re.S):
        whole, listed, length = (int.from_bytes(part, "big") for part in found.groups())
        name = data[found.end():found.end() + length]
        if whole == listed + 2 == length + 5 and len(name) == length and re.fullmatch(rb"[\w.-]+", name):
            return name.decode()
    host = re.search(rb"\r\nHost: ([\w.-]+)", data, re.I)
    return host and host[1].decode()


class Meter(proxy.Proxy):
    def __init__(self):
        self.names, self.sent, self.got = {}, Counter(), Counter()
        super().__init__()

    def pass_on(self, one, other):
        from_phone = one.getpeername()[0] == "127.0.0.1"
        server, begun = other if from_phone else one, b""
        self.names.setdefault(server, server.getpeername()[0])
        try:
            while data := one.recv(65536):
                if from_phone and len(begun) < 8192:
                    begun += data
                    self.names[server] = name_in(begun) or self.names[server]
                (self.sent if from_phone else self.got)[server] += len(data)
                other.sendall(data)
            other.shutdown(proxy.socket.SHUT_WR)
        except OSError:
            pass

    def tell(self, title):
        """What has come since the last time."""
        by_name = Counter()
        for server, count in list(self.got.items()) + list(self.sent.items()):
            by_name[self.names[server]] += count
        self.got.clear()
        self.sent.clear()
        print(f"{title}: {sum(by_name.values()) / 1e6:.1f} MB")
        for name, count in by_name.most_common(14):
            print(f"  {count / 1e6:8.2f}  {name}", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("phone")
    parser.add_argument("--android", default="17")
    parser.add_argument("--full", action="store_true")
    parser.add_argument("--minutes", type=float, default=3)
    asked = parser.parse_args()
    meter = Meter()
    address = f"socks5://{LOGIN[0].decode()}:{LOGIN[1].decode()}@127.0.0.1:{meter.port}"
    how = ["--android", asked.android, "--proxy", "-"] + ["--full"] * asked.full
    good, said = litedroid("create", asked.phone, *how, input=address, seconds=900)
    meter.tell("created")
    if not good:
        raise SystemExit(said)
    good, said = litedroid("start", asked.phone, "--headless")
    try:
        threading.Event().wait(asked.minutes * 60)
        meter.tell(f"started, {asked.minutes:g} minutes")
    finally:
        litedroid("stop", asked.phone)


if __name__ == "__main__":
    sys.exit(main())
