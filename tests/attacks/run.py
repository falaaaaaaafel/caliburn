#!/usr/bin/env python3
"""Open hostile pages in a real Caliburn and check what they get.

    tests/attacks/run.py target/debug/caliburn [--json results.json] [--screenshots DIR]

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
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time

HOSTS = ["stranger.example", "tracker.example", "plain.example", "impostor.example"]
HTTPS, IMPOSTOR, HTTP = 8943, 8944, 8931
HERE = pathlib.Path(__file__).resolve().parent
LOOPBACK = "127.0.0.1"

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


def serve(port, context=None):
    server = http.server.ThreadingHTTPServer((LOOPBACK, port), Handler)
    if context:
        server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()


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


def processes(root):
    """Command line and status of the browser and everything it started."""
    everything = {}
    for entry in pathlib.Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                everything[int(entry.name)] = ((entry / "cmdline").read_bytes().replace(b"\0", b" ").decode(), (entry / "status").read_text())
            except OSError:
                pass
    parent = {pid: int(re.search(r"PPid:\s*(\d+)", status)[1]) for pid, (_, status) in everything.items()}
    found = {root}
    while more := {pid for pid, above in parent.items() if above in found} - found:
        found |= more
    return {pid: everything[pid] for pid in found if pid in everything}


def handles(pid):
    """What the open files of a process are."""
    found = set()
    for entry in pathlib.Path(f"/proc/{pid}/fd").glob("*"):
        try:
            found.add(os.readlink(entry))
        except OSError:
            pass
    return found


def wait(condition, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(0.2)
    return False


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("caliburn", type=pathlib.Path)
    options.add_argument("--json", type=pathlib.Path)
    options.add_argument("--screenshots", type=pathlib.Path)
    options = options.parse_args()
    if os.geteuid() == 0:
        sys.exit("run this as a normal user: Chromium's sandbox does not work as root")
    for host in HOSTS:
        try:
            assert socket.gethostbyname(host) == LOOPBACK
        except (OSError, AssertionError):
            sys.exit(f"add this line to /etc/hosts first:\n{LOOPBACK} {' '.join(HOSTS)}")

    work = pathlib.Path(tempfile.mkdtemp(prefix="caliburn-attacks-"))
    home = work / "home"
    folders = {f"XDG_{name}": home / name.lower() for name in ["CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "RUNTIME_DIR"]}
    for folder in folders.values():
        folder.mkdir(parents=True, mode=0o700)
    # Without the proxy of this computer: the pages are here.
    inherited = {k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")}
    environment = inherited | {"HOME": str(home)} | {k: str(v) for k, v in folders.items()}
    for port, context in zip((HTTPS, IMPOSTOR), certificates(work, home)):
        serve(port, context)
    serve(HTTP)

    display = None
    if not environment.get("DISPLAY") and not environment.get("WAYLAND_DISPLAY"):
        read, write = os.pipe()
        display = subprocess.Popen(["Xvfb", "-displayfd", str(write), "-screen", "0", "1366x768x24"], pass_fds=[write], stderr=subprocess.DEVNULL)
        environment["DISPLAY"] = ":" + os.read(read, 16).decode().strip()

    program = str(options.caliburn.resolve())
    log = open(work / "caliburn.log", "w+")
    # Everything on one bus, so that a second start finds the first.
    bus = subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"], stdout=subprocess.PIPE, env=environment, text=True)
    environment["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
    environment.pop("WAYLAND_DISPLAY", None) if display else None

    def shot(name):
        if options.screenshots and shutil.which("import"):
            options.screenshots.mkdir(parents=True, exist_ok=True)
            subprocess.run(["import", "-window", "root", str(options.screenshots / f"{name}.png")], env=environment)

    results = []

    def check(name, passed, detail=""):
        results.append({"name": name, "passed": bool(passed), "detail": str(detail)})
        print(("ok      " if passed else "FAILED  ") + name + (f"  ({detail!r:.300})" if not passed else ""), flush=True)

    browser = subprocess.Popen([program, f"https://stranger.example:{HTTPS}/attack.html"], env=environment, stdout=log, stderr=log, start_new_session=True)
    goto = lambda url: subprocess.run([program, url], env=environment, stdout=log, stderr=log, timeout=20)
    try:
        started = time.monotonic()
        if not wait(lambda: f"stranger.example:{HTTPS}" in reports, 60):
            shot("no-report")
            log.seek(0)
            sys.exit(f"the first page never reported; requests: {requests}\n{log.read()[-3000:]}")
        first = time.monotonic() - started
        shot("stranger")
        goto(f"http://localhost:{HTTP}/attack.html")
        wait(lambda: f"localhost:{HTTP}" in reports, 30)
        goto(f"http://plain.example:{HTTP}/attack.html")
        goto(f"https://impostor.example:{IMPOSTOR}/attack.html")
        goto(f"https://stranger.example:{HTTPS}/leave.html")
        wait(lambda: "still here" in reports, 15)
        shot("left")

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

        alive = processes(browser.pid)
        lines = {pid: line for pid, (line, _) in alive.items()}
        check("nothing was sent to a server with a false certificate", not [r for r in requests if r[0] == IMPOSTOR], requests)

        check("a page cannot open the settings in its own place", "still here" in reports)

        # Chromium forks pages from a small process and leaves its name on them: they are the ones without children.
        parents = {int(re.search(r"PPid:\s*(\d+)", status)[1]) for _, status in alive.values()}
        pages = [pid for pid, line in lines.items() if "--type=zygote" in line and "--no-zygote-sandbox" not in line and pid not in parents]
        filtered = lambda pid: "Seccomp:\t2" in alive[pid][1]
        spaces = lambda pid: len(re.search(r"NSpid:(.*)", alive[pid][1])[1].split())  # one number per nested process table
        check("every site has a process of its own", len(pages) >= 3, lines)
        check("no page process without a system call filter", pages and all(map(filtered, pages)), pages)
        check("no page process sees other programs", pages and all(spaces(pid) > 1 for pid in pages), [spaces(p) for p in pages])
        network = [pid for pid, line in lines.items() if "NetworkService" in line]
        check("the network process has a system call filter", network and all(map(filtered, network)), [lines[p] for p in network])
        if options.screenshots:
            (options.screenshots / "processes.txt").write_text("".join(f"{pid} {line[:160]}\n{status}\n" for pid, (line, status) in alive.items()))
        weak = [line for line in lines.values() if re.search(r"--no-sandbox|--disable-setuid-sandbox|--remote-debugging|--disable-web-security|--disable-site-isolation", line)]
        check("no process runs with a weakened setup", not weak, weak)
        listening = {row.split()[9] for table in pathlib.Path("/proc/net").glob("tcp*") for row in table.read_text().splitlines()[1:] if row.split()[3] == "0A"}
        mine = [line for pid, line in lines.items() if any(f"socket:[{inode}]" in handles(pid) for inode in listening)]
        check("the browser listens on no port", not mine, mine)
        open_to_others = [str(p) for p in folders["XDG_DATA_HOME"].rglob("*.db") if any(q.stat().st_mode & 0o077 == 0 for q in [p, *p.parents][:6]) is False]
        check("no other user can read the profile", not open_to_others, open_to_others)
        print(f"first page ready after {first:.1f} s")
    finally:
        for process in (browser, bus, display):
            if process and process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM) if process is browser else process.terminate()
        time.sleep(0.5)
        if options.screenshots:
            shutil.copy(work / "caliburn.log", options.screenshots)
        log.close()
        shutil.rmtree(work, ignore_errors=True)
    if options.json:
        options.json.write_text(json.dumps(results, indent=1))
    failed = sum(not r["passed"] for r in results)
    print(f"{len(results) - failed} of {len(results)} attacks were stopped")
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
