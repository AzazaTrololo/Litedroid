"""Control litedroid phones from Python. One file, nothing to install.

    from litedroid import Litedroid

    lite = Litedroid()                      # needs an open window or `litedroid serve`
    phone = lite.create("work", start=True)
    phone.install("app.apk")
    phone.tap(540, 1200)
    print(phone.shell("getprop ro.product.model"))
    phone.screenshot("screen.png")
    phone.stop()

    # Several at once; all of them are ready when the call returns.
    phones = lite.create_many(["a", "b", "c"])
    lite.start_many(phones)

Every failure is a LitedroidError with the reason in words.
"""
import http.client
import json
import os
import time
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import quote, urlencode

ADDRESS = "http://127.0.0.1:7317"


class LitedroidError(Exception):
    pass


def _token():
    data = os.environ.get("LITEDROID_DATA") or Path(os.environ["LOCALAPPDATA"], "litedroid")
    try:
        return Path(data, "api-token").read_text().strip()
    except FileNotFoundError:
        raise LitedroidError(f"no api-token in {data}: open the window or run `litedroid serve`") from None


class Litedroid:
    def __init__(self, address=ADDRESS, token=None):
        self.address = address
        self._headers = {"Authorization": f"Bearer {token or _token()}"}
        # Phones are on this computer, so a proxy from the settings must not be used.
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(self, method, path, body=None, timeout=900):
        """Send a request of docs/api.md; `body` is a dict or raw bytes."""
        data = json.dumps(body).encode() if isinstance(body, dict) else body
        request = urllib.request.Request(self.address + path, data, self._headers, method=method)
        try:
            with self._opener.open(request, timeout=timeout) as answer:
                content = answer.read()
                kind = answer.headers.get_content_type()
        except urllib.error.HTTPError as error:
            raise LitedroidError(json.loads(error.read())["error"]) from None
        except urllib.error.URLError as error:
            raise LitedroidError(
                f"nobody answers at {self.address}: open the window or run `litedroid serve`"
                f" ({error.reason})") from None
        except (OSError, http.client.HTTPException) as error:
            raise LitedroidError(
                f"no answer from {self.address}: litedroid was closed or needs more than {timeout} s;"
                f" the work may still go on ({error or type(error).__name__})") from None
        return json.loads(content) if kind == "application/json" else content

    def phones(self):
        return [Phone(self, info["name"]) for info in self.request("GET", "/v1/phones")]

    def phone(self, name):
        """A phone that exists."""
        phone = Phone(self, name)
        phone.info()
        return phone

    def host(self):
        """Free memory and disk, and what every phone takes."""
        return self.request("GET", "/v1/host")

    def profiles(self):
        """Models to create a phone from, yours have `own` set."""
        return self.request("GET", "/v1/profiles")

    def add_profile(self, file):
        """Add a .toml file, or replace your own profile with the same id."""
        return self.request("POST", "/v1/profiles", Path(file).read_bytes())

    def delete_profile(self, profile):
        self.request("DELETE", f"/v1/profiles/{quote(profile, safe='')}")

    def check_proxy(self, proxy):
        """Where a proxy ends: ip, place, and the language that goes with it."""
        return self.request("POST", "/v1/proxy/check", {"proxy": proxy})

    def devices(self):
        """Real phones attached to this computer."""
        return self.request("GET", "/v1/devices")

    def collect(self, serial):
        """Read the model of a real phone and add it to the profiles.
        Nothing is changed there, and nothing personal is read."""
        return self.request("POST", f"/v1/devices/{quote(serial, safe='')}/collect")

    def create(self, name, profile="pixel8", android=17, ram_mb=2048, start=False, number=None,
               proxy=None, save_traffic=True, cores=2):
        """Takes two to three minutes; a copy of a ready phone is faster.
        `number` is the phone number apps see, a random one if not given.
        `proxy` and `save_traffic` count from the first start on, see
        `Phone.set_proxy`. With 4 `cores` a phone is quicker, but needs more of
        the computer; up to 8."""
        return self.create_many([name], profile, android, ram_mb, start, number, proxy, save_traffic,
                                cores)[0]

    def create_many(self, names, profile="pixel8", android=17, ram_mb=2048, start=False, number=None,
                    proxy=None, save_traffic=True, cores=2):
        what = {"profile": profile, "android": android, "ram_mb": ram_mb, "cores": cores, "number": number,
                "proxy": proxy, "save_traffic": save_traffic}
        phones = [Phone(self, name) for name in names]
        self._all("create", [("POST", "/v1/phones", {"name": name, **what}) for name in names], names)
        if start:
            self.start_many(phones)
        return phones

    def start_many(self, phones, cold=False, root=None, direct=None):
        return self._each("start", phones, {"cold": cold, "root": root, "direct": direct})

    def stop_many(self, phones):
        return self._each("stop", phones)

    def delete_many(self, phones):
        return self._each("delete", phones)

    def _each(self, action, phones, body=None):
        names = [phone.name if isinstance(phone, Phone) else phone for phone in phones]
        way = ("DELETE", "") if action == "delete" else ("POST", f"/{action}")
        return self._all(action, [(way[0], _path(name, way[1]), body) for name in names], names)

    def _all(self, action, requests, names):
        """Begin everything at once and wait for all of it. One that fails does
        not stop the others; the error at the end tells about every failure."""
        seen = self.request("GET", "/v1/events")["last"]
        answers, failures, waiting = {}, {}, set()
        for name, (method, path, body) in zip(names, requests):
            try:
                self.request(method, path + "?wait=false", body)
                waiting.add(name)
            except LitedroidError as error:
                failures[name] = error
        while waiting:
            news = self.request("GET", f"/v1/events?after={seen}")
            if news["last"] < seen:
                raise LitedroidError(f"litedroid was restarted during {action}")
            seen = news["last"]
            for event in news["events"]:
                if event["action"] != action or event["phone"] not in waiting:
                    continue
                waiting.remove(event["phone"])
                if event["ok"]:
                    answers[event["phone"]] = event["answer"]
                else:
                    failures[event["phone"]] = event["error"]
            if waiting:
                time.sleep(0.3)
        if failures:
            raise LitedroidError("; ".join(f"{action} {name}: {why}" for name, why in failures.items()))
        return answers


def _path(name, rest=""):
    return f"/v1/phones/{quote(name, safe='')}{rest}"


class Phone:
    def __init__(self, lite, name):
        self.lite, self.name = lite, name

    def __repr__(self):
        return f"Phone({self.name!r})"

    def _request(self, method, rest="", body=None):
        return self.lite.request(method, _path(self.name, rest), body)

    def info(self):
        """Model, state, port, identifiers and settings."""
        return self._request("GET")

    def start(self, cold=False, headless=True, root=None, direct=None):
        """Returns when Android is ready to work.

        With root=True apps can become root with `su`, in later starts as well,
        until root=False. Also changed at once by settings(root=...).

        With direct=True Android opens its connections itself, so servers see a
        phone and not Windows. Kept until direct=False. Each change boots
        Android afresh. Needs `litedroid adapters install`, once.
        """
        how = {"cold": cold, "headless": headless, "root": root, "direct": direct}
        return self._request("POST", "/start", how)

    def set_proxy(self, proxy, follow=True, save_traffic=True):
        """From the next start on everything the phone sends goes through
        `socks5://user:password@host:port` (also `http://`); None ends it. It
        does not start if the proxy does not work. With `follow` the phone takes
        language, time zone and place from where the proxy ends. With
        `save_traffic` Google's own apps download nothing in the background and
        all apps see a network that costs money; without it everything goes
        through the proxy as on any phone."""
        how = {"follow_proxy": follow, "save_traffic": save_traffic}
        return self.settings(proxy=proxy or "", **(how if proxy else {}))

    def use_proxy(self, on):
        """Without the proxy from the next start on, or with the one it had."""
        return self.settings(use_proxy=on)

    def stop(self):
        """Saves the state, so that the next start takes two to three seconds."""
        return self._request("POST", "/stop")["stopped"]

    def copy(self, name, same=False):
        """A new phone with the same apps and files. This one must be stopped.
        Android boots once to get identifiers of its own. With `same` it keeps
        these: ready in seconds, but apps cannot tell the two apart."""
        self._request("POST", "/copy", {"name": name, "same": same})
        return Phone(self.lite, name)

    def renew(self):
        """New identifiers; apps and files stay. The phone must be stopped."""
        self._request("POST", "/renew")

    def reset(self):
        self._request("POST", "/reset")

    def delete(self):
        self._request("DELETE")

    def install(self, apk):
        self._request("POST", "/install", Path(apk).read_bytes())

    def shell(self, command):
        """What the command printed; a command that fails is an error."""
        done = self._request("POST", "/shell", {"command": command})
        if done["code"] != 0:
            raise LitedroidError(f"{command}: code {done['code']}, {done['output'].strip()}")
        return done["output"]

    def screenshot(self, file=None, size=None):
        """The screen as PNG bytes, also written to `file` if given."""
        png = self._request("GET", "/screen.png" + (f"?{urlencode({'size': size})}" if size else ""))
        if file:
            Path(file).write_bytes(png)
        return png

    def tap(self, x, y, seconds=0.05):
        """Pixels of the phone held upright."""
        self._request("POST", "/input", {"touch": {"x": x, "y": y, "id": 0, "down": True}})
        time.sleep(seconds)
        self._request("POST", "/input", {"touch": {"x": x, "y": y, "id": 0, "down": False}})

    def text(self, text):
        """Type it: a new line is the key Enter, a tab the key Tab."""
        self._request("POST", "/input", {"text": text})

    def paste(self, text):
        """Put it into the clipboard of the phone and from there into the app."""
        self._request("POST", "/input", {"paste": text})

    def key(self, key):
        """For example GoHome, GoBack, Enter."""
        self._request("POST", "/input", {"key": key})

    def restart(self, cold=False, headless=True):
        """Close it and start it again, for example after a change of the proxy.
        If the proxy does not work, the phone goes on as it is. With cold=True
        Android boots afresh."""
        return self._request("POST", "/restart", {"cold": cold, "headless": headless})

    def settings(self, **changes):
        """For example settings(battery={"level": 15, "charging": False}, network="lte")."""
        return self._request("PATCH", "/settings", changes)["settings"]
