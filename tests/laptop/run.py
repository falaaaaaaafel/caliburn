#!/usr/bin/env python3
"""How Caliburn runs on a real laptop with a real graphics card: start, motion, rest and memory.

    tests/laptop/run.py path/to/caliburn [--json results.json] [--screenshots DIR]

Run it in the session of the desktop (Hyprland or Sway) and leave keyboard and pointer alone for a
minute. Caliburn opens in a window with a profile of its own that is deleted afterwards. Keys and
scrolling are sent only while that window is in front; if another one gets there, the test ends.
Pictures show nothing but that window. Needs dbus-daemon; ffmpeg for the video, grim for pictures.
"""

import argparse
import json
import os
import pathlib
import re
import shutil
import statistics
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import wayland
from harness import Caliburn, serve, wait
from memory.run import handler, latest, reports, seen

HERE = pathlib.Path(__file__).resolve().parent
FRAME = re.compile(r"^frame (\d+) ms, (\d+) ms after the last$", re.M)
# At 60 pictures a second there are 16.7 ms between two of them. One that comes a whole one later was missed.
LATE = 25
# Longer than this is a rest between two motions, not a slow picture.
REST = 250


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("caliburn", type=pathlib.Path)
    options.add_argument("--json", type=pathlib.Path)
    options.add_argument("--screenshots", type=pathlib.Path)
    options.add_argument("--wait", type=int, default=0, help="seconds to give a warning before it begins")
    options = options.parse_args()
    if options.wait and shutil.which("notify-send"):
        subprocess.run(["notify-send", "-t", str(options.wait * 1000), "Caliburn", f"A test of about a minute begins in {options.wait} seconds. Please leave the keyboard and the pointer alone."])
    time.sleep(options.wait)

    caliburn = Caliburn(options.caliburn, "laptop")
    # The desktop is reached over its own folder, which is not the one of the test.
    caliburn.environment |= {"WAYLAND_DISPLAY": str(pathlib.Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]), "CALIBURN_FRAMES": "1"}
    files = caliburn.work / "pages"
    files.mkdir()
    shutil.copy(HERE / "page.html", files / "page.html")
    shutil.copy(HERE.parent / "memory/page.html", files / "video.html")
    shutil.copy(HERE.parent / "memory/page.js", files)
    film = shutil.which("ffmpeg") and subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30", "-t", "6", "-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-b:v", "2M", "video.webm"], cwd=files).returncode == 0
    if film:
        subprocess.run(["ffmpeg", "-v", "error", "-i", "video.webm", "-frames:v", "1", "picture.jpg"], cwd=files)
    port = serve(handler(files))
    results = {}

    def tell(name, value):
        results[name] = value
        print(f"{name}: {value}", flush=True)

    def window():
        mine = caliburn.processes()
        return next((w for w in wayland.windows() if w["pid"] in mine), None)

    def start(address, name, what, *options):
        """True if the page has shown itself. If not, everything that may tell why."""
        began = time.time()
        reached = lambda step: (found := seen(name, step, began)) and round(found["time"] - began, 2)
        caliburn.start(address, *options)
        if wait(window, 20):
            tell(f"{what}: window after s", round(time.time() - began, 2))
        if window() and wait(lambda: reached("ready"), 20):
            tell(f"{what}: page ready after s", reached("ready"))
            return True
        tell(f"{what}: FAILED", {"window": window(), "page read": reached("read"), "loaded": reached("loaded"), "shown": reached("ready")})
        tell("windows here", wayland.windows())
        shot(f"failed-{what.replace(' ', '-')}", window())
        for pid, (line, status) in caliburn.processes().items():
            kind = re.search(r"--type=\S+( --utility-sub-type=\S+)?", line)
            print(f"  {pid} {kind[0] if kind else line[:120]} {re.search(r'State:.*', status)[0]}")
        said = [line for line in log().splitlines() if not line.startswith("frame ")]
        print("\n".join(["  what it said:", *(f"  {line[:400]}" for line in said[-60:])]), flush=True)
        return False

    def stop():
        caliburn.browser.terminate()
        try:
            caliburn.browser.wait(10)
        except subprocess.TimeoutExpired:
            tell("does not end when it is asked to", True)
            caliburn.browser.kill()
            caliburn.browser.wait(5)

    def log():
        return (caliburn.work / "caliburn.log").read_text(errors="replace")

    def motion(name, act):
        """Do something and tell how even the pictures of it came."""
        before = len(log())
        act()
        time.sleep(0.6)
        drawn = [(int(took), int(since)) for took, since in FRAME.findall(log()[before:])]
        between = [since for _, since in drawn if since < REST]
        if len(between) < 5:
            return tell(name, f"only {len(between)} pictures")
        tell(name, {
            "pictures": len(between),
            "a second": round(1000 / statistics.mean(between), 1),
            "late": sum(since > LATE for since in between),
            "longest gap ms": max(between),
            "to draw one ms": round(statistics.mean(took for took, _ in drawn), 1),
        })

    def shot(name, place=None):
        place = place or wayland.focused()
        if options.screenshots and shutil.which("grim") and place and place["pid"] in caliburn.processes():
            options.screenshots.mkdir(parents=True, exist_ok=True)
            (x, y), (width, height) = place["at"], place["size"]
            subprocess.run(["grim", "-g", f"{x},{y} {width}x{height}", options.screenshots / f"{name}.png"])

    def busy():
        """Seconds of processor time that all its processes have used."""
        used = 0
        for pid in caliburn.processes():
            try:
                stat = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
            except OSError:
                continue
            used += int(stat[11]) + int(stat[12])
        return used / os.sysconf("SC_CLK_TCK")

    def rest(name, seconds=8):
        before, drawn, began = busy(), len(log()), time.monotonic()
        time.sleep(seconds)
        tell(f"{name}: processor in % of one core", round(100 * (busy() - before) / (time.monotonic() - began), 1))
        tell(f"{name}: pictures in {seconds} s", len(FRAME.findall(log()[drawn:])))

    def memory(name):
        """What it takes, with everything that is shared counted once."""
        used = 0
        for pid in caliburn.processes():
            try:
                used += int(re.search(r"^Pss:\s+(\d+)", pathlib.Path(f"/proc/{pid}/smaps_rollup").read_text(), re.M)[1])
            except (OSError, TypeError):
                # Chromium's sandbox hides some of them.
                used += int(re.search(r"RssAnon:\s+(\d+)", caliburn.processes().get(pid, ("", "RssAnon: 0"))[1])[1])
        tell(f"{name}: memory in MB", used // 1024)

    page = f"http://localhost:{port}/page.html"
    try:
        more = []
        if not start(page, "laptop", "first start"):
            stop()
            # Is it the graphics card? Then the rest is measured without it.
            more = ["--disable-gpu"]
            if not start(page, "laptop", "without the graphics card", *more):
                return
        time.sleep(3)
        stop()
        start(page, "laptop", "second start", *more)
        wayland.fill(caliburn.processes)
        time.sleep(4)
        place = window()
        tell("window", f"{place['size'][0]}x{place['size'][1]}")
        hands = wayland.Input(caliburn.processes)
        shot("page")
        hands.point(0.5, 0.5)
        time.sleep(0.5)
        rest("at rest")
        memory("one page")
        before = time.time()
        motion("scrolling down", lambda: hands.scroll(4, 14))
        shot("scrolled")
        motion("scrolling up", lambda: hands.scroll(4, -14))
        if wait(lambda: seen("laptop", "scrolled", before), 3):
            tell("scrolled to", max(r["to"] for r in list(reports) if r["what"] == "scrolled"))

        def cards():
            for _ in range(3):
                hands.press("a", "ctrl", "shift")
                time.sleep(0.9)

        motion("cards and back", cards)
        shot("cards")
        hands.press("Escape")
        time.sleep(0.8)

        def tab():
            hands.press("t", "ctrl")
            time.sleep(1)

        motion("a new tab", tab)
        shot("home")
        rest("home screen")
        if film:
            caliburn.open(f"http://localhost:{port}/video.html?name=video&heap=20&cards=20&video")
            if wait(lambda: seen("video", "ready"), 20):
                time.sleep(3)
                first, used = latest("video"), busy()
                motion("a video of 30 pictures a second", lambda: time.sleep(8))
                last = latest("video")
                tell("video", {"pictures": last["frames"] - first["frames"], "dropped": last["dropped"] - first["dropped"], "seconds": round(last["time"] - first["time"], 1)})
                tell("video: processor in % of one core", round(100 * (busy() - used) / 8.6, 1))
                shot("video")
        memory("three tabs")
    except wayland.NotInFront:
        print("Another window came to the front, so the test ended early.", flush=True)
        results["ended early"] = True
    finally:
        errors = [line for line in log().splitlines() if not line.startswith("frame ") and re.search(r"caliburn:|panicked|GPU|GL", line)]
        results["messages"] = errors[-20:]
        caliburn.close()
        if options.json:
            options.json.write_text(json.dumps(results, indent=2))
    print("\n".join(errors[-20:]))


if __name__ == "__main__":
    main()
