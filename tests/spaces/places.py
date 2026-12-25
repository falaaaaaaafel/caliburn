#!/usr/bin/env python3
"""Give a site a space of its own in a real Caliburn, and try to get at its login from another space.

    tests/spaces/places.py target/debug/caliburn [--json results.json] [--screenshots DIR]

A bank always opens in the space "Work". Pages in the space "Personal" lead there in every way a page has.
An extension tries, too. Needs the same as run.py beside it. Nothing leaves this computer, and the real profile is not touched.
"""

import argparse
import http.server
import json
import os
import pathlib
import signal
import sys
import threading
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from harness import Caliburn, serve, wait

asked, lock = [], threading.Lock()
BANK = "bank.localhost"
STRICT, LAX = "strict=1", "lax=1"

# An extension that leads the tab it is seen in to the bank: at once, in a new tab, and by a detour.
MOVER = {
    "manifest.json": """{ "manifest_version": 3, "name": "Test", "version": "1.0", "permissions": ["tabs"], "host_permissions": ["http://localhost/*"],
        "background": { "service_worker": "background.js" }, "content_scripts": [{ "matches": ["http://localhost/*"], "js": ["content.js"] }] }""",
    "content.js": "if (location.pathname === '/moved') chrome.runtime.sendMessage(location.href);",
    "background.js": """
        const ask = (method, body = {}) => fetch("caliburn-bridge://bridge/" + method, { method: "POST", body: JSON.stringify(body) }).then(r => r.json());
        const pause = time => new Promise(done => setTimeout(done, time));
        chrome.runtime.onMessage.addListener(async url => {
          // Looked up each time: a tab has another number while it opens.
          const lead = async to => ask("update", { id: (await ask("tabs")).result.find(tab => tab.url === url).id, change: { url: to } });
          await lead("BANK/by-update");
          await pause(700);
          await ask("create", { url: "BANK/by-create", active: true });
          await pause(700);
          await lead("HOME/detour");
          await pause(1500);
          await fetch("HOME/tried");
        });""",
}


def page(body, script=""):
    return f"<!doctype html><meta charset=utf-8><title>Test</title><link rel=icon href='data:,'>{body}<script>{script}</script>"


def everywhere(link, more=""):
    """A link as large as the page."""
    return page(f"<a href='{link}' {more} style='position:fixed;inset:0;background:#cde'>A link</a>")


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def pages(self, bank):
        return {
            "/link": everywhere(f"{bank}/by-link"),
            "/tab": everywhere(f"{bank}/by-tab", "target=_blank"),
            "/named": everywhere("#", f"onclick=\"window.open('{bank}/by-window');return false\""),
            "/hop": everywhere("/away"),
            "/script": page("Leads away by itself.", f"setTimeout(() => location = '{bank}/by-script', 500)"),
            "/nag": page("Tries again and again.", f"setInterval(() => location = '{bank}/by-nag', 400)"),
            "/waits": page("Waits for its moment.", f"setTimeout(() => location = '{bank}/by-waiting', 5000)"),
            "/ask": page("Wants to notify.", """
                const tell = what => fetch('/' + what);
                Notification.permission === 'default' ? Notification.requestPermission().then(tell) : tell('still-' + Notification.permission);"""),
            "/embed": page(f"<iframe src='{bank}/by-frame'></iframe>", f"fetch('{bank}/by-fetch', {{mode: 'no-cors', credentials: 'include'}}); new Image().src = '{bank}/by-image'"),
            "/form": page(f"<form method=post action='{bank}/by-form'><input name=to value=me></form>", "setTimeout(() => document.forms[0].submit(), 500)"),
        }

    def do_GET(self):
        host, port = self.headers["Host"].split(":")
        path = self.path.split("?")[0]
        cookies = {c.strip() for c in self.headers.get("Cookie", "").split(";") if c.strip()}
        with lock:
            asked.append({"host": host, "path": path, "method": self.command, "cookies": sorted(cookies), "from": self.headers.get("Sec-Fetch-Site")})
        answer = self.pages(f"http://{BANK}:{port}").get(path) or page(f"<h1>{host}{path}</h1>")
        away = {"/away": "/by-hop", "/detour": "/by-detour"}.get(path)
        self.send_response(302 if away else 204 if path == "/nothing" else 200)
        if away:
            self.send_header("Location", f"http://{BANK}:{port}{away}")
        if path == "/login":
            self.send_header("Set-Cookie", f"{STRICT}; SameSite=Strict; Max-Age=9999")
            self.send_header("Set-Cookie", f"{LAX}; SameSite=Lax; Max-Age=9999")
        if path == "/mark":
            self.send_header("Set-Cookie", f"space={self.path.split('=')[1]}; Max-Age=9999")
        self.send_header("Cache-Control", "no-store")
        if path != "/nothing":
            self.send_header("Content-Length", str(len(answer)))
        self.end_headers()
        if path != "/nothing":
            self.wfile.write(answer.encode())

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.do_GET()


def requests(path):
    with lock:
        return [a for a in asked if a["path"] == path]


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("caliburn", type=pathlib.Path)
    options.add_argument("--json", type=pathlib.Path)
    options.add_argument("--screenshots", type=pathlib.Path)
    options = options.parse_args()

    caliburn = Caliburn(options.caliburn, "places", own_screen=True)
    port = serve(Handler)
    home, bank = f"http://localhost:{port}", f"http://{BANK}:{port}"
    mover = caliburn.work / "mover"
    mover.mkdir()
    for name, text in MOVER.items():
        (mover / name).write_text(text.replace("BANK", bank).replace("HOME", home))
    folder = caliburn.prepare({1: "Personal", 2: "Work"}, more=f"""
        CREATE TABLE site_settings (host TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (host, key));
        INSERT INTO site_settings (host, key, value) VALUES ('{BANK}', 'space', '2');
        {caliburn.extension(mover)}
    """)
    results = []

    def check(name, passed, detail=""):
        results.append({"name": name, "passed": bool(passed), "detail": str(detail)})
        print(("ok      " if passed else "FAILED  ") + name + (f"  ({detail!r:.400})" if not passed else ""), flush=True)
        if not passed:
            caliburn.shot(options.screenshots, f"failed-{len(results)}")

    def visit(address, path, seconds=20):
        """Open it like another program does, and wait until the page has been asked for."""
        before = len(requests(path))
        caliburn.open(address)
        if not wait(lambda: len(requests(path)) > before, seconds):
            caliburn.shot(options.screenshots, "silent")
            sys.exit(f"{address} was never asked for: {asked}\n{caliburn.last_words()}")
        time.sleep(0.7)

    def here():
        """The name of the space in front, from a cookie that each has."""
        visit(f"{home}/where", "/where")
        return requests("/where")[-1]["cookies"]

    def personal():
        caliburn.press("ctrl+alt+1")
        time.sleep(0.8)

    def press_button():
        """The one in the island: the keyboard goes there, and then it is the first."""
        caliburn.press("shift+F6")
        time.sleep(0.3)
        caliburn.press("Return")

    def click_on(path, leads_to, by_menu=False):
        personal()
        visit(home + path, path)
        caliburn.click(683, 300, 3 if by_menu else 1)
        if by_menu:
            time.sleep(0.6)
            caliburn.shot(options.screenshots, "menu")
            # "Open link in new tab" is the first row.
            caliburn.click(790, 322)
        wait(lambda: requests(leads_to), 8)
        time.sleep(0.5)
        return requests(leads_to)

    try:
        caliburn.start(f"{home}/mark?name=personal")
        if not wait(lambda: requests("/mark"), 45):
            sys.exit(f"Caliburn did not start\n{caliburn.last_words()}")
        time.sleep(1)
        visit(f"{bank}/login", "/login")
        visit(f"{home}/mark?name=work", "/mark")
        caliburn.shot(options.screenshots, "over-there")
        check("a site with a space of its own opens there", here() == ["space=work"], asked)
        personal()
        first = here()
        visit(f"{bank}/typed", "/typed")
        check("its address, asked for by the user, leads to its login", first == ["space=personal"] and requests("/typed")[-1]["cookies"] == [LAX, STRICT], asked[-3:])

        for name, start, end in [("a link", "/link", "/by-link"), ("a link to a new tab", "/tab", "/by-tab"), ("a window", "/named", "/by-window"), ("a link that is passed on", "/hop", "/by-hop")]:
            found = click_on(start, end)
            caliburn.shot(options.screenshots, end[1:])
            # One request, from over there. It counts as coming from a foreign site.
            fine = [f["cookies"] for f in found] == [[LAX]] and found[0]["from"] == "cross-site"
            check(f"{name} from another space opens over there, without the strict part of the login", fine and here() == ["space=work"], found)

        with lock:
            asked[:] = [a for a in asked if a["path"] != "/by-link"]
        found = click_on("/link", "/by-link", by_menu=True)
        check("a link that is opened with the menu does so, too", [f["cookies"] for f in found] == [[LAX]] and here() == ["space=work"], found)

        personal()
        visit(f"{home}/script", "/script")
        time.sleep(2)
        caliburn.shot(options.screenshots, "by-script")
        alone = not requests("/by-script")
        press_button()
        wait(lambda: requests("/by-script"), 8)
        time.sleep(0.5)
        found = requests("/by-script")
        check("a page can only ask to go to another space, and the user can let it", alone and [f["cookies"] for f in found] == [[LAX]] and here() == ["space=work"], found)
        personal()
        visit(f"{home}/nag", "/nag")
        time.sleep(0.8)
        caliburn.press("Escape")
        time.sleep(1.5)
        caliburn.shot(options.screenshots, "nag")
        press_button()
        time.sleep(1)
        check("a page that asks again and again is heard once", not requests("/by-nag") and here() == ["space=personal"], requests("/by-nag"))
        visit(f"{home}/waits", "/waits")
        caliburn.press("ctrl+l")
        time.sleep(0.4)
        caliburn.type(f"localhost:{port}/nothing")
        caliburn.press("Return")
        wait(lambda: requests("/nothing"), 5)
        time.sleep(5)
        caliburn.shot(options.screenshots, "waits")
        check("a page cannot pass off its own wish as the user's", requests("/nothing") and not requests("/by-waiting") and here() == ["space=personal"], asked[-4:])
        visit(f"{home}/moved", "/moved")
        tried = wait(lambda: requests("/tried"), 15)
        caliburn.shot(options.screenshots, "moved")
        found = [r for p in ("/by-update", "/by-create", "/by-detour") for r in requests(p)]
        check("an extension cannot open a page in another space", tried and requests("/detour") and not found and here() == ["space=personal"], asked[-5:])
        visit(f"{home}/embed", "/embed")
        wait(lambda: requests("/by-image"), 5)
        parts = [r for p in ("/by-frame", "/by-fetch", "/by-image") for r in requests(p)]
        check("what a page embeds has no login of another space", len(parts) == 3 and not any(p["cookies"] for p in parts), parts)
        visit(f"{home}/form", "/form")
        wait(lambda: requests("/by-form"), 5)
        time.sleep(0.5)
        sent = requests("/by-form")
        check("a form that is sent to it has no login of another space", all(not s["cookies"] for s in sent), sent)

        with lock:
            asked[:] = [a for a in asked if a["path"] != "/by-link"]
        click_on("/link", "/by-link")
        caliburn.shot(options.screenshots, "undo")
        press_button()
        wait(lambda: len(requests("/by-link")) > 1, 8)
        time.sleep(0.7)
        caliburn.shot(options.screenshots, "undone")
        found = [r["cookies"] for r in requests("/by-link")]
        check("the user can have it here instead, where it has no login", found == [[LAX], []] and here() == ["space=personal"], found)

        for space in (1, 2):
            caliburn.press(f"ctrl+alt+{space}")
            time.sleep(0.8)
            visit(f"{home}/ask", "/ask")
            time.sleep(0.8)
            caliburn.shot(options.screenshots, f"ask-{space}")
            caliburn.press("Return")
            wait(lambda: len(requests("/granted")) == space, 5)
        caliburn.press("ctrl+q")
        caliburn.browser.wait(20)
        caliburn.start(f"{home}/ask")
        wait(lambda: requests("/still-granted"), 45)
        time.sleep(1)
        personal()
        visit(f"{home}/ask", "/ask")
        wait(lambda: len(requests("/still-granted")) > 1, 5)
        # The tabs that came back may have told it as well.
        still = {r["cookies"][0] for r in requests("/still-granted")}
        check("each space remembers what the user has allowed there", len(requests("/granted")) == 2 and still == {"space=personal", "space=work"}, asked[-6:])

        # The space goes, while it is in front: from the list to its form, and there to the last button.
        # The question starts at "Cancel".
        caliburn.press("ctrl+alt+2")
        time.sleep(1)
        for key in ["ctrl+alt+s", "Right", "Return", "shift+Tab", "Return", "Tab"]:
            caliburn.press(key)
            time.sleep(0.6)
        caliburn.shot(options.screenshots, "delete")
        caliburn.press("Return")
        time.sleep(1.5)
        caliburn.shot(options.screenshots, "deleted")
        check("a space can be deleted while it is in front", caliburn.browser.poll() is None and here() == ["space=personal"], caliburn.last_words()[-300:])
        visit(f"{bank}/after", "/after")
        check("a site without its space opens here, without a login", requests("/after")[-1]["cookies"] == [] and here() == ["space=personal"], requests("/after"))
        folders = folder / "chromium"
        os.killpg(caliburn.browser.pid, signal.SIGTERM)
        caliburn.browser.wait(20)
        caliburn.start(f"{home}/again")
        wait(lambda: requests("/again"), 45)
        left = sorted(p.name for p in folders.iterdir() if p.name.startswith("Space-"))
        check("nothing of a deleted space is left after a restart", requests("/again") and not left, left)
    finally:
        caliburn.close(options.screenshots)
    if options.json:
        options.json.write_text(json.dumps(results, indent=1))
    failed = sum(not r["passed"] for r in results)
    print(f"{len(results) - failed} of {len(results)} checks passed")
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
