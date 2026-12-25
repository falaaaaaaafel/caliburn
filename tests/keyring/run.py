#!/usr/bin/env python3
"""A real Caliburn with a real GNOME Keyring that asks for its password before any page can load.

    tests/keyring/run.py target/debug/caliburn [--json results.json] [--screenshots DIR]

Needs gnome-keyring, dbus-daemon, xdotool, ImageMagick and, without a display, Xvfb. Not as root.
The keyring is a new one that is thrown away; the user's own is not touched.
"""

import argparse
import glob
import http.server
import json
import pathlib
import re
import sqlite3
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from harness import Caliburn, serve, wait

SERVICES = ["org.freedesktop.secrets", "org.gnome.keyring", "org.gnome.keyring.SystemPrompter", "org.gnome.keyring.PrivatePrompter"]
PASSWORD = "only for this test"
# With a key of the keyring, and with the one that is in Chromium's source code.
SAFE, OPEN = b"v11", b"v10"
asked = []


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        asked.append((self.path, self.headers.get("Cookie", "")))
        name = self.path.strip("/")
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Set-Cookie", f"{name}=1; Max-Age=99999")
        self.end_headers()
        self.wfile.write(f"<title>{name}</title><body style='background:#fff'>{name}".encode())


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("caliburn", type=pathlib.Path)
    options.add_argument("--json", type=pathlib.Path)
    options.add_argument("--screenshots", type=pathlib.Path)
    options = options.parse_args()
    caliburn = Caliburn(options.caliburn, "keyring", own_screen=True, services=SERVICES)
    port = serve(Handler)
    checks = {}

    def check(name, passed, more=""):
        checks[name] = bool(passed)
        print(f"{'ok  ' if passed else 'FAIL'}  {name}{f': {more}' if more and not passed else ''}", flush=True)

    def run(*command):
        return subprocess.run(command, env=caliburn.environment, capture_output=True, text=True).stdout.strip()

    def question():
        """The window in which the keyring asks for its password."""
        return run("xdotool", "search", "--onlyvisible", "--class", "prompter").split()[-1:]

    def closed():
        """The window in which Caliburn says that the keyring did not open."""
        return [w for w in run("xdotool", "search", "--onlyvisible", "--name", "^Caliburn$").split() if 480 < int(re.search(r"WIDTH=(\d+)", run("xdotool", "getwindowgeometry", "--shell", w))[1]) < 700]

    def answer(*texts):
        """Fill in the fields of the keyring's question; without texts, cancel it."""
        run("xdotool", "windowfocus", *question())
        time.sleep(0.5)
        for number, text in enumerate(texts):
            if number:
                run("xdotool", "key", "Tab")
            caliburn.type(text)
        run("xdotool", "key", "Return" if texts else "Escape")

    def came(name):
        return next((cookies for path, cookies in list(asked) if path == f"/{name}"), None)

    def click(window, *place):
        """Click into it, seen from its lower right corner."""
        size = dict(line.split("=") for line in run("xdotool", "getwindowgeometry", "--shell", window).splitlines())
        caliburn.click(int(size["X"]) + int(size["WIDTH"]) - place[0], int(size["Y"]) + int(size["HEIGHT"]) - place[1])

    def key(*names):
        """Press them in Caliburn's window about the keyring."""
        run("xdotool", "windowfocus", *closed())
        time.sleep(0.2)
        run("xdotool", "key", "--delay", "100", *names)
        time.sleep(0.2)

    def stop(lock=False):
        # As at the end of a session.
        caliburn.browser.terminate()
        caliburn.browser.wait(15)
        if lock:
            pid = run("dbus-send", "--session", "--print-reply=literal", "--dest=org.freedesktop.DBus", "/", "org.freedesktop.DBus.GetConnectionUnixProcessID", "string:org.freedesktop.secrets").split()[-1]
            run("kill", pid)
            time.sleep(1)

    def saved():
        """How each cookie on the disk is sealed."""
        found = {}
        for file in glob.glob(f"{caliburn.data}/caliburn/default/chromium/*/Cookies"):
            with sqlite3.connect(f"file:{file}?mode=ro", uri=True) as db:
                found |= {name: bytes(sealed[:3]) for name, sealed in db.execute("SELECT name, encrypted_value FROM cookies")}
        return found

    def start(name):
        caliburn.start(f"http://localhost:{port}/{name}")

    def shot(name):
        caliburn.shot(options.screenshots, name)

    try:
        start("new")
        check("a keyring without a password asks for one", wait(question, 10))
        time.sleep(2)
        check("Caliburn waits for the answer", came("new") is None and not closed())
        shot("1-asking")
        answer(PASSWORD, PASSWORD)
        check("then the page loads", wait(lambda: came("new") is not None, 10))
        time.sleep(1)
        stop()
        check("its cookie is on the disk, sealed with a key of the keyring", saved().get("new") == SAFE, saved())

        start("again")
        check("an open keyring asks nothing", wait(lambda: came("again") is not None, 10) and not question())
        check("the cookie is still there", "new=1" in (came("again") or ""), came("again"))
        stop(lock=True)

        start("locked")
        check("a locked keyring asks for its password", wait(question, 10))
        answer()
        check("Caliburn says so when it is refused", wait(closed, 5))
        time.sleep(1)
        shot("2-refused")
        check("and loads nothing", came("locked") is None)
        click(closed()[0], 80, 48)
        check("it asks once more", wait(question, 5) and not closed())
        answer(PASSWORD)
        check("the page loads when the keyring opens", wait(lambda: came("locked") is not None, 10))
        check("the refusal cost no cookie", "new=1" in (came("locked") or ""), came("locked"))
        time.sleep(1)
        shot("3-opened")
        stop(lock=True)

        start("without")
        wait(question, 10)
        answer()
        wait(closed, 5)
        time.sleep(0.5)
        key("Tab")
        shot("4-keyboard")
        key("Return")
        check("it starts without the keyring if the user wants that", wait(lambda: came("without") is not None, 10))
        check("and is signed out then", came("without") == "", came("without"))
        time.sleep(1)
        shot("5-without")
        stop()
        check("what is saved then is not sealed", saved().get("without") == OPEN, saved())

        start("closed")
        wait(question, 10)
        answer()
        wait(closed, 5)
        time.sleep(0.5)
        key("Tab", "Escape")
        check("it ends when the user leaves that window", wait(lambda: caliburn.browser.poll() is not None, 5) and came("closed") is None)
    finally:
        caliburn.close(options.screenshots)
    if options.json:
        options.json.write_text(json.dumps(checks, indent=1))
    sys.exit(not all(checks.values()))


if __name__ == "__main__":
    main()
