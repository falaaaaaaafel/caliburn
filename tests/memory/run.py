#!/usr/bin/env python3
"""A video and four more tabs in the memory that a 2 GB laptop has left for its browser.

    tests/memory/run.py target/release/caliburn [--limit 1100] [--spaces] [--json results.json] [--screenshots DIR]

Caliburn runs in a control group that may not use more than `--limit` MB, without swap: if it needs
more, Linux ends one of its processes and the test fails. The pages are made up, but as heavy as real
ones; nothing leaves this computer. Needs ffmpeg, xdotool, Xvfb, dbus-daemon and a systemd session.
Another way into a control group can be given with `--wrap`. With `--spaces` the tabs are in three
spaces, each with storage of its own.
"""

import argparse
import http.server
import json
import os
import pathlib
import re
import shlex
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from harness import Caliburn, serve, wait

HERE = pathlib.Path(__file__).resolve().parent
# Another site each, so that each gets a process.
OTHERS = {"news": "heap=40&cards=120", "shop": "heap=40&cards=200", "mail": "heap=60&cards=60", "forum": "heap=30&cards=150"}
WATCH = "name=watch&heap=120&cards=60&video"
MB = 1 << 20

reports, lock = [], threading.Lock()


def handler(files):
    class Handler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(files), **kwargs)

        def log_message(self, *args):
            pass

        def end_headers(self):
            self.send_header("Cache-Control", "max-age=3600")
            super().end_headers()

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            with lock:
                reports.append(body | {"time": time.time()})
            self.send_response(204)
            self.end_headers()

    return Handler


def seen(name, what, after=0.0):
    with lock:
        return next((r for r in reports if r["name"] == name and r["what"] == what and r["time"] > after), None)


def latest(name):
    with lock:
        return next(r for r in reversed(reports) if r["name"] == name)


class Group:
    """The control group of a process, of either version."""

    def __init__(self, pid):
        for line in pathlib.Path(f"/proc/{pid}/cgroup").read_text().splitlines():
            _, kinds, path = line.split(":", 2)
            if kinds == "memory":
                self.dir, self.names = pathlib.Path("/sys/fs/cgroup/memory" + path), ("memory.limit_in_bytes", "memory.usage_in_bytes", "total_cache", "total_shmem", "memory.oom_control")
                return
            if kinds == "" and pathlib.Path(f"/sys/fs/cgroup{path}/memory.max").exists():
                self.dir, self.names = pathlib.Path("/sys/fs/cgroup" + path), ("memory.max", "memory.current", "file", "shmem", "memory.events")

    def limit(self):
        text = (self.dir / self.names[0]).read_text().strip()
        return float("inf") if text == "max" else int(text)

    def used(self):
        """Without files that were read: they give way when memory is needed."""
        stat = dict(line.split() for line in (self.dir / "memory.stat").read_text().splitlines())
        return int((self.dir / self.names[1]).read_text()) - int(stat[self.names[2]]) + int(stat[self.names[3]])

    def killed(self):
        return int(re.search(r"^oom_kill (\d+)", (self.dir / self.names[4]).read_text(), re.M)[1])


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("caliburn", type=pathlib.Path)
    options.add_argument("--limit", type=int, default=1100, help="in MB")
    options.add_argument("--spaces", action="store_true")
    options.add_argument("--wrap", help="a command that starts another one in a control group with the limit")
    options.add_argument("--json", type=pathlib.Path)
    options.add_argument("--screenshots", type=pathlib.Path)
    options = options.parse_args()

    caliburn = Caliburn(options.caliburn, "memory", own_screen=True)
    space_of = {"shop": 2, "mail": 3, "forum": 1} if options.spaces else {}
    if options.spaces:
        caliburn.prepare({1: "Personal", 2: "Work", 3: "School"})
    if options.wrap:
        caliburn.wrapper = shlex.split(options.wrap)
    else:
        # systemd is asked over the real session, the browser gets the one of the test.
        session = ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
        real, own = ([f"{name}={where.get(name, '')}" for name in session] for where in (os.environ, caliburn.environment))
        limit = ["-p", f"MemoryMax={options.limit}M", "-p", "MemorySwapMax=0"]
        caliburn.wrapper = ["env", *real, "systemd-run", "--user", "--scope", "--quiet", *limit, "env", *own]
    files = caliburn.work / "pages"
    files.mkdir()
    for page in ("page.html", "page.js"):
        (files / page).write_bytes((HERE / page).read_bytes())
    ffmpeg = lambda *arguments: subprocess.run(["ffmpeg", "-v", "error", *map(str, arguments)], check=True, cwd=files)
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30", "-t", 6, "-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", 8, "-b:v", "2M", "video.webm")
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=1280x720", "-frames:v", 1, "picture.jpg")
    port = serve(handler(files))
    address = lambda host, query: f"http://{host}localhost:{port}/page.html?{query}"

    peak, stop = [0], threading.Event()
    results, checks = {}, []

    def check(name, passed, detail=""):
        checks.append(bool(passed))
        print(("ok      " if passed else "FAILED  ") + name + (f"  ({detail})" if detail else ""), flush=True)

    try:
        started = time.time()
        caliburn.start(address("news.", "name=news&" + OTHERS["news"]))
        if not wait(lambda: seen("news", "ready"), 60):
            caliburn.shot(options.screenshots, "no-report")
            sys.exit(f"the first page never reported\n{caliburn.last_words()}")
        results["first page ready after s"] = round(seen("news", "ready")["time"] - started, 1)
        inner = next(pid for pid, (line, _) in caliburn.processes().items() if "--type=" not in line and str(options.caliburn.resolve()) in line.split(" ")[0])
        group = Group(inner)
        if group.limit() > (options.limit + 1) * MB:
            sys.exit(f"Caliburn runs without the limit of {options.limit} MB")
        earlier = group.killed()

        def watch():
            while not stop.wait(0.1):
                try:
                    peak[0] = max(peak[0], group.used())
                except OSError:
                    return

        threading.Thread(target=watch, daemon=True).start()
        for name, query in list(OTHERS.items())[1:]:
            if name in space_of:
                caliburn.press(f"ctrl+alt+{space_of[name]}")
                time.sleep(0.5)
            caliburn.open(address(name + ".", f"name={name}&{query}"))
            check(f"{name} opens", wait(lambda: seen(name, "ready"), 30))
        caliburn.open(address("", WATCH))
        check("the video plays", wait(lambda: (seen("watch", "awake") or {}).get("played"), 30))
        results["most used while opening MB"] = round(peak[0] / MB)

        # A tab that nobody looks at sleeps after 20 seconds, or sooner if the memory is almost used up.
        awake = lambda: [name for name in OTHERS if time.time() - latest(name)["time"] < 4]
        check("the other tabs go to sleep", wait(lambda: not awake(), 45), f"awake: {', '.join(awake()) or 'none'}")
        caliburn.shot(options.screenshots, "watch")
        before = latest("watch")
        time.sleep(10)
        now = latest("watch")
        frames, dropped = now["frames"] - before["frames"], now["dropped"] - before["dropped"]
        results["video frames shown in 10 s"], results["of them dropped"] = frames, dropped
        check("the video keeps playing", now["played"] != before["played"] and frames > 240, f"{frames} frames in 10 s, {dropped} dropped")
        results["used with the video and four sleeping tabs MB"] = round(group.used() / MB)

        pressed = time.time()
        caliburn.press("ctrl+1")  # the first tab
        back = wait(lambda: seen("news", "ready", pressed), 15)
        results["a sleeping tab is back after s"] = round(seen("news", "ready", pressed)["time"] - pressed, 1) if back else None
        check("a sleeping tab comes back within 3 s", back and results["a sleeping tab is back after s"] <= 3, f"{results['a sleeping tab is back after s']} s")
        caliburn.shot(options.screenshots, "back")
        # Somebody opens one link after the other: there is never time to sit still.
        # In the first one they had begun to write.
        for number in range(10):
            caliburn.open(address(f"more{number}.", f"name=more{number}&heap=40&cards=120{'' if number else '&draft'}"))
            wait(lambda: seen(f"more{number}", "ready"), 5)
            time.sleep(1)
        opened = sum(bool(seen(f"more{number}", "ready")) for number in range(10))
        check("ten more tabs open one after another", opened == 10, f"{opened} did")
        check("the one with a half-written text stays awake", time.time() - latest("more0")["time"] < 4)
        caliburn.shot(options.screenshots, "more")
        killed = group.killed() - earlier
        check(f"nothing was ended for want of memory in {options.limit} MB", not killed, f"{killed} processes")
        results["most used MB"] = round(peak[0] / MB)
    finally:
        stop.set()
        caliburn.close(options.screenshots)
    if options.json:
        options.json.write_text(json.dumps(results | {"limit MB": options.limit, "passed": all(checks)}, indent=1))
    print("\n".join(f"{value:>8}  {name}" for name, value in results.items() if value is not None))
    sys.exit(not all(checks))


if __name__ == "__main__":
    main()
