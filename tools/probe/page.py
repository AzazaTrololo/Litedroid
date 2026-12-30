"""Use the page of the window like a person: mouse, keys, forms, new phones, models.

usage: page.py <running phone> [port [use] [create] [manage] [models] [proxy]]       the program must run: litedroid serve
The page is opened in an invisible Microsoft Edge with an empty profile. All parts together
keep up to four phones; the new phones and the model are called page-check... and are deleted at the end.
"""
import base64
import json
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.request
from pathlib import Path

import api
from api import DATA, PHONE, PORT, TOKEN, call, first_item, phone, report, shell
from proxy import LOGIN
from proxy import Proxy as Server
from ws import Socket

EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
NEW = "page-check"
NUMBER = "+380671234567"
PAIR = [f"{NEW}-pair-1", f"{NEW}-pair-2"]
COPY = f"{NEW}-copy"
MODEL = f"{NEW}-model"
SHOWN = "Page 8"
# What Chek VM would say about a phone of this model.
REPORT = {
    "build_identity.brand": "google", "build_identity.manufacturer": "Google", "build_identity.model": SHOWN,
    "build_identity.product": "shiba", "build_identity.device": "shiba", "build_identity.sdk_int": 37,
    "display.size": "1080x2400", "display.density": {"dpi": 420, "xdpi": 431.0, "ydpi": 431.0},
    "sensors.list": [{"type": 1, "name": "ICM45631 Accelerometer", "vendor": "TDK", "maxRange": 78.5,
                      "resolution": 0.5, "minDelay": 8000}],
}
PIXEL8 = Path(__file__).parents[2] / "profiles" / "pixel8.toml"
COLOURS = """(() => { const picture = %s, canvas = document.createElement("canvas"), pen = canvas.getContext("2d");
[canvas.width, canvas.height] = [picture.naturalWidth, picture.naturalHeight];
pen.drawImage(picture, 0, 0);
return new Set(new Uint32Array(pen.getImageData(0, 0, canvas.width, canvas.height).data.buffer)).size; })()"""


def by_id(name):
    return f"document.getElementById({json.dumps(name)})"


class Page:
    def __init__(self, debug_port, port=PORT, language="ru"):
        address = f"http://127.0.0.1:{debug_port}/json/new?about:blank"
        with urllib.request.urlopen(urllib.request.Request(address, method="PUT")) as answer:
            path = json.load(answer)["webSocketDebuggerUrl"].split(str(debug_port), 1)[1]
        self.socket, self.count = Socket(debug_port, path), 0
        self.do("Page.enable")
        self.do("Emulation.setDeviceMetricsOverride", width=1100, height=860, deviceScaleFactor=1, mobile=False)
        # As in the window, the token is in no address.
        self.do("Page.addScriptToEvaluateOnNewDocument", source=f"window.LITEDROID_TOKEN = {json.dumps(TOKEN)};")
        if language:  # the checks read the words, whatever language Windows speaks
            self.do("Page.addScriptToEvaluateOnNewDocument", source=f"try {{ localStorage['litedroid-language'] = '{language}'; }} catch {{ }}")
        self.do("Page.navigate", url=f"http://127.0.0.1:{port}/")

    def do(self, method, **params):
        self.count += 1
        self.socket.send({"id": self.count, "method": method, "params": params})
        while True:
            answer = json.loads(self.socket.receive()[1])
            if answer.get("id") == self.count:
                if "error" in answer:
                    raise SystemExit(f"{method}: {answer['error']}")
                return answer["result"]

    def js(self, code):
        answer = self.do("Runtime.evaluate", expression=code, returnByValue=True, awaitPromise=True)
        if "exceptionDetails" in answer:
            raise SystemExit(f"{code}: {answer['exceptionDetails']['exception'].get('description')}")
        return answer["result"].get("value")

    def wait(self, code, seconds=10):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if self.js(code):
                return True
            time.sleep(0.1)
        return False

    def click(self, find, x=0.5, y=0.5):
        """A real mouse click inside an element, as a share of its size."""
        box = self.js(f"(() => {{ const e = {find}; e.scrollIntoView({{block: 'nearest'}});"
                      "const b = e.getBoundingClientRect(); return [b.x, b.y, b.width, b.height]; })()")
        at = {"x": box[0] + box[2] * x, "y": box[1] + box[3] * y, "button": "left", "clickCount": 1}
        self.do("Input.dispatchMouseEvent", type="mousePressed", **at)
        time.sleep(0.05)
        self.do("Input.dispatchMouseEvent", type="mouseReleased", **at)

    def type(self, text):
        for letter in text:
            self.do("Input.dispatchKeyEvent", type="keyDown", text=letter, key=letter)
            self.do("Input.dispatchKeyEvent", type="keyUp", key=letter)

    def set(self, id, value):
        self.js(f"(() => {{ const e = {by_id(id)};"
                f"if (e.type === 'checkbox') e.checked = {json.dumps(value)}; else e.value = {json.dumps(value)};"
                "e.dispatchEvent(new Event('input', {bubbles: true}));"
                "e.dispatchEvent(new Event('change', {bubbles: true})); })()")

    def choose(self, name):
        found = self.wait(f"!!{self.row(name)}")
        self.click(self.row(name))
        return found

    @staticmethod
    def row(name):
        """The phone in the list on the left."""
        return f"[...document.querySelectorAll('#list button')].find(b => b.firstChild.textContent === {json.dumps(name)})"

    @staticmethod
    def card(name, part=""):
        """The phone in the overview, or something on its card."""
        card = f"[...document.querySelectorAll('.card')].find(c => c.querySelector('.open').textContent === {json.dumps(name)})"
        return f"{card}?.querySelector({json.dumps(part)})" if part else card

    def tab(self, name):
        """Open a tab of the panel: about, net, place or system."""
        self.click(by_id(f"tab-{name}"))

    def look(self, find=None):
        """A PNG of the page or of one element."""
        area = {}
        if find:
            box = self.js(f"(() => {{ const b = {find}.getBoundingClientRect();"
                          "return {x: b.x, y: b.y, width: b.width, height: b.height, scale: 1}; })()")
            area = {"clip": box}
        return base64.b64decode(self.do("Page.captureScreenshot", format="png", **area)["data"])

    def picture(self, seconds=10):
        """Whether the phone's screen appears; an empty one packs to almost nothing."""
        shown = self.wait(f"!{by_id('screen')}.hidden", seconds)
        return shown and until(lambda: len(self.look(by_id("screen"))) > 20_000, 5)

    def power(self, text):
        """Press the button of the open phone once it says this."""
        self.wait(f"{by_id('power')}.textContent === {json.dumps(text)} && !{by_id('power')}.disabled")
        self.click(by_id("power"))

    def group(self, action):
        """Press a button for all ticked phones."""
        button = f"document.querySelector('#group [data-action={action}]')"
        self.wait(f"!{button}.disabled")
        self.click(button)

    def menu(self, button, item):
        self.click(button)
        self.wait(f"{by_id('menu')}.matches(':popover-open') && !{by_id(item)}.disabled")
        self.click(by_id(item))

    def give(self, button, field, file):
        """Press a button that asks for a file and choose it; no real window for files may open."""
        self.do("Page.setInterceptFileChooserDialog", enabled=True)
        self.wait(f"{by_id(button)}.matches(':enabled')")
        self.click(by_id(button))
        document = self.do("DOM.getDocument")["root"]["nodeId"]
        node = self.do("DOM.querySelector", nodeId=document, selector=f"#{field}")["nodeId"]
        self.do("DOM.setFileInputFiles", files=[str(file)], nodeId=node)

    def new_phone(self):
        self.wait(f"!{by_id('new')}.disabled")
        self.click(by_id("new"))
        self.wait(f"{by_id('creator')}.open && {by_id('new-name')}.value !== ''")

    def shot(self, name):
        folder = DATA / "shots"
        folder.mkdir(exist_ok=True)
        (folder / f"page-{name}.png").write_bytes(self.look())


def top():
    return shell("dumpsys activity activities | grep -oE 'topResumedActivity=.*'")


def until(good, seconds=6):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if good():
            return True
        time.sleep(0.3)
    return False


def known(name):
    """What the server says about a phone; nothing if there is none."""
    code, answer = call("GET", f"/phones/{name}")
    return answer if code == 200 else {}


def idle(name, state, seconds):
    return until(lambda: known(name).get("state") == state and not known(name).get("busy"), seconds)


def clean(names):
    """Whatever went wrong, leave no phones behind."""
    for name in names:
        if known(name):
            until(lambda: not known(name).get("busy"), 280)
            if known(name).get("state") in ("running", "starting"):
                call("POST", f"/phones/{name}/stop")
            print(f"     {name} was left and is deleted now: {call('DELETE', f'/phones/{name}')}")


def use(page):
    """Everything about a phone that runs already."""
    state = known(PHONE)
    width, height = state["width"], state["height"]
    # Tilted as in a hand, which is harder for the picture than lying.
    phone("PATCH", "/settings", {"motion": "hand", "turn": "portrait"})
    shell("settings put system accelerometer_rotation 1; input keyevent WAKEUP; wm dismiss-keyguard; " + api.SETTINGS)
    failures = report("phone in the list", page.choose(PHONE))
    failures += report("picture", page.picture())
    page.shot("phone")
    canvas = by_id("screen")
    for title, code in (("tap", 0), ("tap after turning", None)):
        if code is None:
            page.click(by_id("turn"))
            time.sleep(2.5)
            shell(api.SETTINGS)
            time.sleep(1)
            code = int(shell("dumpsys window displays | grep -oE 'mRotation=[0-9]' | uniq")[10])
        x, y = first_item()
        # The page shows the phone the way Android sees it.
        across, down = (width, height) if code % 2 == 0 else (height, width)
        page.click(canvas, x / across, y / down)
        failures += report(title, until(lambda: "googlesettings" in top()), f"rotation {code}")
        page.shot(f"rotation{code}")
    phone("PATCH", "/settings", {"turn": "portrait"})

    page.click("document.querySelector('[data-key=GoHome]')")
    failures += report("home button", until(lambda: "nexuslauncher" in top()))
    time.sleep(2)
    shell("am start -W -a android.settings.APP_SEARCH_SETTINGS")
    time.sleep(1)
    page.js(f"{canvas}.focus()")
    word = f"Key{time.time_ns() % 10000} їжак"
    page.type(word)
    typed = until(lambda: word in api.dump(), 10)
    field = re.search(r'text="([^"]*)"[^>]*class="android.widget.EditText"', api.dump())
    failures += report("typing", typed, f"{word!r} -> {field and field.group(1)!r}")
    # The engine drops all but the first letters of a long text that is only typed.
    link = f" https://example.com/{'long-address/' * 9}{time.time_ns() % 10000}"
    page.js(f"(() => {{ const data = new DataTransfer(); data.setData('text/plain', {json.dumps(link)});"
            "document.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data })); })()")
    failures += report("pasting", until(lambda: word + link in api.dump(), 10), f"{len(link)} characters")

    page.set("level", 42)
    page.set("charging", False)
    failures += report("battery", until(lambda: "level: 42" in shell("dumpsys battery")))
    options = page.js(f"[...{by_id('network-kind')}.options].map(o => o.value)")
    page.set("network-kind", "none")
    failures += report("network", until(lambda: "wlan0" not in shell("ip route")), str(options))
    page.set("network-kind", "wifi")
    page.set("motion-kind", "walk")
    walking = until(lambda: known(PHONE)["settings"]["motion"] == "walk", 20)
    page.set("motion-kind", "still")
    failures += report("motion", walking)

    # Only our `su` knows `-c`, and only while root is on.
    answers = []
    page.tab("system")
    for wanted in ("0", ""):
        page.click(by_id("root-on"))
        until(lambda: known(PHONE)["settings"]["root"] == (wanted == "0"))
        answers.append(shell("su -c 'id -u' 2>/dev/null").strip())
    failures += report("root on and off", answers == ["0", ""], str(answers))

    shell("pm uninstall dev.litedroid.probe")
    page.tab("about")
    page.give("apk-pick", "apk", DATA / "probe" / "probe.apk")
    failures += report("app from a file", until(lambda: "dev.litedroid.probe" in shell("pm list packages"), 20))
    page.shot("end")
    notices = page.js(f"{by_id('notices')}.innerText")
    print("     notices:", notices.replace("\n", " | ")[:300])
    return failures


def proxy(page):
    """The way of the phone to the network, by the buttons of the window; 90 seconds.

    The proxy is this program itself. The phone gets back the one it had. No pictures here:
    they would show the address of this computer.
    """
    server = Server()
    user, password = (part.decode() for part in LOGIN)
    address = f"socks5://{user}:{password}@127.0.0.1:{server.port}"
    before = known(PHONE)["settings"]
    before = before["proxy"] or before["spare_proxy"]
    notices = lambda: page.js(f"{by_id('notices')}.innerText")
    way = lambda: (known(PHONE).get("online") or {}).get("way")
    boot = lambda: shell("cat /proc/sys/kernel/random/boot_id").strip()

    def click(button):
        """The page learns a moment later than the server that the phone is free again."""
        page.wait(f"{button}.checkVisibility() && !{button}.matches(':disabled')")
        page.click(button)

    def press(button, wanted):
        """Press it, wait for the phone to come back this way."""
        clock = time.monotonic()
        click(button)
        until(lambda: known(PHONE).get("busy"), 10)
        done = until(lambda: known(PHONE)["state"] == "running" and not known(PHONE).get("busy"), 100)
        return done and way() == wanted, f"{way()}, {time.monotonic() - clock:.0f} s"

    failures = report("phone in the list", page.choose(PHONE))
    page.tab("net")
    page.click(by_id("proxy-on"))
    page.set("proxy-address", "nonsense")
    page.click(by_id("proxy-check"))
    failures += report("nonsense refused", until(lambda: "не похоже на адрес" in notices()))
    # Nobody listens there.
    page.set("proxy-address", "socks5://user:secret@127.0.0.1:9")
    page.click(by_id("proxy-check"))
    failures += report("dead proxy noticed", until(lambda: "Прокси недоступен" in notices(), 20))

    page.set("proxy-address", address)
    page.set("proxy-follow", False)
    failures += report("again through the proxy", *press(by_id("proxy-go"), "proxy"))
    server.turn("closed")
    first = boot()
    click(by_id("reboot"))
    refused = until(lambda: "Не удалось перезагрузить" in notices(), 30)
    failures += report("a dead proxy ends nothing", refused and boot() == first and known(PHONE)["state"] == "running")
    server.turn("works")
    click(by_id("proxy-off"))
    other = "direct" if known(PHONE)["settings"]["direct"] else "windows"
    failures += report("again without it", *press(by_id("reboot"), other))
    failures += report("Android booted afresh", boot() != first)

    page.power("Остановить")
    page.wait(f"{by_id('launch')}.checkVisibility()", 60)
    click(by_id("proxy-on"))
    failures += report("the proxy is remembered", page.js(f"{by_id('proxy-address')}.value") == address)
    failures += report("start through the proxy", *press(by_id("proxy-go"), "proxy"))
    failures += report("the phone has the internet", "HTTP/1.1" in shell(
        "(printf 'GET / HTTP/1.1\\r\\nHost: example.com\\r\\nConnection: close\\r\\n\\r\\n'; sleep 4) | timeout 8 nc -w 5 example.com 80 | head -1"))
    failures += report("no password in notices", password not in notices() and "secret" not in notices())
    phone("PATCH", "/settings", {"proxy": before["address"], "follow_proxy": before["follow"]} if before else {"proxy": ""})
    return failures


def create(page):
    """A phone from its creation to its end."""
    clock = time.monotonic()
    page.new_phone()
    page.set("new-name", "Bad Name")
    page.click(by_id("create-go"))
    failures = report("bad name refused", page.js(f"{by_id('creator')}.open") and not known(NEW))
    page.set("new-name", NEW)
    page.set("new-number", "12 34 five")
    page.click(by_id("create-go"))
    failures += report("bad number refused", page.js(f"{by_id('creator')}.open") and not known(NEW))
    page.set("new-number", "+38 (067) 123-45-67")
    page.set("new-profile", "galaxy-s24")
    page.shot("creator")
    page.click(by_id("create-go"))
    failures += report("progress in the list", page.wait(f"!!{page.row(NEW)}") and until(lambda: known(NEW).get("busy")), str(known(NEW).get("busy")))
    made = idle(NEW, "stopped", 280)
    failures += report("new phone", made and known(NEW)["model"] == "SM-S921B", f"{time.monotonic() - clock:.0f} s")
    page.choose(NEW)
    page.power("Запустить")
    failures += report("start button", page.picture(60))
    page.shot("created")
    script = "su 0 content query --uri content://telephony/siminfo --projection number"
    card = call("POST", f"/phones/{NEW}/shell", {"command": script})[1].get("output", "")
    failures += report("own number", known(NEW)["identity"]["number"] == NUMBER and NUMBER in card, card.strip()[:80])
    page.power("Остановить")
    failures += report("stop button", idle(NEW, "stopped", 60))
    page.menu(by_id("more"), "delete")
    page.wait(f"{by_id('confirm')}.open")
    failures += report("deletion asks first", bool(known(NEW)))
    page.shot("confirm")
    page.click(by_id("confirm-go"))
    failures += report("delete button", until(lambda: not known(NEW), 30))
    return failures


def manage(page):
    """Several phones at once from the overview."""
    clock = time.monotonic()
    page.new_phone()
    page.set("new-name", PAIR[0])
    page.set("new-count", 2)
    failures = report("names of two phones", page.wait(f"{by_id('new-names')}.textContent.includes({json.dumps(', '.join(PAIR))})"))
    failures += report("no number for two phones", page.js(f"{by_id('new-number')}.disabled"))
    page.set("new-start", True)
    page.click(by_id("create-go"))
    failures += report("both in the overview", page.wait(" && ".join(f"!!{page.card(name)}" for name in PAIR), 5))
    page.shot("manage-new")
    started = until(lambda: all(known(name).get("state") == "running" for name in PAIR), 400)
    failures += report("made and started", started, f"{time.monotonic() - clock:.0f} s")
    for name in PAIR:
        colours = 0
        if page.wait(f"!{page.card(name, 'img')}.hidden", 20):
            # An empty screen has one or two.
            until(lambda: page.js(COLOURS % page.card(name, "img")) > 20, 60)
            colours = page.js(COLOURS % page.card(name, "img"))
        failures += report("picture in the overview", colours > 20, f"{colours} colours")
        load = page.card(name, ".load")
        measured = page.wait(rf"/^[\d,]+ ядр.*\n.* памяти\n.* на диске$/.test({load}.textContent)", 15)
        failures += report("load in the overview", measured, page.js(f"{load}.textContent").replace("\n", ", "))
    page.shot("manage-running")

    for name in PAIR:
        page.click(page.card(name, ".pick"))
    page.group("stop")
    failures += report("both stopped", all([idle(name, "stopped", 90) for name in PAIR]))
    page.wait(f"!{page.card(PAIR[0], '.buttons button')}.disabled")
    page.menu(page.card(PAIR[0], ".more"), "copy-open")
    page.wait(f"{by_id('copier')}.open")
    page.set("copy-name", COPY)
    clock = time.monotonic()
    page.click(by_id("copy-go"))
    copied = until(lambda: known(COPY), 30) and idle(COPY, "stopped", 120)
    failures += report("copy", copied and known(COPY)["model"] == known(PAIR[0])["model"], f"{time.monotonic() - clock:.0f} s")
    serials = [(known(name).get("identity") or {}).get("serial") for name in (PAIR[0], COPY)]
    failures += report("the copy has its own identifiers", all(serials) and serials[0] != serials[1], str(serials))
    page.wait(f"{page.card(COPY, '.state')}?.textContent === 'выключен'")
    page.shot("manage-copy")

    page.click(page.card(COPY, ".pick"))
    page.group("delete")
    page.wait(f"{by_id('confirm')}.open")
    words = page.js(f"{by_id('confirm-text')}.textContent")
    asked = all(name in words for name in (*PAIR, COPY)) and PHONE not in words and all(map(known, (*PAIR, COPY)))
    failures += report("deletion names the phones", asked, words[:80])
    if asked:
        page.click(by_id("confirm-go"))
    failures += report("all deleted", until(lambda: not any(map(known, (*PAIR, COPY))), 60) and bool(known(PHONE)))
    page.click(by_id("journal-open"))
    page.shot("manage-journal")
    print("     journal:", page.js(f"[...{by_id('events')}.rows].slice(0, 12).map(r => [...r.cells].slice(1).map(c => c.textContent).join(' ')).join(' | ')"))
    return failures


def has_model():
    return MODEL in [profile["id"] for profile in call("GET", "/profiles")[1]]


def model_text():
    question = urllib.request.Request(f"http://127.0.0.1:{PORT}/v1/profiles/{MODEL}",
                                      headers={"Authorization": f"Bearer {TOKEN}"})
    with urllib.request.urlopen(question, timeout=5) as answer:
        return answer.read().decode()


def models(page):
    """A model from a file: into the list, to a new phone, back to a file and out again."""
    row = f"[...{by_id('profiles')}.rows].find(r => r.textContent.includes({json.dumps(MODEL)}))"
    button = f"{row}.querySelector('[data-work=%s]')"
    with tempfile.TemporaryDirectory(prefix="litedroid-model-") as folder:
        file, saved = Path(folder) / "from.toml", Path(folder) / f"{MODEL}.toml"
        # A model of its own name, so that no real one gets completed by the report below.
        text = PIXEL8.read_text(encoding="utf-8").replace('id = "pixel8"', f'id = "{MODEL}"')
        file.write_text(text.replace('"Pixel 8"', f'"{SHOWN}"').replace("dpi = 428\n", ""), encoding="utf-8")
        page.wait(f"!{by_id('new')}.disabled")
        page.click(by_id("models-open"))
        page.wait(f"{by_id('profiles')}.rows.length > 0")
        page.give("model-load", "model-file", file)
        failures = report("model from a file", page.wait(f"!!{row}") and has_model(), page.js(f"{by_id('models-word')}.textContent"))
        page.shot("models")
        page.do("Page.setDownloadBehavior", behavior="allow", downloadPath=folder)
        page.click(button % "save")
        same = until(saved.exists) and until(lambda: f'id = "{MODEL}"' in saved.read_text(encoding="utf-8"), 3)
        failures += report("model to a file", same)
        told = Path(folder) / "chekvm-report.json"
        told.write_text(json.dumps({"signals": [{"id": name, "value": value} for name, value in REPORT.items()]}), encoding="utf-8")
        page.give("model-load", "model-file", told)
        said = page.wait(f"{by_id('models-word')}.textContent.startsWith('Дополнена')")
        text = model_text()
        failures += report("model completed by a report", said and "dpi = 431" in text and "range = 78.5" in text,
                           page.js(f"{by_id('models-word')}.textContent"))
    page.give("model-load", "model-file", PIXEL8)
    failures += report("a built-in model stays", page.wait(f"{by_id('models-word')}.classList.contains('error')"), page.js(f"{by_id('models-word')}.textContent"))

    page.new_phone()
    page.set("new-profile", MODEL)
    named = page.js(f"{by_id('new-name')}.value") == MODEL and page.js(f"{by_id('new-android')}.value")
    failures += report("offered for a new phone", named, f"Android {named}")
    page.click(by_id("create-cancel"))

    page.click(by_id("models-open"))
    page.wait(f"!!{row}")
    page.click(button % "delete")
    page.wait(f"{by_id('confirm')}.open")
    failures += report("deleting a model asks first", has_model())
    page.click(by_id("confirm-go"))
    failures += report("model deleted", page.wait(f"!{row}") and not has_model())
    return failures


PARTS = {"use": use, "create": create, "manage": manage, "models": models, "proxy": proxy}
NEW_PHONES = {create: [NEW], manage: [*PAIR, COPY]}


def debug_port(profile):
    def written():
        try:
            return (profile / "DevToolsActivePort").read_text().split("\n")
        except OSError:  # not there yet, or being written
            return []
    if not until(lambda: len(written()) > 1, 20):
        raise SystemExit("Microsoft Edge does not start")
    return int(written()[0])


def browse(work, results):
    """Each part has its own browser: a tab in the background falls asleep."""
    profile = Path(tempfile.mkdtemp(prefix="litedroid-page-"))
    edge = subprocess.Popen([EDGE, "--headless=new", "--remote-debugging-port=0", f"--user-data-dir={profile}",
                             "--no-first-run", "--disable-extensions", "about:blank"],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        results.append(work(Page(debug_port(profile))))
    except (Exception, SystemExit) as error:
        traceback.print_exc()
        results.append(report(work.__name__, False, repr(error)))
    finally:
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(edge.pid)], capture_output=True)
        clean(NEW_PHONES.get(work, []))
        if work is models and has_model():
            print(f"     {MODEL} was left and is deleted now: {call('DELETE', f'/profiles/{MODEL}')}")
        # Windows lets go of the files a moment after the process.
        until(lambda: shutil.rmtree(profile, ignore_errors=True) or not profile.exists(), 5)


def main():
    """All parts, or the ones named after the port."""
    works = [work for name, work in PARTS.items() if name in (sys.argv[3:] or PARTS)]
    # Checked before anything starts, because what has these names is deleted at the end.
    taken = [name for work in works for name in NEW_PHONES.get(work, []) if known(name)]
    if models in works and has_model():
        taken.append(MODEL)
    if taken:
        raise SystemExit(f"these exist already, delete them first: {', '.join(taken)}")
    results = []
    # Those that need the running phone take turns, as one of them restarts it.
    shared = [work for work in works if work in (use, proxy)]
    lines = [shared, *([work] for work in works if work not in shared)]
    parts = [threading.Thread(target=lambda line: [browse(work, results) for work in line], args=(line,))
             for line in lines]
    for part in parts:
        part.start()
    for part in parts:
        part.join()
    return sum(results)


if __name__ == "__main__":
    sys.exit(bool(main()))
