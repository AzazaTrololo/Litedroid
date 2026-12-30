"""Look at the page of the window with made-up phones: no emulator, no Android, half a minute.

usage: look.py [folder for pictures]      go through every screen, save pictures, look for trouble,
                                          then use what needs phones in many states: filters, ticks, tabs
       look.py serve [port]               only the made-up server, to click through the page in a browser

What counts as trouble: text that is cut off or hard to read, controls without a name or outside
of the window, errors of the script, words without a translation. Whether the page does what it says is checked by page.py.
"""
import base64
import hashlib
import json
import os
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from contextlib import contextmanager
from functools import lru_cache
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import words

HTML = Path(__file__).parents[2] / "crates" / "litedroid-ui" / "page" / "index.html"
TOKEN = "made-up"
SIZES = {"usual": (1280, 860), "least": (960, 640), "large": (1920, 1080)}


# ---------- Made-up phones ----------

def settings(**changes):
    return {"battery": None, "network": "wifi", "direct": True, "proxy": None, "spare_proxy": None,
            "motion": "still", "turn": "portrait", "place": None, "on_route": False, "picture": None,
            "language": None, "timezone": None, "root": False, **changes}


def way(phone):
    known = phone["settings"]
    return "proxy" if known["proxy"] else "direct" if known["direct"] else "windows"


def connection(phone):
    """How a phone that starts now reaches the network, and what else is true only of it."""
    return {"way": way(phone), "outdated": False,
            "battery": phone["settings"]["battery"] or {"level": 84, "charging": False}}


def phone(name, state, model="Pixel 8", android=17, size=(1080, 2400), busy=None, ram=2048, port=None, **changes):
    seed = int(hashlib.md5(name.encode()).hexdigest(), 16)
    made = {"name": name, "state": state, "model": model, "android": android, "width": size[0], "height": size[1],
            "ram_mb": ram, "cores": 2, "settings": settings(**changes),
            "identity": {"number": f"+1202555{seed % 10000:04}", "serial": f"{seed % 16**14:014X}",
                         "iccid": "0", "subscriber": "0"}}
    if port:
        made["port"] = port
    if state in ("running", "starting"):
        made["online"] = connection(made)
    return made | ({"busy": busy} if busy else {})


# The addresses are from the ranges for documentation.
BERLIN = {"address": "socks5://user:secret@proxy.example.com:1080", "follow": True, "saving": True,
          "exit": {"ip": "203.0.113.24", "language": "de-DE", "changing": False,
                   "place": {"country": "DE", "city": "Berlin", "timezone": "Europe/Berlin"}}}
S24, REDMI = ("SM-S921B", 17, (1080, 2340)), ("25098RA98G", 17, (1080, 2392))


def some_phones():
    return [
        phone("pixel8", "running", port=5554, root=True),
        phone("shop-1", "running", *S24, port=5556, proxy=BERLIN, network="lte"),
        phone("shop-2", "starting", *S24, busy="starting", proxy=BERLIN | {"exit": None}),
        phone("shop-3", "stopped", *S24, proxy=BERLIN),
        phone("shop-10", "stopped", *S24, busy="waiting for its turn"),
        phone("redmi", "unready", *REDMI, busy="first start of Android, this takes one to three minutes"),
        phone("old", "exited", android=14, ram=3072),
        phone("a-name-as-long-as-a-name-can-be", "damaged"),
    ]


PROFILES = [
    {"id": "pixel8", "manufacturer": "Google", "model": "Pixel 8", "android": [14, 15, 16, 17], "width": 1080, "height": 2400, "own": False},
    {"id": "galaxy-s24", "manufacturer": "samsung", "model": "SM-S921B", "android": [14, 15, 16, 17], "width": 1080, "height": 2340, "own": False},
    {"id": "redmi-note-15-5g", "manufacturer": "Xiaomi", "model": "25098RA98G", "android": [15, 16, 17], "width": 1080, "height": 2392, "own": False},
    {"id": "samsung-sm-a566b", "manufacturer": "samsung", "model": "SM-A566B", "android": [16, 17], "width": 1080, "height": 2340, "own": True},
]
DEVICES = [{"serial": "MADEUP000001", "model": "SM-A566B", "state": "ready"},
           {"serial": "MADEUP000002", "model": "", "state": "unauthorized"}]


class World:
    def __init__(self, phones):
        self.lock = threading.RLock()
        self.phones = {phone["name"]: phone for phone in phones}
        self.profiles = [dict(profile) for profile in PROFILES]
        self.events = []
        self.adapters = {"adapters": 8, "adapters_next": 12, "adapters_work": None, "adapters_error": None, "adapters_offer": False}
        if phones:
            self.tell("create", "shop-3", 212.4)
            self.tell("start", "pixel8", 21.7)
            self.tell("start", "old", 14, error="not enough resources: 3972 MB of memory needed, 1510 MB free, one twentieth stays for Windows")
            self.tell("start", "shop-1", 24.1, {"port": 5556, "recovered": True, "warnings": []})

    def tell(self, action, name, seconds=0.4, answer=None, error=None):
        event = {"id": len(self.events) + 1, "time": int(time.time()), "action": action, "phone": name, "seconds": seconds, "ok": not error}
        self.events.append(event | ({"error": error} if error else {"answer": answer or {}}))

    def host(self):
        alive = [phone for phone in self.phones.values() if phone["state"] in ("running", "starting")]
        loads = {name: {"cores": None, "ram_mb": None, "disk_mb": 6800 + len(name) * 97} for name in self.phones}
        for index, one in enumerate(alive):
            loads[one["name"]] |= {"cores": 0.31 + index * 0.94, "ram_mb": 2890 + index * 130}
        return {"total_ram_mb": 31980, "free_ram_mb": 17200 - 3000 * len(alive), "free_disk_mb": 217_000, **self.adapters, "own_engine": True, "phones": loads}

    def later(self, name, action, busy, change, error=None):
        """Work that takes a moment, as with real phones."""
        def work():
            time.sleep(2)
            with self.lock:
                self.phones.get(name, {}).pop("busy", None)
                change()
                self.tell(action, name, 2, error=error)
        self.phones[name]["busy"] = busy
        threading.Thread(target=work, daemon=True).start()


# ---------- Made-up picture ----------

SMALL = (135, 300)


@lru_cache(None)
def home(name):
    """Something like the home screen of Android, in rows of RGB."""
    seed = hashlib.md5(name.encode()).digest()
    top, bottom = [[40 + byte // 3 for byte in seed[at:at + 3]] for at in (0, 3)]
    width, height = SMALL
    rows = []
    for y in range(height):
        row = bytearray()
        for x in range(width):
            pixel = [a + (b - a) * y // height for a, b in zip(top, bottom)]
            column, line = (x - 9) // 31, (y - 172) // 34
            inside = ((x - 9) % 31 - 12) ** 2 + ((y - 172) % 34 - 12) ** 2 < 110
            if 0 <= column < 4 and 0 <= line < 3 and inside:
                pixel = [90 + (seed[(column + line * 4 + part) % 16] * 5 + part * 40) % 160 for part in range(3)]
            elif 30 < y < 46 and 12 < x < 78 and (x // 5 + y // 8) % 3:
                pixel = [235, 238, 245]
            elif 280 < y < 292 and 14 < x < 121:
                pixel = [part + 40 for part in pixel]
            row += bytes(pixel)
        rows.append(bytes(row))
    return rows


def picture(name, side):
    """Width, height and RGB of the made-up screen, its longer side being `side`."""
    width, height = SMALL
    wide = max(1, round(side * width / height))
    columns = [x * width // wide * 3 for x in range(wide)]
    lines = [b"".join(row[at:at + 3] for at in columns) for row in home(name)]
    return wide, side, [lines[y * height // side] for y in range(side)]


def png(width, height, rows):
    def part(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    pixels = zlib.compress(b"".join(b"\0" + row for row in rows), 1)
    return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", head) + part(b"IDAT", pixels) + part(b"IEND", b"")


# ---------- Made-up server ----------

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    world: World

    def log_message(self, *_):
        pass

    def answer(self, body, code=200, kind="application/json"):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def handle_any(self):
        url = urlsplit(self.path)
        data = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if url.path == "/":
            # The real window hands the token over before the page starts.
            page = HTML.read_text(encoding="utf-8").replace("<script>", f'<script>window.LITEDROID_TOKEN = "{TOKEN}";</script>\n<script>', 1)
            return self.answer(page.encode(), kind="text/html; charset=utf-8")
        parts = url.path.strip("/").split("/")[1:]
        if parts[-1] == "live":
            return self.live(parts[1], int(parse_qs(url.query)["size"][0]))
        if parts[-1] == "screen.png":
            return self.answer(png(*picture(parts[1], int(parse_qs(url.query).get("size", ["1200"])[0]))), kind="image/png")
        try:
            sent = json.loads(data or b"{}")
        except ValueError:
            sent = {}
        with self.world.lock:
            code, body = self.route(self.command, parts, parse_qs(url.query), sent)
            body = json.dumps(body).encode()
        return self.answer(body, code)

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = handle_any

    def route(self, method, parts, query, sent):
        world = self.world
        match method, parts:
            case "GET", ["phones"]:
                return 200, list(world.phones.values())
            case "GET", ["host"]:
                return 200, world.host()
            case "POST", ["adapters"]:
                world.adapters["adapters_offer"] = False
                if not sent.get("add", True):
                    return 200, {"accepted": False}
                def add():
                    time.sleep(2)
                    world.adapters |= {"adapters": 12, "adapters_next": 15, "adapters_work": None}
                world.adapters |= {"adapters_work": "adding", "adapters_error": None}
                threading.Thread(target=add, daemon=True).start()
                return 202, {"accepted": True}
            case "GET", ["events"]:
                after = int(query.get("after", ["0"])[0])
                return 200, {"last": len(world.events), "events": world.events[after:]}
            case "GET", ["profiles"]:
                return 200, world.profiles
            case "GET", ["images"]:
                return 200, [{"android": android, "installed": android in (14, 17)} for android in (14, 15, 16, 17)]
            case "GET", ["devices"]:
                return 200, DEVICES
            case "POST", ["devices", _, "collect"]:
                return 200, world.profiles[-1]
            case "DELETE", ["profiles", name]:
                world.profiles = [profile for profile in world.profiles if profile["id"] != name]
                return 200, {}
            case "POST", ["proxy", "check"]:
                if "dead" in sent["proxy"]:
                    return 502, {"error": "the proxy did not answer in time"}
                return 200, BERLIN["exit"]
            case "POST", ["phones"]:
                profile = next(profile for profile in world.profiles if profile["id"] == sent["profile"])
                size = (profile["width"], profile["height"])
                made = phone(sent["name"], "unready", profile["model"], sent["android"], size, ram=sent["ram_mb"])
                world.phones[sent["name"]] = made
                world.later(sent["name"], "create", "creating", lambda: made.update(state="stopped"))
                return 202, {}
            case _, ["phones", name, *_] if name not in world.phones:
                return 404, {"error": f'there is no phone "{name}"'}
            case "DELETE", ["phones", name]:
                world.later(name, "delete", "deleting", lambda: world.phones.pop(name))
                return 202, {}
            case "PATCH", ["phones", name, "settings"]:
                known = world.phones[name]["settings"]
                follow, saving = sent.pop("follow_proxy", True), sent.pop("save_traffic", True)
                if "use_proxy" in sent:
                    one = known["proxy"] or known["spare_proxy"]
                    known.update({"proxy": one, "spare_proxy": None} if sent.pop("use_proxy") else {"proxy": None, "spare_proxy": one})
                if "proxy" in sent:
                    known["spare_proxy"] = None
                    sent["proxy"] = {"address": sent["proxy"], "follow": follow, "saving": saving, "exit": None} if sent["proxy"] else None
                if sent.get("battery") == "auto":
                    sent["battery"] = None
                known.update(sent)
                if online := world.phones[name].get("online"):
                    online["outdated"] = online["way"] != way(world.phones[name])
                return 200, {"settings": known, "applied": True}
            case "POST", ["phones", name, "start" | "restart" as action]:
                if "dead" in ((world.phones[name]["settings"]["proxy"] or {}).get("address", "")):
                    world.later(name, action, "checking the proxy", lambda: None, "the proxy did not answer in time")
                    return 202, {}
                world.phones[name].update(state="starting", port=5570, online=connection(world.phones[name]))
                world.later(name, action, action + "ing", lambda: world.phones[name].update(state="running"))
                return 202, {}
            case "POST", ["phones", name, "stop"]:
                world.phones[name].pop("port", None)
                world.phones[name].pop("online", None)
                world.later(name, "stop", "saving the state", lambda: world.phones[name].update(state="stopped"))
                return 202, {}
            case "POST", ["phones", name, "copy"]:
                world.phones[sent["name"]] = copy = json.loads(json.dumps(world.phones[name])) | {"name": sent["name"], "state": "unready"}
                world.later(sent["name"], "copy", "copying", lambda: copy.update(state="stopped"))
                return 202, {}
            case "POST", ["phones", name, "renew" | "reset" as action]:
                world.later(name, action, "erasing", lambda: world.phones[name].update(state="stopped"))
                return 202, {}
            case _:
                return 200, {"applied": True, "seconds": 600}

    def live(self, name, size):
        """One picture over a WebSocket, then only listening."""
        key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
        self.send_header("Sec-WebSocket-Protocol", "litedroid")
        self.end_headers()
        width, height, rows = picture(name, size)
        frame = struct.pack("<HHBBBB", width, height, 0, 0, 0, 0) + b"".join(rows)
        self.wfile.write(struct.pack(">BBQ", 0x82, 127, len(frame)) + frame)
        self.close_connection = True
        try:
            while self.connection.recv(4096):
                pass
        except OSError:
            pass


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, *_):
        """The page often leaves before the answer; nothing is wrong with that."""


def serve(phones, port=0):
    server = Server(("127.0.0.1", port), type("Mine", (Handler,), {"world": World(phones)}))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_address[1]


# ---------- Looking ----------

TROUBLE = r"""(() => {
const seen = (e) => e.checkVisibility({ opacityProperty: true, visibilityProperty: true });
const top = [...document.querySelectorAll("dialog[open]")].at(-1) ?? document.body;
const all = [...top.querySelectorAll("*")].filter((e) => !e.closest("svg, script, datalist, option") && seen(e));
const say = (e) => (e.id ? "#" + e.id : e.tagName.toLowerCase() + "." + e.className) + " " + JSON.stringify((e.textContent || e.value || "").trim().slice(0, 40));
const found = [];

const pen = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
const colour = (text) => { pen.clearRect(0, 0, 1, 1); pen.fillStyle = text; pen.fillRect(0, 0, 1, 1);
  const [r, g, b, a] = pen.getImageData(0, 0, 1, 1).data; return [r, g, b, a / 255]; };
const over = ([r, g, b, a], [R, G, B]) => [r * a + R * (1 - a), g * a + G * (1 - a), b * a + B * (1 - a), 1];
const ground = (e) => { const own = e ? colour(getComputedStyle(e).backgroundColor) : [255, 255, 255, 1];
  return own[3] > .99 ? own : over(own, ground(e.parentElement)); };
const light = (c) => { const [r, g, b] = c.map((v) => v / 255).map((v) => v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4);
  return .2126 * r + .7152 * g + .0722 * b; };
const contrast = (a, b) => { const [x, y] = [light(a), light(b)].sort((p, q) => q - p); return (x + .05) / (y + .05); };

for (const e of all) {
  const style = getComputedStyle(e), box = e.getBoundingClientRect();
  if (box.width < 12) continue; // only a dot is seen, the words are in the hint
  const words = [...e.childNodes].some((n) => n.nodeType === 3 && n.data.trim());
  if (e.matches("#tongue")) {
    // A closed list does not tell that its text does not fit.
    pen.font = `${style.fontSize} ${style.fontFamily}`;
    const wide = Math.max(...[...e.options].map((o) => pen.measureText(o.text).width));
    if (wide > e.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight)) found.push("cut off: " + say(e));
  }
  if (words && e.scrollWidth > e.clientWidth + 1 && style.overflowX !== "visible" && style.textOverflow !== "ellipsis" && !e.matches("pre, textarea"))
    found.push("cut off: " + say(e));
  if (style.textOverflow === "ellipsis" && e.scrollWidth > e.clientWidth + 1 && !e.closest("[title]")?.title) found.push("shortened without a hint: " + say(e));
  if (words && !e.closest(":disabled") && !e.closest("[data-unlit]")) {
    const back = ground(e), ratio = contrast(over(colour(style.color), back), back);
    const large = parseFloat(style.fontSize) >= 24;
    if (ratio < (large ? 3 : 4.5)) found.push(`contrast ${ratio.toFixed(1)}: ${say(e)}`);
  }
  if (e.matches("button, input, select, textarea, a, [role=application]")) {
    if (box.left < -1 || box.right > innerWidth + 1) found.push("outside of the window: " + say(e));
    const name = e.getAttribute("aria-label") || e.getAttribute("aria-labelledby") || e.title || e.textContent.trim()
      || [...(e.labels ?? [])].map((l) => l.textContent.trim()).join("");
    if (!name) found.push("without a name: " + say(e));
  }
}
if (document.documentElement.scrollWidth > innerWidth) found.push("the page is wider than the window");
if (document.documentElement.scrollHeight > innerHeight) found.push("the page is higher than the window");
return [...new Set([...found, ...window.TROUBLES.splice(0)])];
})()"""

CATCH = """window.TROUBLES = [];
addEventListener("error", (e) => TROUBLES.push("error: " + e.message));
addEventListener("unhandledrejection", (e) => TROUBLES.push("error: " + (e.reason?.message ?? e.reason)));"""


def click(name):
    return f"document.getElementById({json.dumps(name)}).click()"


def row(name):
    return f"[...document.querySelectorAll('#list button')].find(b => b.firstChild.textContent === {json.dumps(name)}).click()"


CLOSE = "document.querySelectorAll('dialog[open]').forEach(d => d.close())"
PICK = "document.querySelectorAll('.card .pick input').forEach((box, at) => at < 4 && box.click())"
SCENES = [
    ("cards", [click("view-cards")]),
    ("table", [click("view-table")]),
    ("chosen", [PICK]),
    ("menu", [PICK, "document.querySelector('.card .more').click()"]),
    ("running-about", ["document.getElementById('menu').hidePopover()", row("pixel8"), click("tab-about")]),
    ("proxied-net", [row("shop-1"), click("tab-net")]),
    ("proxied-place", [click("tab-place")]),
    ("running-place", [row("pixel8")]),
    ("running-system", [click("tab-system")]),
    ("off", [row("shop-3"), click("tab-about")]),
    ("off-net", [click("tab-net")]),
    ("off-no-proxy", [row("old")]),
    ("other-proxy", [row("shop-1"), click("proxy-off")]),
    ("pending", [row("pixel8"), click("tab-net"), click("direct-on"), click("proxy-on"), "document.querySelector('#proxy [type=reset]').click()"]),
    ("starting", [row("shop-2")]),
    ("unready", [row("redmi")]),
    ("damaged", [row("a-name-as-long-as-a-name-can-be")]),
    ("models", [click("models-open")]),
    ("collector", [click("collect-open")]),
    ("journal", [CLOSE, click("journal-open")]),
    ("api", [click("api-open")]),
    ("creator", [click("new")]),
    ("copier", [CLOSE, click("everyone"), "[...document.querySelectorAll('.card .more')].at(-2).click()", click("copy-open")]),
    ("confirm", [CLOSE, row("shop-3"), click("more"), click("delete")]),
    ("adapters", [CLOSE, "hostAsked = Infinity; Object.assign(host, { adapters: 8, adapters_error: 'Windows was not allowed to add or remove adapters' }); render(); hostAsked = Date.now() + 2000"]),
    ("offer", [CLOSE, "offered = false; Object.assign(host, { adapters_offer: true }); void offerAdapters()"]),
    ("wrong", [CLOSE, "hostAsked = Infinity; Object.assign(host, { adapters: 0, adapters_error: null }); selected = null; section = 'overview'; render(); hostAsked = Date.now() + 2000"]),
    ("notices", [CLOSE, "notify('error', t('Не удалось запустить'), 'old', translate('not enough resources: 3972 MB of memory needed, 1510 MB free'));"
                        "notify('info', t('Запущено'), 'shop-1'); notify('warning', t('Обратите внимание'), 'pixel8', translate('the phone moved to port 5558, the old one is taken'))"]),
]


# Russian letters that people would see or hear in another language.
RUSSIAN = """(() => { const words = /[а-яё]/i, found = [];
for (const e of document.querySelectorAll("body *")) {
  if (e.closest("script, [translate=no]")) continue;
  const texts = [...e.childNodes].filter((n) => n.nodeType === 3).map((n) => n.data);
  for (const name of ["title", "placeholder", "aria-label", "data-drop"]) texts.push(e.getAttribute(name) ?? "");
  found.push(...texts.filter((text) => words.test(text)).map((text) => "left in Russian: " + text.trim().slice(0, 60)));
}
return found; })()"""


@contextmanager
def opened(size, phones, language="ru"):
    """The page in an invisible browser of its own, with these phones."""
    from page import Page, debug_port, EDGE
    port, (width, height) = serve(phones), SIZES[size]
    with tempfile.TemporaryDirectory(prefix="litedroid-look-", ignore_cleanup_errors=True) as profile:
        edge = subprocess.Popen([EDGE, "--headless=new", "--remote-debugging-port=0", f"--user-data-dir={profile}",
                                 "--no-first-run", "--disable-extensions", "about:blank"],
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            page = Page(debug_port(Path(profile)), port, None)
            page.do("Emulation.setDeviceMetricsOverride", width=width, height=height, deviceScaleFactor=1, mobile=False)
            page.do("Page.addScriptToEvaluateOnNewDocument", source=CATCH)
            page.wait("location.protocol === 'http:'")
            page.js(f"localStorage.setItem('litedroid-language', '{language}')")
            page.do("Page.reload")
            page.wait("document.readyState === 'complete' && typeof loaded !== 'undefined' && loaded")
            yield page
        finally:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(edge.pid)], capture_output=True)


def look(size, phones, scenes, folder, language, failures):
    label = size if language == "ru" else f"{language}-{size}"
    with opened(size, phones, language) as page:
        time.sleep(2)
        for name, steps in scenes:
            for step in steps:
                page.js(f"void ({step})" if ";" not in step else step)
            time.sleep(0.9)
            (folder / f"{label}-{name}.png").write_bytes(page.look())
            for trouble in page.js(TROUBLE) + (page.js(RUSSIAN) if language == "en" else []):
                failures.append(f"{label} {name}: {trouble}")


def switch(failures):
    """Another language starts the page anew, and nothing may be lost by that."""
    def check(what, code, wanted, seconds=8):
        if not page.wait(f"({code}) === {json.dumps(wanted)}", seconds):
            failures.append(f"switch: {what}: {page.js(code)!r} instead of {wanted!r}")

    def choose(language):
        page.js(f"dom.tongue.value = '{language}'; dom.tongue.onchange()")
        page.wait(f"document.documentElement.lang === '{language}' && typeof loaded !== 'undefined' && loaded")

    with opened("usual", some_phones()) as page:
        page.js(f"void ({row('shop-1')})")
        page.js(click("tab-net"))
        choose("uk")
        check("the open phone", "selected + pane + document.getElementById('tab-net').textContent", "shop-1netМережа")
        check("numbers", "plural(5, 'a', 'b', 'c') + gigabytes(1536)", "c1,5 ГБ")
        page.js(click("new"))
        check("a phone can be made", "creator.open && !document.getElementById('create-go').disabled", True)
        page.js("document.getElementById('new-name').value = 'later'; document.getElementById('new-name').dispatchEvent(new Event('input')); document.getElementById('new-start').checked = true")
        page.js(click("create-go"))
        check("the phone is being made", "Boolean(find('later')?.busy) && !dom.tongue.disabled", True)
        choose("en")
        check("words", "document.getElementById('overview-title').textContent + dom.tongue.value", "Phonesen")
        check("numbers in English", "[1, 2].map((n) => plural(n, 'a', 'b', 'c')).join('') + gigabytes(1536)", "ab1.5 GB")
        check("it starts when it is ready", "find('later')?.state", "running", 12)
        page.js("jobs.set('old', { text: 'x', direct: true }); render()")
        check("not while a file is being sent", "dom.tongue.disabled", True)
        for kept, system, wanted in (("null", "uk-UA", "uk"), ("null", "de-DE", "en"), ("'ru'", "en-US", "ru"), ("'xx'", "ru-RU", "ru")):
            page.js(f"{{ const kept = {kept}; kept ? localStorage.setItem('litedroid-language', kept) : localStorage.removeItem('litedroid-language') }}")
            added = page.do("Page.addScriptToEvaluateOnNewDocument", source=f"Object.defineProperty(navigator, 'language', {{ get: () => '{system}' }})")
            page.do("Page.reload")
            page.wait(f"navigator.language === '{system}' && typeof loaded !== 'undefined' && loaded")
            check(f"kept {kept}, Windows in {system}", "LANGUAGE", wanted)
            page.do("Page.removeScriptToEvaluateOnNewDocument", identifier=added["identifier"])


def use(failures):
    """What is easier to check with phones in all states than with real ones."""
    names = "[...document.querySelectorAll('.card .open')].map(e => e.textContent).join()"
    ticked = "[...chosen].sort().join()"
    offered = "[...document.querySelectorAll('#group [data-action]')].filter(b => !b.disabled).map(b => b.dataset.action).join()"

    def check(what, code, wanted, seconds=3):
        if not page.wait(f"({code}) === {json.dumps(wanted)}", seconds):
            failures.append(f"use: {what}: {page.js(code)!r} instead of {wanted!r}")

    with opened("usual", some_phones()) as page:
        for kind, wanted in (("alive", "pixel8,shop-1,shop-2"), ("off", "shop-3,shop-10"), ("trouble", "a-name-as-long-as-a-name-can-be,old")):
            page.js(f"document.querySelector('[data-filter={kind}]').click()")
            check(f"filter {kind}", names, wanted)
        page.js(f"search.value = 'sm-s921'; search.dispatchEvent(new Event('input')); {click('show-all')}")
        check("show all", "document.querySelectorAll('.card').length + search.value", "8")
        page.js("search.value = 'SM-s921'; search.dispatchEvent(new Event('input'))")
        check("search by model", names, "shop-1,shop-2,shop-3,shop-10")
        page.js(click("all"))
        check("all shown are ticked", ticked, "shop-1,shop-10,shop-2,shop-3")
        check("what the ticked ones can do", offered, "start,stop,restart,install,delete")
        # The buttons for all ticked ones must never reach a phone that is not seen.
        page.js("search.value = 'shop-1'; search.dispatchEvent(new Event('input'))")
        check("a phone out of sight is not ticked", ticked, "shop-1,shop-10")
        page.js(click("unpick"))
        check("no ticks", ticked + " + filters.hidden + document.activeElement.id", "falseall")
        page.js("search.value = 'nothing'; search.dispatchEvent(new Event('input'))")
        check("nothing found", "document.getElementById('empty-word').textContent", "Таких телефонов нет.")

        told = "[null, 'wifi', '5g'].map(network => networkOf({ state: 'running', settings: { network, direct: true } })).join()"
        check("only Wi-Fi goes without Windows", told, "Wi-Fi напрямую,Wi-Fi напрямую,5G")

        page.js(click("view-table"))
        page.do("Page.reload")
        check("the table is remembered", "document.getElementById('cards')?.className", "table", 10)
        check("phones after opening again", "document.querySelectorAll('#list button').length", 8, 10)

        page.js(row("shop-3"))
        page.js("document.getElementById('tab-about').focus()")
        for key, tab in (("ArrowRight", "net"), ("ArrowLeft", "about"), ("ArrowLeft", "system")):
            page.do("Input.dispatchKeyEvent", type="keyDown", key=key)
            check(f"{key} to {tab}", "document.activeElement.id + [...panes.querySelectorAll('[role=tabpanel]')].filter(p => p.checkVisibility()).map(p => p.id)", f"tab-{tab}pane-{tab}")
        check("a phone that follows its proxy", "['place', 'route', 'locale', 'place-by-proxy', 'locale-by-proxy'].map(id => +document.getElementById(id).hidden).join('')", "11100")

        # Nobody looks at a minimised window, so nothing is sent there.
        page.js(row("pixel8"))
        look = "(hidden) => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden }); document.dispatchEvent(new Event('visibilitychange')); }"
        shown = "live.socket?.readyState === 1 && !dom.screen.hidden"
        check("the screen of a phone", shown, True, 5)
        page.js(f"({look})(true)")
        check("nothing is sent to a hidden window", "live.socket === null", True)
        page.js("refresh()")
        check("it stays like this", "live.socket === null", True, 1)
        page.js(f"({look})(false)")
        check("the screen comes back", shown, True, 5)

        # A battery lives by itself until somebody touches it.
        page.js(row("pixel8"))
        page.js("document.getElementById('tab-system').click()")
        battery = "[dom.level.value, dom['level-text'].textContent, dom.charging.checked, dom['battery-lives'].checked].join()"
        chosen = "JSON.stringify(current().settings.battery)"
        check("a living battery shows its level", battery, "84,84 %,false,true")
        page.js("dom.level.value = 30; for (const kind of ['input', 'change']) dom.level.dispatchEvent(new Event(kind, { bubbles: true }))")
        check("a level that was set", f"{battery} + {chosen}", '30,30 %,false,false{"level":30,"charging":false}')
        page.js("dom['battery-lives'].click()")
        check("it lives again", f"{chosen} + dom['battery-lives'].checked", "nulltrue")
        page.js(row("shop-3"))

        # The way to the network: chosen next to the start button, changed by a restart.
        state = "document.getElementById('status').textContent"
        words = "document.getElementById('proxy-go').textContent"
        now = "(current().online?.way ?? 'off') + (current().online?.outdated ? ' outdated' : '')"
        typed = "(v) => { const e = document.getElementById('proxy-address'); e.value = v; e.dispatchEvent(new Event('input', { bubbles: true })); }"
        check("the proxy it had", f"dom.launch.contains(dom.proxy) + {words}", "trueЗапустить через прокси")
        page.js(click("proxy-off"))
        check("without it", words, "Запустить без прокси")
        page.js(click("proxy-go"))
        check("started without the proxy", f"{state} + {now}", "работаетdirect", 8)
        check("the form is among the settings", "[dom['proxy-home'].contains(dom.proxy), dom['proxy-go'].hidden].join()", "true,true")
        page.js(click("tab-net"))
        page.js(click("proxy-on"))
        check("its address is remembered", "dom['proxy-address'].value", BERLIN["address"])
        check("what the button does", words, "Перезагрузить через прокси")
        saves = "document.getElementById('proxy-saves').textContent.includes('сотни мегабайт')"
        check("it saves traffic", saves, False)
        page.js(click("proxy-saving"))
        check("everything through the proxy", saves, True)
        page.js(click("reboot"))
        check("the common button takes the new proxy, too", f"{state} + {now}", "работаетproxy", 8)
        check("in the mode that was chosen", "current().settings.proxy.saving", False)
        page.js(f"({typed})('socks5://dead.example:1')")
        page.js(click("proxy-go"))
        check("a dead proxy", "document.getElementById('notices').innerText.includes('Прокси не ответил вовремя')", True, 8)
        check("it goes on with the old one", f"{state} + {now}", "работаетproxy")
        page.js(click("proxy-off"))
        page.js(click("proxy-go"))
        check("without it again", f"{state} + {now}", "работаетdirect", 8)
        page.js(click("direct-on"))
        check("a change that waits", "document.getElementById('pending').checkVisibility()", True)
        page.js(click("pending-go"))
        check("it has come", f"{state} + {now} + document.getElementById('pending').checkVisibility()", "работаетwindowsfalse", 8)

        page.js(row("old"))
        page.js(click("proxy-on"))
        page.js(click("power"))
        check("no address, no start", f"{state} + dom['proxy-address'].validationMessage", "закрылся самВставьте адрес прокси")
        page.js(f"({typed})('proxy.example:1:me:secret')")
        page.js(click("power"))
        check("the common button takes what is typed", f"{state} + {now}", "работаетproxy", 8)

        page.js(row("shop-3"))
        check("its address", "document.getElementById('fact-adb').textContent", "emulator-5570")
        check("its screen", "!document.getElementById('screen').hidden", True)

        page.js(click("journal-open"))
        everything = "[...events.rows].filter(r => r.checkVisibility()).length"
        check("journal", f"{everything} >= 5 && !document.getElementById('phone').checkVisibility()", True)
        page.js(click("failed-only"))
        check("only failures", "[...events.rows].filter(r => r.cells[0].checkVisibility()).map(r => r.cells[1].textContent).join()", "shop-3,old")
        page.js("fetch('/v1/phones/pixel8/stop', {method: 'POST'})")
        page.js(click("models-open"))
        # A message that pushes the table down would put another button under the mouse.
        page.wait("document.querySelectorAll('#profiles tr').length === 4")
        at = page.js("document.querySelector('#profiles tr').getBoundingClientRect().top")
        page.js("withModels('Trouble', () => { throw new Error('made up'); })")
        check("a message about models", "document.getElementById('models-word').checkVisibility()", True)
        check("the models stay in place", "document.querySelector('#profiles tr').getBoundingClientRect().top", at)
        page.js(click("everyone"))
        page.js(click("models-open"))
        check("no old message", "document.getElementById('models-word').textContent", "", 0.05)
        page.js("setTimeout(() => profiles && document.querySelector('#profiles tr:nth-child(2) button').click(), 500)")
        check("a phone of the chosen model", "document.getElementById('new-profile').value + document.getElementById('new-name').value", "galaxy-s24galaxy-s24")
        # Without questions to the server these stay as they are set here.
        adapters = "document.getElementById('adapters')"
        told = f"{adapters}.checkVisibility() && document.getElementById('adapters-word').textContent"
        button = "document.getElementById('adapters-add').checkVisibility()"
        check("enough adapters", f"{adapters}.checkVisibility()", False)
        def computer(**changes):
            page.js(f"hostAsked = Infinity; Object.assign(host, {json.dumps(changes)}); render()")
        computer(adapters=4, adapters_next=8)
        check("not all of the first ones", f"{told} + {button}", "Сетевых адаптеров 4 из 8.true")
        computer(adapters_error="Windows was not allowed to add or remove adapters")
        check("adapters were refused", f"{told} + {button}", "Адаптеры не добавлены. Windows не получила разрешения.true")
        computer(adapters_error=None, adapters_work="waiting")
        check("adapters wait", f"/остановите/.test({told}) + ' ' + {button}", "true false")
        computer(adapters=1, adapters_work=None)
        page.js("phones = phones.map(p => p.name === 'shop-1' || p.name === 'pixel8' ? { ...p, state: 'running', settings: { ...p.settings, direct: true, proxy: null }, online: { way: p.name === 'pixel8' ? 'direct' : 'windows', battery: { level: 5 } } } : p); renderAdapters()")
        page.js("window.shortage = document.getElementById('adapters-word').textContent")
        check("a phone without an adapter", "/^Не хватает сетевых адаптеров: заняты все 1, без своего 1 телефон/.test(window.shortage)", True)
        page.js(click("adapters-add"))
        check("adapters are being added", f"/^Добавляю/.test({told}) + ' ' + {button}", "true false", 6)
        check("adapters are there", f"{adapters}.checkVisibility()", False, 10)
        wrong = "[...document.querySelectorAll('.card .wrong')].filter(e => e.checkVisibility() && e.dataset.phone === 'shop-10').map(e => e.textContent).join()"
        page.js(click("everyone"))
        check("no fingerprint of Windows", wrong, "")
        page.js("fetch('/v1/phones/shop-10/settings', {method: 'PATCH', body: '{\"direct\":false}'})")
        check("the fingerprint of Windows is told", wrong, "TCP-отпечаток WindowsИсправить", 6)
        page.js("document.querySelector('.card .wrong[data-phone=shop-10] button').click()")
        check("the fingerprint is gone", wrong, "", 6)
        page.js(CLOSE)  # one question at a time
        for answer, wanted in (("confirm-no", False), ("confirm-go", True)):
            page.js("offered = false; hostAsked = Infinity; Object.assign(host, { adapters: 0, adapters_next: 8, adapters_offer: true, adapters_work: null }); void offerAdapters()")
            check("adapters are offered", "document.getElementById('confirm').open && /администратора/.test(document.getElementById('confirm').textContent)", True)
            page.js(click(answer))
            check(f"answer {answer}", "!document.getElementById('confirm').open && /waiting|adding/.test(host.adapters_work)", wanted)
            time.sleep(0.5)  # the page hears of a closed question a little later
        check("everything is there again", "host.adapters", 12, 10)
        page.js(click("new"))
        check("a phone can be made", "creator.open && !document.getElementById('create-go').disabled", True)
        page.js("document.getElementById('new-name').value = 'galaxy-s24'; document.getElementById('new-name').dispatchEvent(new Event('input'))")
        page.js(click("create-go"))
        check("the new phone is shown", f"!creator.open && section === 'overview' && ({names}).includes('galaxy-s24')", True)
        for trouble in page.js("TROUBLES"):
            failures.append(f"use: {trouble}")


def main():
    if sys.argv[1:2] == ["serve"]:
        port = serve(some_phones(), int(sys.argv[2]) if len(sys.argv) > 2 else 7399)
        print(f"http://127.0.0.1:{port}/  Ctrl+C ends it")
        while True:
            time.sleep(3600)
    folder = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix="litedroid-look-"))
    folder.mkdir(parents=True, exist_ok=True)
    # page.py wants a phone and the token of a real server, none of which is used here.
    with tempfile.TemporaryDirectory() as data:
        Path(data, "api-token").write_text(TOKEN)
        os.environ["LITEDROID_DATA"], sys.argv = data, ["look.py", "made-up", "0"]
        import page  # noqa: F401
    failures = words.check(HTML.read_text(encoding="utf-8"))

    def whole(work, *given):
        """A thread that ends early must not look like one that found nothing."""
        try:
            work(*given, failures)
        except (Exception, SystemExit) as error:
            failures.append(f"{work.__name__} ended early: {error!r}")

    looks = [(look, size, some_phones(), SCENES, folder, "ru") for size in SIZES]
    looks += [(look, size, some_phones(), SCENES, folder, language) for size in ("usual", "least") for language in ("en", "uk")]
    works = [threading.Thread(target=whole, args=work) for work in (*looks, (look, "usual", [], [("empty", [])], folder, "ru"), (use,), (switch,))]
    for work in works:
        work.start()
    for work in works:
        work.join()
    print(f"pictures: {folder}")
    wanted = len(looks) * len(SCENES) + 1
    taken = len(list(folder.glob("*.png")))
    if taken < wanted:
        failures.append(f"only {taken} pictures of {wanted}")
    print("\n".join(sorted(failures)) or "nothing wrong")
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
