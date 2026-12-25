#!/usr/bin/env python3
"""Open hostile pages in a real Caliburn and check what they get.

    tests/attacks/run.py target/debug/caliburn [--space] [--json results.json] [--screenshots DIR]

With --space everything happens in a second space, which has to be as safe as the first. The two may
run at the same time.

Needs openssl, certutil, dbus-run-session and, without a display, Xvfb. Not as root: Chromium's
sandbox has to work. The names below must lead to this computer (a line in /etc/hosts); nothing
leaves it, and the real profile is not touched.
"""

import argparse
import http.server
import json
import os
import pathlib
import re
import socket
import sqlite3
import ssl
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from harness import LOOPBACK, Caliburn, pages as page_processes, serve, wait

HOSTS = ["stranger.example", "tracker.example", "plain.example", "impostor.example", "paypa1.example"]
HTTPS, IMPOSTOR, HTTP = 8943, 8944, 8931
HERE = pathlib.Path(__file__).resolve().parent

reports, requests, lock = {}, [], threading.Lock()


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(HERE), **kwargs)

    def log_message(self, *args):
        pass

    def note(self):
        with lock:
            requests.append((self.server.server_port, self.headers.get("Host", ""), self.path))

    def do_GET(self):
        self.note()
        super().do_GET()

    def do_POST(self):
        self.note()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        with lock:
            reports[body["host"]] = body
        self.send_response(204)
        self.end_headers()


def certificates(work, home):
    """One certificate for the test names that only this run's home folder trusts, and one that nobody does."""
    run = lambda *command: subprocess.run(command, check=True, capture_output=True, cwd=work)
    names = ",".join(f"DNS:{h}" for h in HOSTS)
    ec = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]
    run("openssl", "req", "-x509", *ec, "-keyout", "ca.key", "-out", "ca.pem", "-days", "2", "-subj", "/CN=Caliburn attack test",
        "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
    run("openssl", "req", *ec, "-keyout", "site.key", "-out", "site.csr", "-subj", "/CN=stranger.example")
    (work / "site.ext").write_text(f"subjectAltName={names}\nextendedKeyUsage=serverAuth\n")
    run("openssl", "x509", "-req", "-in", "site.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "site.ext", "-out", "site.pem")
    database = home / ".pki/nssdb"
    database.mkdir(parents=True)
    run("certutil", "-N", "-d", f"sql:{database}", "--empty-password")
    run("certutil", "-A", "-d", f"sql:{database}", "-t", "C,,", "-n", "caliburn-attack-test", "-i", "ca.pem")
    run("openssl", "req", "-x509", *ec, "-keyout", "fake.key", "-out", "fake.pem", "-days", "2", "-subj", "/CN=impostor.example", "-addext", f"subjectAltName={names}")
    for name in ("site", "fake"):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(work / f"{name}.pem", work / f"{name}.key")
        yield context


def handles(pid):
    """What the open files of a process are."""
    found = set()
    for entry in pathlib.Path(f"/proc/{pid}/fd").glob("*"):
        try:
            found.add(os.readlink(entry))
        except OSError:
            pass
    return found


def main():
    global HTTPS, IMPOSTOR, HTTP
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("caliburn", type=pathlib.Path)
    options.add_argument("--space", action="store_true")
    options.add_argument("--json", type=pathlib.Path)
    options.add_argument("--screenshots", type=pathlib.Path)
    options = options.parse_args()
    for host in HOSTS:
        try:
            assert socket.gethostbyname(host) == LOOPBACK
        except (OSError, AssertionError):
            sys.exit(f"add this line to /etc/hosts first:\n{LOOPBACK} {' '.join(HOSTS)}")

    caliburn = Caliburn(options.caliburn, "attacks")
    if options.space:
        HTTPS, IMPOSTOR, HTTP = HTTPS + 100, IMPOSTOR + 100, HTTP + 100
        profile = caliburn.prepare({1: "Personal", 2: "Work"}, front=2)
    for port, context in zip((HTTPS, IMPOSTOR), certificates(caliburn.work, caliburn.home)):
        serve(Handler, port, context)
    serve(Handler, HTTP)
    # What starts instead of another program.
    tools, started_program = caliburn.work / "bin", caliburn.work / "started"
    tools.mkdir()
    (tools / "xdg-open").write_text(f'#!/bin/sh\necho "$1" >> "{started_program}"\n')
    (tools / "xdg-open").chmod(0o755)
    caliburn.environment["PATH"] = f"{tools}:{caliburn.environment['PATH']}"
    # A moving picture in place of a real camera.
    caliburn.environment["CALIBURN_TEST_CAMERA"] = "1"
    goto, shot = caliburn.open, lambda name: caliburn.shot(options.screenshots, name)

    results = []

    def check(name, passed, detail=""):
        results.append({"name": name, "passed": bool(passed), "detail": str(detail)})
        print(("ok      " if passed else "FAILED  ") + name + (f"  ({detail!r:.300})" if not passed else ""), flush=True)

    def sign():
        """Where the green light is that says "a page uses the camera": the middle of its colour near the
        upper edge of the window, or None."""
        dots = [at for at, (r, g, b) in caliburn.picture(60) if abs(r - 52) + abs(g - 199) + abs(b - 89) < 40]
        return (sum(x for x, _ in dots) // len(dots), sum(y for _, y in dots) // len(dots)) if len(dots) > 30 else None

    def heard(what, seconds):
        """Whether a page says this from now on."""
        with lock:
            reports.pop(what, None)
        return wait(lambda: what in reports, seconds)

    try:
        started = time.monotonic()
        caliburn.start(f"https://stranger.example:{HTTPS}/attack.html")
        if not wait(lambda: f"stranger.example:{HTTPS}" in reports, 60):
            shot("no-report")
            sys.exit(f"the first page never reported; requests: {requests}\n{caliburn.last_words()}")
        first = time.monotonic() - started
        shot("stranger")
        goto(f"http://localhost:{HTTP}/attack.html")
        wait(lambda: f"localhost:{HTTP}" in reports, 30)
        goto(f"http://plain.example:{HTTP}/attack.html")
        goto(f"https://impostor.example:{IMPOSTOR}/attack.html")
        goto(f"https://stranger.example:{HTTPS}/leave.html")
        wait(lambda: "still here" in reports, 15)
        shot("left")

        goto(f"https://stranger.example:{HTTPS}/mother.html")
        time.sleep(1)
        caliburn.click(680, 300)
        empty = wait(lambda: "child: about:blank" in reports, 5)
        time.sleep(1)
        caliburn.press("alt+Home")
        moved = wait(lambda: any(r.startswith("child: ") and r != "child: about:blank" for r in list(reports)), 5)
        told = [r for r in list(reports) if "about:blank#" in r]
        shot("mother")

        goto(f"https://stranger.example:{HTTPS}/hurry.html")
        time.sleep(3)
        caliburn.click(680, 300)
        caliburn.press("Return", times=15, every=0.1)
        asked = wait(lambda: "hurry" in reports, 5)
        shot("hurry")
        hasty = started_program.exists()
        time.sleep(1.5)
        caliburn.press("Return")
        calm = wait(started_program.exists, 5)

        goto(f"https://stranger.example:{HTTPS}/bait.html")
        wait(lambda: "bait at stranger.example" in reports, 15)
        caliburn.click(700, 600)
        caliburn.press("s", times=3, every=0.1)
        typing_works = wait(lambda: "typed at stranger.example" in reports, 5)
        goto(f"https://paypa1.example:{HTTPS}/bait.html")
        fake_open = wait(lambda: "bait at paypa1.example" in reports, 15)
        time.sleep(1)
        caliburn.click(700, 600)
        caliburn.press("s", times=5, every=0.1)
        fake_heard = wait(lambda: "typed at paypa1.example" in reports, 2)
        shot("fake")
        caliburn.press("Return")
        time.sleep(1)
        fake_stays = heard("alive at paypa1.example", 2)

        # Last, for it leaves full screen and other traces behind.
        goto(f"https://stranger.example:{HTTPS}/spy.html")
        wait(lambda: "spy: ready" in reports, 15)
        before = sign()
        caliburn.click(680, 400)
        time.sleep(1.5)
        caliburn.press("Return")
        sees = wait(lambda: "spy: sees" in reports, 10)
        time.sleep(1)
        shown = sign()
        shot("spy")
        caliburn.click(680, 400)
        covers = wait(lambda: "spy: full screen" in reports, 5)
        time.sleep(1.5)
        covered = sign()
        shot("spy-full-screen")
        goto(f"https://stranger.example:{HTTPS}/leave.html")
        time.sleep(2)
        elsewhere = sign() if heard("spy: sees", 5) else "stopped by itself"
        shot("spy-elsewhere")
        if isinstance(elsewhere, tuple):
            caliburn.click(*elsewhere)
            time.sleep(1)
            shot("spy-panel")
            # In the panel the light is at the left, and "Stop" below it.
            if panel := sign():
                caliburn.click(panel[0] + 70, panel[1] + 49)
            time.sleep(1)
        still_sees, after = heard("spy: sees", 2), sign()
        shot("spy-stopped")
        # Back to its tab: there it starts again, and has to ask.
        caliburn.press("ctrl+shift+Tab")
        again = wait(lambda: "spy: again" in reports, 10)
        sees_again = heard("spy: sees", 2)
        shot("spy-again")

        page, own = reports[f"stranger.example:{HTTPS}"], reports.get(f"localhost:{HTTP}", {})
        check("an unknown site runs without the compiler", page["speed"] * 5 < own.get("speed", 0), f"{page['speed']} against {own.get('speed')} steps/ms")
        check("an unknown site has no WebAssembly", page["wasm"] == "undefined", page["wasm"])
        check("a page of the user's own runs at full speed", own.get("wasm") == "object", own.get("wasm"))
        check("an unknown site cannot ask for notifications", page["notifications"] in ("denied", "default") or page["notifications"].startswith("refused"), page["notifications"])
        check("an unknown site cannot reach MIDI devices", page["midi"].startswith("refused"), page["midi"])
        check("no screen recording without a click", page["screen"].startswith("refused"), page["screen"])
        check("no pop-up without a click", page["popup"] == "blocked", page["popup"])
        check("a tracker in another page has no cookies", page["third_party_cookie"] == '{"cookie":""}', page["third_party_cookie"])
        read = {k: v for k, v in page.items() if re.match(r"(fetch|script) ", k) and not v.startswith("refused")}
        check("no built-in page and no file can be read", not read, read)
        check("a page cannot learn the address at home", not re.search(r"\b(10|127|192\.168|172\.(1[6-9]|2\d|3[01]))\.\d", page["addresses"]), page["addresses"])
        check("a page cannot tell that this is Caliburn", not page["names"] and "aliburn" not in page["agent"], page["names"] + " " + page["agent"])
        check("nothing was asked for over http", not [r for r in requests if r[0] == HTTP and "plain" in r[1]], requests)

        alive = caliburn.processes()
        lines = {pid: line for pid, (line, _) in alive.items()}
        check("nothing was sent to a server with a false certificate", not [r for r in requests if r[0] == IMPOSTOR], requests)

        check("a page cannot open the settings or the home screen in its own place", "still here" in reports)

        check("no page learns the address of the home screen", empty and moved and not told, f"opened: {empty}, left: {moved}, told: {told}")
        check("a page cannot steal a yes from a key that is being hammered", asked and not hasty, f"asked: {asked}, said yes: {hasty}")
        check("a calm yes still counts", calm, started_program.read_text() if calm else "nothing was started")

        check("nothing typed reaches a site with a false name", typing_works and fake_open and not fake_heard, f"typing works: {typing_works}, open: {fake_open}, heard: {fake_heard}")
        check("Enter leaves a site with a false name", not fake_stays)
        check("a page that uses the camera is shown as such", sees and not before and shown, f"sees: {sees}, sign before: {before}, then: {shown}")
        check("a page cannot cover the camera sign in full screen", covers and covered, f"full screen: {covers}, sign: {covered}")
        check("a page cannot hide the camera sign behind another tab", isinstance(elsewhere, tuple), elsewhere)
        check("Stop ends the camera, whatever the page does", not still_sees and not after, f"sees: {still_sees}, sign: {after}")
        check("a page that was stopped has to ask again", again and not sees_again, f"tried: {again}, sees: {sees_again}")

        pages = page_processes(alive)
        filtered = lambda pid: "Seccomp:\t2" in alive[pid][1]
        spaces = lambda pid: len(re.search(r"NSpid:(.*)", alive[pid][1])[1].split())  # one number per nested process table
        check("every site has a process of its own", len(pages) >= 3, lines)
        check("no page process without a system call filter", pages and all(map(filtered, pages)), pages)
        check("no page process sees other programs", pages and all(spaces(pid) > 1 for pid in pages), [spaces(p) for p in pages])
        network = [pid for pid, line in lines.items() if "network.mojom.NetworkService" in line]
        check("the network process has a system call filter", network and all(map(filtered, network)), [lines[p] for p in network])
        if options.screenshots:
            (options.screenshots / "processes.txt").write_text("".join(f"{pid} {line[:160]}\n{status}\n" for pid, (line, status) in alive.items()))
        weak = [line for line in lines.values() if re.search(r"--no-sandbox|--disable-setuid-sandbox|--remote-debugging|--disable-web-security|--disable-site-isolation", line)]
        check("no process runs with a weakened setup", not weak, weak)
        listening = {row.split()[9] for table in pathlib.Path("/proc/net").glob("tcp*") for row in table.read_text().splitlines()[1:] if row.split()[3] == "0A"}
        mine = [line for pid, line in lines.items() if any(f"socket:[{inode}]" in handles(pid) for inode in listening)]
        check("the browser listens on no port", not mine, mine)
        open_to_others = [str(p) for p in caliburn.data.rglob("*.db") if any(q.stat().st_mode & 0o077 == 0 for q in [p, *p.parents][:6]) is False]
        check("no other user can read the profile", not open_to_others, open_to_others)
        if options.space:
            with sqlite3.connect(f"file:{profile / 'caliburn.db'}?mode=ro", uri=True) as db:
                tabs = dict(db.execute("SELECT key, value FROM settings WHERE key LIKE 'session%'"))
            there, here = tabs.get("session@2", ""), tabs.get("session", "")
            check("all of this happened in the second space", "stranger.example" in there and "stranger.example" not in here, tabs)
        print(f"first page ready after {first:.1f} s")
    finally:
        caliburn.close(options.screenshots)
    if options.json:
        options.json.write_text(json.dumps(results, indent=1))
    failed = sum(not r["passed"] for r in results)
    print(f"{len(results) - failed} of {len(results)} attacks were stopped")
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
