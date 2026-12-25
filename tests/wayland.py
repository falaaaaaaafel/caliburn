"""A keyboard and a pointer for a real Wayland desktop, and where its windows are.

Works with Hyprland and Sway: both let a program bring a virtual keyboard and pointer
(`zwp_virtual_keyboard_v1`, `zwlr_virtual_pointer_v1`), and need no other tool for it.
"""

import json
import os
import pathlib
import socket
import struct
import subprocess
import tempfile
import time

KEYMAP = """xkb_keymap {
  xkb_keycodes { include "evdev+aliases(qwerty)" };
  xkb_types { include "complete" };
  xkb_compatibility { include "complete" };
  xkb_symbols { include "pc+us+inet(evdev)" };
};
"""
# The kernel's numbers of the keys, and the bits of the modifiers.
KEYS = {"Escape": 1, "t": 20, "a": 30, "s": 31, "Left": 105, "Right": 106, "Down": 108}
MODIFIERS = {"shift": (42, 1), "ctrl": (29, 4), "alt": (56, 8)}
WHEEL, FINGER = 0, 1


class NotInFront(Exception):
    """Another window has the keyboard: what is typed now would go there."""


class Input:
    """Keys and wheel for the window of the processes `mine()`, and for no other."""

    def __init__(self, mine):
        self.mine = mine
        path = pathlib.Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.connect(str(path))
        self.last = 1
        self.found = {}
        registry = self.new()
        self.send(1, 1, struct.pack("I", registry))
        self.settle(registry)
        seat = self.bind(registry, "wl_seat", 1)
        keyboards = self.bind(registry, "zwp_virtual_keyboard_manager_v1", 1)
        pointers = self.bind(registry, "zwlr_virtual_pointer_manager_v1", 1)
        self.keyboard, self.pointer = self.new(), None
        self.send(keyboards, 0, struct.pack("II", seat, self.keyboard))
        with tempfile.TemporaryFile() as file:
            text = KEYMAP.encode() + b"\0"
            file.write(text)
            file.flush()
            self.send(self.keyboard, 0, struct.pack("II", 1, len(text)), [file.fileno()])
        self.pointer = self.new()
        self.send(pointers, 0, struct.pack("II", seat, self.pointer))
        self.settle(registry)

    def new(self):
        self.last += 1
        return self.last

    def send(self, thing, request, body=b"", files=()):
        message = struct.pack("II", thing, (len(body) + 8) << 16 | request) + body
        socket.send_fds(self.socket, [message], list(files))

    def settle(self, registry):
        """Wait until the desktop has read everything, and note what it offers."""
        done = self.new()
        self.send(1, 0, struct.pack("I", done))
        read = b""
        while True:
            while len(read) < 8 or len(read) < struct.unpack_from("II", read)[1] >> 16:
                more = self.socket.recv(65536)
                if not more:
                    raise OSError("the desktop closed the connection")
                read += more
            thing, head = struct.unpack_from("II", read)
            body, read = read[8 : head >> 16], read[head >> 16 :]
            if thing == done:
                return
            if thing == 1 and head & 0xFFFF == 0:
                raise OSError(f"the desktop refused: {body[12:].decode(errors='replace')}")
            if thing == registry and head & 0xFFFF == 0:
                number, length = struct.unpack_from("II", body)
                self.found[body[8 : 8 + length - 1].decode()] = number

    def bind(self, registry, name, version):
        if name not in self.found:
            raise OSError(f"this desktop has no {name}")
        text = name.encode() + b"\0"
        text += b"\0" * (-len(text) % 4)
        thing = self.new()
        self.send(registry, 0, struct.pack("II", self.found[name], len(name) + 1) + text + struct.pack("II", version, thing))
        return thing

    def check(self):
        front = focused()
        if not front or front["pid"] not in self.mine():
            raise NotInFront
        return front

    def press(self, key, *modifiers):
        self.check()
        now = lambda: int(time.monotonic() * 1000) & 0xFFFFFFFF
        held = 0
        for name in modifiers:
            code, bit = MODIFIERS[name]
            held |= bit
            self.send(self.keyboard, 1, struct.pack("III", now(), code, 1))
        self.send(self.keyboard, 2, struct.pack("IIII", held, 0, 0, 0))
        for state in (1, 0):
            self.send(self.keyboard, 1, struct.pack("III", now(), KEYS[key], state))
        for name in modifiers:
            self.send(self.keyboard, 1, struct.pack("III", now(), MODIFIERS[name][0], 0))
        self.send(self.keyboard, 2, struct.pack("IIII", 0, 0, 0, 0))

    def point(self, x, y):
        """Move the pointer to a place in the window, given in parts of its size."""
        (left, top), (width, height), whole = (self.check()[name] for name in ("at", "size", "whole"))
        place = struct.pack("IIIII", 0, int(left + width * x), int(top + height * y), *whole)
        self.send(self.pointer, 1, place)
        self.send(self.pointer, 4)

    def scroll(self, seconds, speed):
        """Two fingers on a touchpad, `speed` in pixels for each of 60 steps a second."""
        self.check()
        begin = time.monotonic()
        for step in range(int(seconds * 60)):
            if step % 30 == 0:
                self.check()
            self.send(self.pointer, 3, struct.pack("IIi", int(time.monotonic() * 1000) & 0xFFFFFFFF, WHEEL, int(speed * 256)))
            # Last, for Hyprland forgets it with the movement and then takes it for the wheel of a mouse.
            self.send(self.pointer, 5, struct.pack("I", FINGER))
            self.send(self.pointer, 4)
            time.sleep(max(0, begin + (step + 1) / 60 - time.monotonic()))
        self.send(self.pointer, 6, struct.pack("II", int(time.monotonic() * 1000) & 0xFFFFFFFF, WHEEL))
        self.send(self.pointer, 4)


def ask(*command):
    return json.loads(subprocess.run(command, check=True, capture_output=True, text=True, timeout=5).stdout or "null")


def windows():
    """Every window: the process it belongs to, its place and size, the size of all screens together."""
    if "HYPRLAND_INSTANCE_SIGNATURE" in os.environ:
        screens = [(m["x"] + int(m["width"] / m["scale"]), m["y"] + int(m["height"] / m["scale"])) for m in ask("hyprctl", "monitors", "-j")]
        whole = tuple(max(edge) for edge in zip(*screens))
        front = (ask("hyprctl", "activewindow", "-j") or {}).get("address")
        return [{"pid": w["pid"], "at": w["at"], "size": w["size"], "whole": whole, "focused": w["address"] == front} for w in ask("hyprctl", "clients", "-j")]
    tree = ask("swaymsg", "-r", "-t", "get_tree")
    whole = (tree["rect"]["width"], tree["rect"]["height"])
    found, look = [], [tree]
    while look:
        node = look.pop()
        look += node["nodes"] + node["floating_nodes"]
        if node.get("pid"):
            rect = node["rect"]
            found.append({"pid": node["pid"], "at": (rect["x"], rect["y"]), "size": (rect["width"], rect["height"]), "whole": whole, "focused": node["focused"]})
    return found


def fill(mine):
    """Give our window the room of the whole screen, as most people have it; it ends with the window."""
    if "HYPRLAND_INSTANCE_SIGNATURE" in os.environ and (front := focused()) and front["pid"] in mine():
        # The second is how newer ones want it.
        for command in (["fullscreen", "1"], ['hl.dsp.window.fullscreen({ mode = "maximized" })']):
            said = subprocess.run(["hyprctl", "dispatch", *command], capture_output=True, text=True).stdout.strip()
            if said == "ok":
                return
        print(f"the window keeps its size: {said}", flush=True)


def focused():
    return next((window for window in windows() if window["focused"]), None)
