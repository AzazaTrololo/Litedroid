"""Every word of the window in every language: no browser, no emulator, a second.

usage: words.py          what has no translation, is not used any more, or lost a number or a name
       words.py list     all the texts of the page, one JSON string in a line

The Russian text in the page is the key. Others are in its <script id="words">:
{"Русский текст с {0}": ["English", "Українська"]}. In the script of the page a
text is t("...") or t`... ${value}`, in its markup it stands as it is.
"""
import json
import re
import sys
from html.parser import HTMLParser
from pathlib import Path

HTML = Path(__file__).parents[2] / "crates" / "litedroid-ui" / "page" / "index.html"
RUSSIAN = re.compile("[а-яёА-ЯЁ]")
SEEN = ("title", "placeholder", "aria-label", "data-what")
ESCAPES = {"n": "\n", "t": "\t", "\n": ""}


class Markup(HTMLParser):
    """Texts between tags and in attributes that people see."""
    def __init__(self):
        super().__init__()
        self.found, self.inside = [], "body"

    def handle_starttag(self, tag, attrs):
        self.inside = "" if ("translate", "no") in attrs else tag
        self.found += [value for name, value in attrs if name in SEEN and value and RUSSIAN.search(value)]

    def handle_data(self, data):
        if self.inside not in ("", "script", "style") and RUSSIAN.search(data):
            self.found.append(" ".join(data.split()))


def texts(code, at=0, until=None):
    """(start, end, key, whether it is given to t) of the strings of a script, and where it ended."""
    found, before = [], ""
    while at < len(code):
        sign = code[at]
        if until and sign == until:
            return found, at
        if code.startswith("//", at):
            at = code.find("\n", at)
        elif code.startswith("/*", at):
            at = code.index("*/", at) + 2
        elif sign == "/" and (before in "(,=:[!&|?{};" or not before):
            start, group = at, False
            at += 1
            while code[at] != "/" or group:
                group = {"[": True, "]": False}.get(code[at], group)
                at += 2 if code[at] == "\\" else 1
            at, before = at + 1, "/r"
        elif sign in "\"'`":
            start, key, count = at, "", 0
            at += 1
            while code[at] != sign:
                if code[at] == "\\":
                    key += ESCAPES.get(code[at + 1], code[at + 1])
                    at += 2
                elif sign == "`" and code.startswith("${", at):
                    inner, at = texts(code, at + 2, "}")
                    found += inner
                    key += f"{{{count}}}"
                    count, at = count + 1, at + 1
                else:
                    key += code[at]
                    at += 1
            at, before = at + 1, sign
            if RUSSIAN.search(key):
                found.append((start, at, key, bool(re.search(r"\bt\(?$", code[:start][-3:]))))
        elif sign == "{" and until:
            inner, at = texts(code, at + 1, "}")
            found += inner
            at, before = at + 1, "}"
        else:
            before = before if sign.isspace() else sign
            at += 1
    return found, at


def parts(page):
    """The script of the page, where it starts, and the texts of its markup."""
    start = page.rindex("<script>") + len("<script>")
    markup = Markup()
    markup.feed(page[:start] + "</script>")
    return page[start:page.rindex("</script>")], start, markup.found


def dictionary(page):
    found = re.search(r'<script type="application/json" id="words">(.*?)</script>', page, re.S)
    return json.loads(found[1]) if found else {}


def check(page):
    script, _, markup = parts(page)
    found, words = texts(script)[0], dictionary(page)
    used = {key for _, _, key, _ in found} | set(markup)
    troubles = [f"not given to t: {key}" for _, _, key, given in found if not given]
    troubles += [f"no translation: {key}" for key in used if key not in words]
    troubles += [f"not used: {key}" for key in words if key not in used]
    for key, others in words.items():
        marks = sorted(re.findall(r"\{\d\}|\$\d", key))
        if len(others) != 2 or not all(others):
            troubles.append(f"English and Ukrainian are needed: {key}")
        for other in others:
            if sorted(re.findall(r"\{\d\}|\$\d", other)) != marks:
                troubles.append(f"other places for values: {key} -> {other}")
        if RUSSIAN.search(others[0]):
            troubles.append(f"not English: {others[0]}")
        if re.search("[ыэъёЫЭЪЁ]", others[-1]):
            troubles.append(f"not Ukrainian: {others[-1]}")
    return sorted(set(troubles))


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    page = HTML.read_text(encoding="utf-8")
    if sys.argv[1:] == ["list"]:
        script, _, markup = parts(page)
        for key in dict.fromkeys([*markup, *(key for _, _, key, _ in texts(script)[0])]):
            print(json.dumps(key, ensure_ascii=False))
        return 0
    troubles = check(page)
    print("\n".join(troubles) or f"{len(dictionary(page))} texts, nothing wrong")
    return bool(troubles)


if __name__ == "__main__":
    sys.exit(main())
