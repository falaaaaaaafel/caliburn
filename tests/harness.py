"""A real Caliburn on a profile, a screen and a session bus of its own, for the tests in this folder."""

import hashlib
import http.server
import os
import pathlib
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

LOOPBACK = "127.0.0.1"


def serve(handler, port=0, context=None):
    """Serve pages from this computer in the background. Returns the port."""
    server = http.server.ThreadingHTTPServer((LOOPBACK, port), handler)
    if context:
        server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def wait(condition, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(0.2)
    return False


class Caliburn:
    def __init__(self, program, name, own_screen=False, services=()):
        """`services` are the programs that may start when somebody asks for them on the bus."""
        if os.geteuid() == 0:
            sys.exit("run this as a normal user: Chromium's sandbox does not work as root")
        self.program = str(program.resolve())
        # A command that starts another one, given after it.
        self.wrapper = []
        self.work = pathlib.Path(tempfile.mkdtemp(prefix=f"caliburn-{name}-"))
        self.home = self.work / "home"
        folders = {f"XDG_{kind}": self.home / kind.lower() for kind in ["CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "RUNTIME_DIR"]}
        for folder in folders.values():
            folder.mkdir(parents=True, mode=0o700)
        self.data = folders["XDG_DATA_HOME"]
        # Without the proxy of this computer: the pages are here.
        self.environment = {k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")}
        self.environment |= {"HOME": str(self.home)} | {k: str(v) for k, v in folders.items()}
        self.log = open(self.work / "caliburn.log", "w+")
        self.browser = self.screen = None
        if own_screen:
            self.environment.pop("DISPLAY", None)
            self.environment.pop("WAYLAND_DISPLAY", None)
        if not self.environment.get("DISPLAY") and not self.environment.get("WAYLAND_DISPLAY"):
            read, write = os.pipe()
            self.screen = subprocess.Popen(["Xvfb", "-displayfd", str(write), "-screen", "0", "1366x768x24"], pass_fds=[write], stderr=subprocess.DEVNULL)
            self.environment["DISPLAY"] = ":" + os.read(read, 16).decode().strip()
        # Everything on one bus, so that a second start finds the first. It starts no other programs of this
        # computer: with an empty home its keyring asks for a new password, and no page loads until then.
        (self.work / "services").mkdir()
        for service in services:
            shutil.copy(f"/usr/share/dbus-1/services/{service}.service", self.work / "services")
        settings = self.work / "bus.conf"
        settings.write_text(f"""
            <busconfig>
              <type>session</type>
              <listen>unix:path={self.work}/bus</listen>
              <auth>EXTERNAL</auth>
              <servicedir>{self.work}/services</servicedir>
              <policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy>
            </busconfig>
        """)
        self.bus = subprocess.Popen(["dbus-daemon", f"--config-file={settings}", "--nofork", "--print-address=1"], stdout=subprocess.PIPE, env=self.environment, text=True)
        self.environment["DBUS_SESSION_BUS_ADDRESS"] = self.bus.stdout.readline().strip()

    def prepare(self, spaces, front=1, more=""):
        """A profile with these spaces, given as {number: name}, and the one numbered `front` in front.
        `more` is SQL. Returns its folder."""
        folder = self.data / "caliburn/default"
        folder.mkdir(parents=True, mode=0o700)
        with sqlite3.connect(folder / "caliburn.db") as db:
            db.executescript(f"""
                CREATE TABLE spaces (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, color INTEGER NOT NULL DEFAULT 0,
                    symbol INTEGER NOT NULL DEFAULT 0, extensions INTEGER NOT NULL DEFAULT 1, position INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                INSERT INTO settings (key, value) VALUES ('space', '{front}');
            """)
            db.executemany("INSERT INTO spaces (id, name, color, symbol) VALUES (?1, ?2, ?1 - 1, ?1 - 1)", spaces.items())
            db.executescript(more)
        return folder

    @staticmethod
    def extension(folder):
        """SQL for `prepare`: the extension in this folder is installed."""
        # Chromium names an unpacked extension after its folder.
        name = "".join(chr(ord("a") + int(digit, 16)) for digit in hashlib.sha256(str(folder).encode()).hexdigest()[:32])
        return f"""
            CREATE TABLE chrome_extensions (id TEXT PRIMARY KEY, name TEXT NOT NULL, version TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
                dir TEXT NOT NULL, source TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, pinned INTEGER NOT NULL DEFAULT 1, installed_at INTEGER NOT NULL);
            INSERT INTO chrome_extensions (id, name, version, dir, source, installed_at) VALUES ('{name}', 'Test', '1.0', '{folder}', 'unpacked', 1);
        """

    def start(self, url, *options):
        self.browser = subprocess.Popen([*self.wrapper, self.program, *options, url], env=self.environment, stdout=self.log, stderr=self.log, start_new_session=True)

    def open(self, url):
        """Open an address in the running browser."""
        subprocess.run([self.program, url], env=self.environment, stdout=self.log, stderr=self.log, timeout=20)

    def click(self, x, y, button=1):
        """Click into the window, which fills a screen of its own."""
        subprocess.run(["xdotool", "mousemove", str(x), str(y), "click", str(button)], env=self.environment, check=True)

    def type(self, text):
        """Type into whatever has the keyboard since the last key."""
        subprocess.run(["xdotool", "type", "--delay", "15", text], env=self.environment, check=True)

    def press(self, key, times=1, every=0):
        """Press a key in the window under the pointer; `every` is in seconds."""
        # Without a window manager nobody else gives it the focus.
        place = subprocess.run(["xdotool", "getmouselocation", "--shell"], env=self.environment, check=True, capture_output=True, text=True).stdout
        subprocess.run(["xdotool", "windowfocus", "--sync", re.search(r"WINDOW=(\d+)", place)[1]], env=self.environment, check=True, timeout=10)
        subprocess.run(["xdotool", "key", "--repeat", str(times), "--delay", str(int(every * 1000)), key], env=self.environment, check=True)

    def shot(self, folder, name):
        if folder and shutil.which("import"):
            folder.mkdir(parents=True, exist_ok=True)
            subprocess.run(["import", "-window", "root", str(folder / f"{name}.png")], env=self.environment)

    def picture(self, height):
        """The uppermost rows of the screen: ((x, y), (red, green, blue)) for every pixel."""
        raw = subprocess.run(["import", "-window", "root", "-crop", f"1366x{height}+0+0", "-depth", "8", "rgb:-"], env=self.environment, check=True, capture_output=True).stdout
        return [((at // 3 % 1366, at // 3 // 1366), tuple(raw[at : at + 3])) for at in range(0, len(raw), 3)]

    def last_words(self):
        self.log.seek(0)
        return self.log.read()[-3000:]

    def processes(self):
        """Command line and status of the browser and everything it started."""
        everything = {}
        for entry in pathlib.Path("/proc").iterdir():
            if entry.name.isdigit():
                try:
                    everything[int(entry.name)] = ((entry / "cmdline").read_bytes().replace(b"\0", b" ").decode(), (entry / "status").read_text())
                except OSError:
                    pass
        parent = {pid: int(re.search(r"PPid:\s*(\d+)", status)[1]) for pid, (_, status) in everything.items()}
        found = {self.browser.pid}
        while more := {pid for pid, above in parent.items() if above in found} - found:
            found |= more
        return {pid: everything[pid] for pid in found if pid in everything}

    def close(self, keep=None):
        """End everything this test started. `keep` is a folder for the browser's messages."""
        if self.browser and self.browser.poll() is None:
            os.killpg(self.browser.pid, signal.SIGTERM)
        for process in (self.bus, self.screen):
            if process and process.poll() is None:
                process.terminate()
        time.sleep(0.5)
        if keep:
            keep.mkdir(parents=True, exist_ok=True)
            shutil.copy(self.work / "caliburn.log", keep)
        self.log.close()
        shutil.rmtree(self.work, ignore_errors=True)


def pages(processes):
    """The processes that run pages. Chromium forks them from a small process and leaves its name on
    them: they are the ones without children."""
    parents = {int(re.search(r"PPid:\s*(\d+)", status)[1]) for _, status in processes.values()}
    return [pid for pid, (line, _) in processes.items() if "--type=zygote" in line and "--no-zygote-sandbox" not in line and pid not in parents]
