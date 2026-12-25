#!/usr/bin/env python3
"""Use one site in several spaces of a real Caliburn and look for anything that gets from one into the other.

    tests/spaces/run.py target/debug/caliburn [--json results.json] [--screenshots DIR]

Needs dbus-daemon, xdotool and, without a display, Xvfb. Not as root: Chromium's sandbox has to work.
Nothing leaves this computer, and the real profile is not touched.
"""

import argparse
import http.server
import json
import pathlib
import shutil
import sys
import threading
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from harness import Caliburn, serve, wait

HERE = pathlib.Path(__file__).resolve().parent
said, stamps, lock = [], [0], threading.Lock()


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(HERE), **kwargs)

    def log_message(self, *args):
        pass

    def answer(self, text, *headers):
        self.send_response(200)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(text)))
        self.end_headers()
        self.wfile.write(text.encode())

    def do_GET(self):
        if self.path == "/sent":
            self.answer(self.headers.get("Cookie", ""), ("Cache-Control", "no-store"))
        elif self.path == "/stamp":
            with lock:
                stamps[0] += 1
                stamp = str(stamps[0])
            self.answer(stamp, ("Cache-Control", "max-age=9999"))
        else:
            super().do_GET()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        with lock:
            said.append(body)
        self.answer("")


def heard(what, **more):
    with lock:
        return [s for s in said if s["what"] == what and all(s.get(k) == v for k, v in more.items())]


def prepare(caliburn, port):
    """A profile with three spaces and an extension that tells everything it sees. The third is without extensions."""
    spy = caliburn.work / "spy"
    shutil.copytree(HERE / "spy", spy)
    background = spy / "background.js"
    background.write_text(background.read_text().replace("PORT", str(port)))
    quiet = "UPDATE spaces SET extensions = 0 WHERE name = 'Quiet';"
    return caliburn.prepare({1: "Personal", 2: "Work", 3: "Quiet"}, more=quiet + caliburn.extension(spy))


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("caliburn", type=pathlib.Path)
    options.add_argument("--json", type=pathlib.Path)
    options.add_argument("--screenshots", type=pathlib.Path)
    options = options.parse_args()

    caliburn = Caliburn(options.caliburn, "spaces")
    port = serve(Handler)
    profile = prepare(caliburn, port)
    results = []

    def check(name, passed, detail=""):
        results.append({"name": name, "passed": bool(passed), "detail": str(detail)})
        print(("ok      " if passed else "FAILED  ") + name + (f"  ({detail!r:.400})" if not passed else ""), flush=True)

    address = lambda name: f"http://localhost:{port}/page.html?name={name}"

    def visit(name, start=False):
        """Open the page in the space in front, and give back what it found."""
        url = address(name)
        caliburn.start(url) if start else caliburn.open(url)
        if not wait(lambda: heard("found", name=name), 45):
            caliburn.shot(options.screenshots, f"silent-{name}")
            sys.exit(f"the page {name} never told what it found: {said}\n{caliburn.last_words()}")
        return heard("found", name=name)[0]

    def enter(number):
        caliburn.press(f"ctrl+alt+{number}")
        time.sleep(1.5)
        caliburn.shot(options.screenshots, f"space-{number}")

    nothing = {"cookie": "", "local": "", "session": "", "database": "", "cache": "", "worker": 0, "shared": ""}
    left = lambda name: nothing | {"cookie": f"name={name}", "local": name, "database": name, "cache": name, "worker": 1}
    seen = lambda page: {key: page.get("found", {}).get(key) for key in nothing}
    spied = lambda name: next(iter(heard("spy", page=address(name))), {})
    others = lambda own, text: [name for name in ("one", "two", "three") if name != own and name in json.dumps(text)]
    try:
        first = visit("one", start=True)
        works = wait(lambda: spied("one").get("tabs"), 20)
        check("the page and the extension work as they should", works and seen(first) == nothing, f"{first} {heard('spy')}")

        enter(2)
        second = visit("two")
        check("a page finds nothing of itself from another space", seen(second) == nothing, second)
        check("a server gets no cookie from another space", second["found"]["sent"] == "name=two", second)
        check("nothing comes out of another space's cache", second["found"]["stamp"] != first["found"]["stamp"], f"{first} {second}")
        wait(lambda: spied("two").get("tabs"), 20)
        visit("two-attack")
        tried = wait(lambda: heard("attacked"), 30) and set(spied("one")["ids"]) <= set(heard("attacked")[0]["tried"])
        time.sleep(1)
        with lock:
            said[:] = [s for s in said if s["what"] != "alive"]
        alive = wait(lambda: heard("alive", name="one"), 10)
        check("an extension cannot touch a tab of another space", tried and not heard("attacked")[0]["done"] and alive, f"alive: {alive}, tried: {tried}, {[s['done'] for s in heard('attacked')]}")

        enter(3)
        third = visit("three")
        check("a page finds nothing of itself in a third space either", seen(third) == nothing, third)
        time.sleep(3)
        check("a space without extensions has none", not spied("three"), spied("three"))

        enter(1)
        back = visit("one-again")
        check("a page finds its own things again after a change of space", seen(back) == left("one") | {"shared": "one"}, back)
        wait(lambda: spied("one-again"), 20)
        reports = {own: [s for s in heard("spy") if s["page"].startswith(address(own))] for own in ("one", "two")}
        mixed = {own: [s for s in all if others(own, [s["tabs"], s["cookies"]])] for own, all in reports.items()}
        check("an extension sees the tabs and logins of its own space only", all(reports.values()) and not any(mixed.values()), mixed)
        who = {own: {s["me"] for s in all} for own, all in reports.items()}
        check("an extension keeps what it stores for every space apart", all(len(w) == 1 for w in who.values()) and who["one"] != who["two"], who)
        told = {own: [s for s in heard("event") if s["me"] in me] for own, me in who.items()}
        mixed = {own: [s for s in all if others(own, s["message"])] for own, all in told.items()}
        check("an extension is told only what happens in its own space", all(told.values()) and not any(mixed.values()), mixed)
        talk = [s for s in heard("heard") if s["name"].split("-")[0] != s["from"].split("-")[0]]
        check("pages of two spaces cannot talk to each other", heard("heard") and not talk, talk)

        # What is on the disk keeps the wall up as well.
        caliburn.press("ctrl+q")
        caliburn.browser.wait(20)
        asleep = {"shared": ""}  # a tab that came back may have started it already
        late = visit("one-late", start=True)
        enter(2)
        later = visit("two-late")
        check("every space finds its own things after a restart", seen(late) | asleep == left("one-again") and seen(later) | asleep == left("two-attack"), f"{late} {later}")
        folders = sorted(p.name for p in (profile / "chromium").iterdir() if (p / "Preferences").exists())
        check("every space has a folder of its own", {"Default", "Space-2", "Space-3"} <= set(folders), folders)
    finally:
        caliburn.close(options.screenshots)
    if options.json:
        options.json.write_text(json.dumps(results, indent=1))
    failed = sum(not r["passed"] for r in results)
    print(f"{len(results) - failed} of {len(results)} checks passed")
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
