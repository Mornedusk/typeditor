#!/usr/bin/env python3
"""Capture Typeditor Release on an idle, unlocked desktop (Python 3.10+).

Use a trusted, self-contained fixture. No save or export is invoked. Keep
output outside the project. Give heavy builds enough --settle-ms, then check
the visible page numbers and surfaces before accepting the manifest.

Windows uses Win32. macOS needs Accessibility and Screen Recording permission.
Linux needs X11 (or Xvfb with xfwm4), xdotool, xprop and ImageMagick import or scrot with -w.
Window size is in logical pixels. Set GPUI_X11_SCALE_FACTOR for scaled X11 runs.
Run the portable unit tests with python -m doctest scripts/capture_release_shots.py.
"""
from __future__ import annotations

import argparse
import contextlib
import ctypes as ct
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import stat
import struct
import subprocess as sp
import sys
import tempfile
import time
import zlib
from datetime import datetime, timezone

ROOT = Path(__file__).resolve().parents[1]
THEMES = ("dark", "light")
# Apply non-modal states first and open Settings last, regardless of CLI order.
DEFAULT_STATES = ("main", "thumbs_bottom", "settings")
STATES = ("main", "page", "thumbs_bottom", "settings")
PNG = b"\x89PNG\r\n\x1a\n"
TIMEOUT = 30  # seconds, per desktop operation
# PaneGrid's rail, split minimum and three gaps.
PREVIEW_MIN_WIDTH = 42 + 400 + 320 + 3 * 6
NO_FRAME_INSETS = (0, 0, 0, 0)


def executable(name, system):
    return name + (".exe" if system == "Windows" else "")


def parse_args(argv=None):
    """
    >>> parse_args(["--dry-run", "--out-dir", "out"]).states
    ('main', 'thumbs_bottom', 'settings')
    >>> args = parse_args("--out-dir out --project a.typ --states settings page --target-page 13".split())
    >>> args.target_page, args.states, args.width, args.height, args.settle_ms
    (13, ('page', 'settings'), 1440, 900, 1800)
    >>> args.require_x11_csd
    False
    >>> parse_args("--out-dir out --dry-run --require-x11-csd".split()).require_x11_csd
    True
    """
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    default = ROOT / "target" / "release" / executable("typeditor", platform.system())
    parser.add_argument("--binary", type=Path, default=default)
    parser.add_argument("--project", type=Path, help=".typ entry or project directory")
    parser.add_argument("--root", type=Path, help="project root for a .typ entry passed as --main")
    parser.add_argument("--out-dir", required=True, type=Path)
    parser.add_argument("--themes", choices=THEMES, nargs="+", default=THEMES)
    parser.add_argument("--states", choices=STATES, nargs="+", default=DEFAULT_STATES)
    parser.add_argument("--target-page", type=int, help="required only for state page (one-based)")
    parser.add_argument("--width", type=int, default=1440)
    parser.add_argument("--height", type=int, default=900)
    parser.add_argument("--settle-ms", type=int, default=1800)
    parser.add_argument("--require-x11-csd", action="store_true",
                        help="wait for nonzero X11 client-side decoration insets")
    parser.add_argument("--dry-run", action="store_true", help="print a JSON plan without launching the app")
    args = parser.parse_args(argv)
    if not args.project and not args.dry_run:
        parser.error("--project is required for live capture")
    if len(set(args.themes)) != len(args.themes) or len(set(args.states)) != len(args.states):
        parser.error("duplicate themes or states")
    if ("page" in args.states) != (args.target_page is not None):
        parser.error("use --target-page together with --states page")
    if args.target_page is not None and not 1 <= args.target_page <= 0xffffffff:
        parser.error("--target-page must be a positive u32")
    # Workbench window minimum, and PaneGrid's rail + split minimum for preview input.
    minimum = PREVIEW_MIN_WIDTH if {"page", "thumbs_bottom"}.intersection(args.states) else 510
    if not (minimum <= args.width <= 32767 and 400 <= args.height <= 32767):
        parser.error(f"window must fit between {minimum}x400 and signed 16-bit desktop coordinates")
    if not 0 <= args.settle_ms <= 0x7fffffff:
        parser.error("--settle-ms must be a nonnegative 32-bit integer")
    args.states = tuple(s for s in STATES if s in args.states)
    return args


def profile(root, system, inherited):
    """Return child-only environment and the exact AppSettings store path.

    >>> home = Path("profile")
    >>> parent = {"APPDATA": "real", "WAYLAND_DISPLAY": "wayland-0"}
    >>> win, cfg = profile(home, "Windows", parent)
    >>> cfg == Path(win["APPDATA"]) / "typeditor/settings.json" and win["LOCALAPPDATA"] != win["APPDATA"]
    True
    >>> mac, cfg = profile(home, "Darwin", parent)
    >>> cfg == Path(mac["HOME"]) / "Library/Application Support/typeditor/settings.json"
    True
    >>> keep = {"DISPLAY": ":99", "XAUTHORITY": "auth", "XDG_RUNTIME_DIR": "runtime",
    ...         "VK_ICD_FILENAMES": "lvp.json", "VK_DRIVER_FILES": "driver.json",
    ...         "MESA_LOADER_DRIVER_OVERRIDE": "llvmpipe", "LIBGL_ALWAYS_SOFTWARE": "1"}
    >>> stores = ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME")
    >>> parent.update(keep, WAYLAND_SOCKET="3", **dict.fromkeys(stores, "host"))
    >>> x, cfg = profile(home, "Linux", parent)
    >>> cfg == home / ".config/typeditor/settings.json" and keep.items() <= x.items()
    True
    >>> all(Path(x[k]).is_relative_to(home) and parent[k] == "host" for k in stores)
    True
    >>> parent.keys() - x.keys() == {"WAYLAND_DISPLAY", "WAYLAND_SOCKET"}
    True
    >>> profile(home, "Linux", {"HOME": "host"})[0]["XAUTHORITY"] == str(Path("host/.Xauthority"))
    True
    >>> [executable("tinymist", system) for system in ("Linux", "Darwin", "Windows")]
    ['tinymist', 'tinymist', 'tinymist.exe']
    """
    env = inherited.copy()
    env["HOME"] = str(root)
    if system == "Windows":
        base = root / "AppData/Roaming"
        env.update(APPDATA=str(base), LOCALAPPDATA=str(root / "AppData/Local"), USERPROFILE=str(root))
    elif system == "Darwin":
        base = root / "Library/Application Support"
        env["CFFIXED_USER_HOME"] = str(root)
    elif system == "Linux":
        base = root / ".config"
        env.update(XDG_CONFIG_HOME=str(base), XDG_DATA_HOME=str(root / ".local/share"),
                   XDG_CACHE_HOME=str(root / ".cache"), XDG_STATE_HOME=str(root / ".local/state"))
        if inherited.get("HOME"):
            env.setdefault("XAUTHORITY", str(Path(inherited["HOME"]) / ".Xauthority"))
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("WAYLAND_SOCKET", None)
        env["GPUI_X11_SCALE_FACTOR"] = inherited.get("GPUI_X11_SCALE_FACTOR") or "1"
    else:
        raise ValueError(f"unsupported OS: {system}")
    return env, base / "typeditor/settings.json"


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def run(*command):
    return sp.check_output(command, text=True, timeout=TIMEOUT).strip()


def wait_for(probe, description, timeout=TIMEOUT):
    deadline = time.monotonic() + timeout
    while not (value := probe()):
        if time.monotonic() >= deadline:
            raise TimeoutError(description)
        time.sleep(0.05)
    return value


def png_chunk(kind, payload):
    return (struct.pack(">I", len(payload)) + kind + payload
            + struct.pack(">I", zlib.crc32(payload, zlib.crc32(kind))))


def encode_png(width, height, bgra):
    r"""Top-down Win32 DIB. Ignore the undefined alpha byte and emit RGB.

    >>> data = encode_png(1, 2, bytes.fromhex("0000ff00 ff0000ff"))
    >>> data[:8] == PNG and struct.unpack(">II", data[16:24]) == (1, 2)
    True
    >>> zlib.decompress(data[41:-16]).hex()
    '00ff0000000000ff'
    >>> zlib.crc32(data[37:-16]) == int.from_bytes(data[-16:-12], "big")
    True
    >>> encode_png(1, 1, b"")
    Traceback (most recent call last):
    ...
    ValueError: invalid DIB dimensions
    """
    if width <= 0 or height <= 0 or len(bgra) != 4 * width * height:
        raise ValueError("invalid DIB dimensions")

    stride = 1 + 3 * width
    rows = bytearray(height * stride)
    for y in range(height):
        row = bgra[y * width * 4:(y + 1) * width * 4]
        for channel in range(3):
            rows[y * stride + 1 + channel:(y + 1) * stride:3] = row[2 - channel::4]
    header = struct.pack(">2I5B", width, height, 8, 2, 0, 0, 0)
    return (PNG + png_chunk(b"IHDR", header) + png_chunk(b"IDAT", zlib.compress(rows))
            + png_chunk(b"IEND", b""))


def verify_x11_png(data, expected, frame_edges=(0, 0)):
    r"""Check ImageMagick PNG24 or scrot RGB(A)8 output before publishing it.

    >>> data = encode_png(2, 1, bytes.fromhex("0000ff00 ff0000ff"))
    >>> verify_x11_png(data, (2, 1))
    >>> verify_x11_png(encode_png(2, 1, bytes(8)), (2, 1))
    Traceback (most recent call last):
    ...
    ValueError: blank X11 capture
    >>> border = bytes.fromhex("ffffffff") * 8
    >>> verify_x11_png(encode_png(32, 1, border + bytes(64) + border), (32, 1))
    Traceback (most recent call last):
    ...
    ValueError: blank X11 capture
    >>> shadow = bytes.fromhex("444444ff") * 12
    >>> verify_x11_png(encode_png(48, 1, shadow + bytes(96) + shadow), (48, 1), (12, 12))
    Traceback (most recent call last):
    ...
    ValueError: blank X11 capture
    >>> verify_x11_png(data, (3, 1))
    Traceback (most recent call last):
    ...
    ValueError: unexpected X11 capture size 2x1
    >>> verify_x11_png(data[:41] + bytes([data[41] ^ 1]) + data[42:], (2, 1))
    Traceback (most recent call last):
    ...
    ValueError: corrupt PNG chunk
    >>> verify_x11_png(data[:-1], (2, 1))
    Traceback (most recent call last):
    ...
    ValueError: truncated PNG

    Five rows of opaque red RGBA under Sub, Up, Average, Paeth and None.
    Only the second pixel of the Paeth row changes in the colorful case.

    >>> def rgba(stream):
    ...     header = struct.pack(">2I5B", 2, 5, 8, 6, 0, 0, 0)
    ...     return (PNG + png_chunk(b"IHDR", header) + png_chunk(b"IDAT", stream)
    ...             + png_chunk(b"IEND", b""))
    >>> prefix = bytes.fromhex("01 ff0000ff 00000000  02 00000000 00000000 "
    ...                        "03 80000080 00000000  04 00000000")
    >>> last = bytes.fromhex("00 ff0000ff ff0000ff")
    >>> verify_x11_png(rgba(zlib.compress(prefix + bytes(4) + last)), (2, 5))
    Traceback (most recent call last):
    ...
    ValueError: blank X11 capture
    >>> stream = zlib.compress(prefix + bytes.fromhex("0100ff00") + last)
    >>> verify_x11_png(rgba(stream), (2, 5))
    >>> verify_x11_png(rgba(stream[:-1]), (2, 5))
    Traceback (most recent call last):
    ...
    ValueError: invalid PNG scanlines
    """
    if not data.startswith(PNG):
        raise ValueError("invalid PNG signature")
    offset = len(PNG)
    compressed = bytearray()
    previous = None
    while True:
        if offset + 12 > len(data):
            raise ValueError("truncated PNG")
        length, kind = struct.unpack_from(">I4s", data, offset)
        end = offset + 8 + length
        if (end + 4 > len(data)
                or zlib.crc32(data[offset + 4:end]) != struct.unpack_from(">I", data, end)[0]):
            raise ValueError("corrupt PNG chunk")
        if previous is None:
            if kind != b"IHDR" or length != 13:
                raise ValueError("invalid PNG header")
            width, height, depth, color, method, filtering, interlace = struct.unpack_from(
                ">2I5B", data, offset + 8)
            if not width or not height or (width, height) != expected:
                raise ValueError(f"unexpected X11 capture size {width}x{height}")
            if depth != 8 or color not in (2, 6) or method or filtering or interlace:
                raise ValueError("expected non-interlaced RGB8 or RGBA8 PNG")
            channels = 3 if color == 2 else 4
        elif kind == b"IDAT":
            if compressed and previous != b"IDAT":
                raise ValueError("nonconsecutive PNG data")
            compressed.extend(data[offset + 8:end])
        elif kind == b"IEND":
            if length or end + 4 != len(data):
                raise ValueError("invalid PNG end")
            break
        elif not kind.isalpha() or kind[:1].isupper() or kind == b"tRNS":
            raise ValueError(f"unsupported PNG chunk {kind!r}")
        previous = kind
        offset = end + 4

    stride = 1 + width * channels
    decoder = zlib.decompressobj()
    try:
        rows = decoder.decompress(compressed, height * stride + 1)
    except zlib.error as error:
        raise ValueError("corrupt PNG stream") from error
    if (not decoder.eof or decoder.unused_data
            or len(rows) != height * stride or max(rows[::stride]) > 4):
        raise ValueError("invalid PNG scanlines")

    # Undo PNG filters only until we find visible contrast. Skip the client
    # frame, the eight-pixel edge margin and the title and status bar regions.
    frame_left, frame_right = frame_edges
    inner_width = width - frame_left - frame_right
    if inner_width <= 0:
        raise ValueError("X11 frame insets leave no visible capture width")
    edge = min(8, inner_width // 4)
    start_column = (frame_left + edge) * channels
    end_column = (width - frame_right - edge) * channels
    above = bytes(stride - 1)
    first = None
    for y in range(height - height // 4):
        start = y * stride
        mode = rows[start]
        row = bytearray(rows[start + 1:start + stride])
        if mode:
            for i, value in enumerate(row):
                left = row[i - channels] if i >= channels else 0
                up = above[i]
                if mode == 1:
                    predictor = left
                elif mode == 2:
                    predictor = up
                elif mode == 3:
                    predictor = (left + up) // 2
                else:  # Paeth chooses the neighbor nearest left + up - diagonal.
                    diagonal = above[i - channels] if i >= channels else 0
                    estimate = left + up - diagonal
                    a, b, c = abs(estimate - left), abs(estimate - up), abs(estimate - diagonal)
                    predictor = left if a <= b and a <= c else up if b <= c else diagonal
                row[i] = (value + predictor) & 255
        above = row
        if y >= height // 4:
            for i in range(start_column, end_column, channels):
                if channels == 4 and not row[i + 3]:
                    continue
                if first is None:
                    first = row[i:i + 3]
                elif row[i:i + 3] != first:
                    return
    raise ValueError("blank X11 capture")


def session_groups(sid):
    # core/lsp/process.rs gives Tinymist a separate group in our private session.
    groups = set()
    for line in run("ps", "-axo", "pid=,stat=").splitlines():
        pid, state = line.split()
        if not state.startswith("Z"):
            with contextlib.suppress(ProcessLookupError, PermissionError):
                if os.getsid(int(pid)) == sid:
                    groups.add(os.getpgid(int(pid)))
    return groups


@contextlib.contextmanager
def unix_process(command, env):
    proc = sp.Popen(command, env=env, start_new_session=True, stdout=sp.DEVNULL)
    try:
        yield proc.pid
    finally:
        try:
            for sig in (signal.SIGTERM, signal.SIGKILL):
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(proc.pid, sig)
                # A group can outlive its leader. Identify it by surviving members.
                for group in session_groups(proc.pid) - {proc.pid}:
                    with contextlib.suppress(ProcessLookupError):
                        os.killpg(group, sig)
                try:
                    wait_for(lambda: not session_groups(proc.pid), "live Typeditor descendants", 3)
                    break
                except TimeoutError:
                    if sig == signal.SIGKILL:
                        raise
        finally:
            proc.wait(timeout=TIMEOUT)


def x11_frame_insets(output, scale):
    """Return logical left, right, top and bottom insets from xprop output.

    >>> x11_frame_insets("", 1)
    (0, 0, 0, 0)
    >>> for missing in ("not found", "no such atom on any window"):
    ...     for suffix in ("", "."):
    ...         assert x11_frame_insets(f"_GTK_FRAME_EXTENTS:  {missing}{suffix}", 1) == (0, 0, 0, 0)
    >>> prop = "_GTK_FRAME_EXTENTS(CARDINAL) = "
    >>> x11_frame_insets(prop + "0, 0, 0, 0", 2)
    (0, 0, 0, 0)
    >>> x11_frame_insets(prop + "20, 20, 20, 20", 1)
    (21.0, 21.0, 21.0, 21.0)
    >>> x11_frame_insets(prop + "20, 20, 20, 20", 2)
    (11.0, 11.0, 11.0, 11.0)
    >>> x11_frame_insets(prop + "40, 40, 40, 40", 2)
    (21.0, 21.0, 21.0, 21.0)
    >>> x11_frame_insets(prop + "20, 0, 12, 8", 2)
    (11.0, 0, 7.0, 5.0)
    >>> for malformed in (prop + "20, 20, 20", prop + "-1, 0, 0, 0",
    ...                   prop + "4294967296, 0, 0, 0", prop + "0, 0, 0, 0, 0",
    ...                   prop + "20px, 0, 0, 0", "_GTK_FRAME_EXTENTS(INTEGER) = 0, 0, 0, 0"):
    ...     try:
    ...         x11_frame_insets(malformed, 1)
    ...     except ValueError as error:
    ...         assert "invalid _GTK_FRAME_EXTENTS" in str(error)
    ...     else:
    ...         raise AssertionError(malformed)
    """
    output = output.strip()
    if not output or re.fullmatch(r"_GTK_FRAME_EXTENTS:\s*(?:not found|no such atom on any window)\.?", output):
        return NO_FRAME_INSETS
    name, _, values = output.partition("=")
    values = [value.strip() for value in values.split(",")]
    if (name.strip() != "_GTK_FRAME_EXTENTS(CARDINAL)" or len(values) != 4
            or any(not re.fullmatch(r"[0-9]+", value) for value in values)):
        raise ValueError(f"invalid _GTK_FRAME_EXTENTS: {output!r}")
    pixels = tuple(map(int, values))
    if max(pixels) > 0xffffffff:
        raise ValueError(f"invalid _GTK_FRAME_EXTENTS: {output!r}")
    # WindowBorder adds one logical pixel of border to each untiled shadow edge.
    return tuple(value / scale + 1 if value else 0 for value in pixels)


def valid_x11_click(window, target, size, loc, root_point, screen, client_point, path):
    """Require xdotool and the native hit test to agree on the target.

    The path runs from the root to the deepest window under the pointer.
    A descendant is identified by that path, even if a sibling has the same PID.

    >>> loc = {"X": 31, "Y": 42, "SCREEN": 0, "WINDOW": 3}
    >>> def valid(observed, target=(10, 20), size=(100, 100), path=(1, 2, 3, 4)):
    ...     return valid_x11_click(3, target, size, observed, (31, 42), 0, (10, 20), path)
    >>> valid(loc)
    True
    >>> valid(dict(loc, WINDOW=4))  # child of the verified client, including same-PID children
    True
    >>> valid(dict(loc, WINDOW=2))  # immediate window manager frame
    True
    >>> valid(dict(loc, WINDOW=2), path=(1, 2, 6, 3, 4))
    False
    >>> valid(dict(loc, WINDOW=5))  # unrelated window, even a same-PID sibling
    False
    >>> valid(loc, path=(1, 2, 5))  # an overlapping sibling obscures the client
    False
    >>> valid(dict(loc, WINDOW=1))  # root is never an acceptable frame
    False
    >>> valid(loc, size=(10, 100))  # the right edge is outside the client
    False
    >>> valid(loc, target=(11, 20))
    False
    >>> valid(dict(loc, X=32)) or valid(dict(loc, SCREEN=1))
    False
    >>> valid(dict(loc, WINDOW=0))
    True
    >>> valid(dict(loc, WINDOW=0), path=(1, 2, 5))
    False
    """
    x, y = target
    width, height = size
    if not (0 <= x < width and 0 <= y < height and client_point == target
            and root_point == (loc.get("X"), loc.get("Y")) and screen == loc.get("SCREEN")
            and window in path[1:]):
        return False
    client = path.index(window)
    observed = loc.get("WINDOW")
    return observed == 0 or observed in path[max(1, client - 1):]


class X11:
    process = staticmethod(unix_process)

    def __init__(self, env):
        if not env.get("DISPLAY") or not shutil.which("xdotool") or not shutil.which("xprop"):
            raise RuntimeError("Linux capture needs DISPLAY (X11/Xvfb), xdotool and xprop")
        self.tool = shutil.which("import") or shutil.which("scrot")
        if not self.tool:
            raise RuntimeError("install ImageMagick import or scrot with window support")
        self.scale = float(env["GPUI_X11_SCALE_FACTOR"])
        if not math.isfinite(self.scale) or self.scale <= 0:
            raise ValueError("GPUI_X11_SCALE_FACTOR must be numeric and positive")

    @staticmethod
    def _geometry(window):
        lines = run("xdotool", "getwindowgeometry", "--shell", window).splitlines()
        geometry = dict(line.split("=", 1) for line in lines)
        return (int(geometry["WIDTH"]), int(geometry["HEIGHT"])), int(geometry["SCREEN"])

    @staticmethod
    @contextlib.contextmanager
    def _display():
        class XErrorEvent(ct.Structure):
            _fields_ = [("type", ct.c_int), ("display", ct.c_void_p),
                        ("resourceid", ct.c_ulong), ("serial", ct.c_ulong),
                        ("error_code", ct.c_ubyte), ("request_code", ct.c_ubyte),
                        ("minor_code", ct.c_ubyte)]

        xlib = ct.CDLL("libX11.so.6")
        open_display = bind(xlib, "XOpenDisplay", ct.c_void_p, ct.c_char_p)
        close_display = bind(xlib, "XCloseDisplay", ct.c_int, ct.c_void_p)
        set_error_handler = bind(xlib, "XSetErrorHandler", ct.c_void_p, ct.c_void_p)

        # Convert protocol errors, such as a disappearing window, to Python errors.
        x_error = None

        @ct.CFUNCTYPE(ct.c_int, ct.c_void_p, ct.POINTER(XErrorEvent))
        def error_handler(_, event):
            nonlocal x_error
            if x_error is None:
                data = event.contents
                x_error = (data.error_code, data.request_code, data.minor_code, data.resourceid)
            return 0

        display = open_display(None)
        if not display:
            raise RuntimeError("could not open the X11 display")
        previous = set_error_handler(ct.cast(error_handler, ct.c_void_p))
        try:
            yield xlib, display
        finally:
            try:
                close_display(display)
            finally:
                set_error_handler(previous)
            if x_error is not None:
                code, request, minor, resource = x_error
                raise RuntimeError(f"X11 error {code} on request {request}.{minor} for resource {resource}")

    def _pointer(self, path):
        with self._display() as (xlib, display):
            query_pointer = bind(
                xlib, "XQueryPointer", ct.c_int, ct.c_void_p, ct.c_ulong,
                ct.POINTER(ct.c_ulong), ct.POINTER(ct.c_ulong),
                ct.POINTER(ct.c_int), ct.POINTER(ct.c_int),
                ct.POINTER(ct.c_int), ct.POINTER(ct.c_int), ct.POINTER(ct.c_uint))
            client = int(self.window)
            root_point = client_point = None
            seen = set()
            window = self.root
            deadline = time.monotonic() + TIMEOUT
            while window:
                if window in seen or time.monotonic() >= deadline:
                    raise RuntimeError(f"incomplete X11 pointer path at window {window}")
                path.append(window)
                seen.add(window)
                root, child = ct.c_ulong(), ct.c_ulong()
                root_x, root_y, local_x, local_y = (ct.c_int() for _ in range(4))
                mask = ct.c_uint()
                if not query_pointer(display, window, ct.byref(root), ct.byref(child),
                                     ct.byref(root_x), ct.byref(root_y),
                                     ct.byref(local_x), ct.byref(local_y), ct.byref(mask)):
                    raise RuntimeError(f"XQueryPointer failed on window {window}")
                hit_point = root_x.value, root_y.value
                if root.value != self.root or (root_point is not None and hit_point != root_point):
                    raise RuntimeError(f"X11 pointer changed during hit test at window {window}")
                root_point = hit_point
                if window == client:
                    client_point = local_x.value, local_y.value
                window = child.value
            return root_point, client_point

    def attach(self, pid, width, height):
        self.pid = str(pid)
        self.expected = w, h = round(width * self.scale), round(height * self.scale)

        def find():
            result = sp.run(["xdotool", "search", "--onlyvisible", "--pid", self.pid],
                            capture_output=True, text=True, timeout=TIMEOUT)
            if result.returncode == 1 and not result.stderr:  # no mapped window yet
                return None
            result.check_returncode()
            # shell/mod.rs sets a 510x400 workbench minimum. Ignore smaller helpers.
            sizes = {}
            for window in result.stdout.splitlines():
                try:
                    (client_w, client_h), _ = self._geometry(window)
                except sp.CalledProcessError:
                    return None  # a transient window disappeared, repeat the search
                if client_w >= round(510 * self.scale) and client_h >= round(400 * self.scale):
                    sizes[window] = client_w * client_h
            return max(sizes, key=sizes.get, default=None)

        self.window = wait_for(find, f"no mapped X11 workbench for PID {pid}")
        _, self.screen = self._geometry(self.window)
        with self._display() as (xlib, display):
            screen_count = bind(xlib, "XScreenCount", ct.c_int, ct.c_void_p)
            root_window = bind(xlib, "XRootWindow", ct.c_ulong, ct.c_void_p, ct.c_int)
            translate = bind(
                xlib, "XTranslateCoordinates", ct.c_int, ct.c_void_p, ct.c_ulong, ct.c_ulong,
                ct.c_int, ct.c_int, ct.POINTER(ct.c_int), ct.POINTER(ct.c_int), ct.POINTER(ct.c_ulong))
            if not 0 <= self.screen < screen_count(display):
                raise RuntimeError(f"invalid X11 screen {self.screen} for client {self.window}")
            self.root = root_window(display, self.screen)
            (screen_w, screen_h), _ = self._geometry(str(self.root))
            # A reparenting WM can place the shadow outside the root if moved to (0, 0).
            run("xdotool", "windowsize", self.window, str(w), str(h), "windowmove", self.window,
                str(max(0, (screen_w - w) // 2)), str(max(0, (screen_h - h) // 2)),
                "windowraise", self.window)
            # Ask the EWMH window manager first. Bare Xvfb needs XSetInputFocus.
            if sp.run(["xdotool", "windowactivate", self.window], timeout=TIMEOUT).returncode:
                run("xdotool", "windowfocus", self.window)
            wait_for(self._ready, f"X11 workbench did not receive focus at {w}x{h}")
            x, y, child = ct.c_int(), ct.c_int(), ct.c_ulong()
            # Translate the client origin directly, even if the pointer is on another screen.
            if not translate(display, int(self.window), self.root, 0, 0,
                             ct.byref(x), ct.byref(y), ct.byref(child)):
                raise RuntimeError(f"could not translate X11 client {self.window} to root {self.root}")
            left, top = x.value, y.value
        if not (0 <= left <= screen_w - w and 0 <= top <= screen_h - h):
            raise RuntimeError(f"X11 client {self.window} at ({left}, {top}) size {self.expected} "
                               f"does not fit root {self.root} size {(screen_w, screen_h)}")

    def _ready(self):
        # GPUI handles XTEST input on its client window, even under a reparenting WM.
        if (run("xdotool", "getwindowfocus", "-f") != self.window
                or run("xdotool", "getwindowpid", self.window) != self.pid):
            return None
        size, screen = self._geometry(self.window)
        return (size, screen) if size == self.expected else None

    def check(self):
        if not self._ready():
            raise RuntimeError("Typeditor lost X11 focus, changed owner or resized")

    def frame_insets(self, required):
        def probe():
            self.check()
            insets = x11_frame_insets(run("xprop", "-id", self.window, "_GTK_FRAME_EXTENTS"), self.scale)
            return insets if not required or any(insets) else None

        if required:
            w, h = self.expected
            self.insets = wait_for(probe, f"--require-x11-csd: X11 client {self.window} at {w}x{h} "
                                          "did not publish nonzero _GTK_FRAME_EXTENTS")
        else:
            self.insets = probe()
        return self.insets

    def click(self, x, y):
        px, py = round(x * self.scale), round(y * self.scale)
        target = px, py
        width, height = self.expected
        loc = None
        path = []
        geometry = {"size": self.expected, "root": self.root, "screen": self.screen}
        try:
            self.check()
            if not (0 <= px < width and 0 <= py < height):
                raise RuntimeError("target is outside the client")
            run("xdotool", "mousemove", "--sync", "--window", self.window, str(px), str(py))
            lines = run("xdotool", "getmouselocation", "--shell").splitlines()
            loc = dict(line.split("=", 1) for line in lines)
            loc = {key: int(loc[key]) for key in ("X", "Y", "SCREEN", "WINDOW")}
            self.check()
            root_point, client_point = self._pointer(path)
            geometry.update(root_point=root_point, client_point=client_point)
            if client_point is not None:
                geometry["origin"] = tuple(root - local for root, local in zip(root_point, client_point))
            # xdotool's WM_STATE lookup can return zero on a decoration subtree.
            if not valid_x11_click(int(self.window), target, self.expected, loc,
                                   root_point, self.screen, client_point, path):
                raise RuntimeError("pointer did not reach the unobscured client target")
        except (RuntimeError, OSError, ValueError, KeyError, sp.SubprocessError) as error:
            reason = " ".join(str(error).splitlines())
            raise RuntimeError(f"X11 click rejected at expected px={px} py={py} "
                               f"client={self.window} pid={self.pid} "
                               f"geometry={geometry!r} "
                               f"loc={loc!r} path={path!r}: {reason}") from error
        run("xdotool", "click", "1")

    def key(self, key):
        self.check()
        run("xdotool", "key", "--clearmodifiers", "ctrl+comma" if key == "settings" else key)

    def capture(self, path):
        self.check()
        if Path(self.tool).name == "import":
            run(self.tool, "-window", self.window, "-depth", "8", "-interlace", "none",
                "png24:" + str(path))
        else:
            run(self.tool, "-w", self.window, str(path))
        frame_edges = tuple(round(value * self.scale) for value in self.insets[:2])
        verify_x11_png(path.read_bytes(), self.expected, frame_edges)


class Mac:
    process = staticmethod(unix_process)

    def __init__(self, env):
        self.scale = None  # screencapture returns physical pixels, System Events uses points

    def events(self, action):
        return run("osascript", "-e", f'''
            tell application "System Events"
                set p to first application process whose unix id is {self.pid}
                tell p
                    if not frontmost then error "Typeditor lost focus"
                    {action}
                end tell
            end tell''')

    def attach(self, pid, width, height):
        self.pid = pid

        def find():
            # An Accessibility window index is not a CGWindowID.
            return run("osascript", "-l", "JavaScript", "-e", f'''
                ObjC.import("CoreGraphics")
                const windows = ObjC.deepUnwrap($.CGWindowListCopyWindowInfo(1, 0))
                const app = windows.filter(w => w.kCGWindowOwnerPID === {pid} && w.kCGWindowLayer === 0)
                app.length ? String(app[0].kCGWindowNumber) : ""
            ''')

        self.window = wait_for(find, f"no visible macOS window for PID {pid}")
        run("osascript", "-e", f'''tell application "System Events"
            tell (first application process whose unix id is {pid})
                set frontmost to true
                set position of window 1 to {{0, 0}}
                set size of window 1 to {{{width}, {height}}}
            end tell
        end tell''')
        size = self.events("return size of window 1")
        if tuple(map(int, size.split(","))) != (width, height):
            raise RuntimeError(f"unexpected macOS window size: {size}")

    def click(self, x, y):
        self.events(f'''set {{x, y}} to position of window 1
                        click at {{x + {round(x)}, y + {round(y)}}}''')

    def key(self, key):
        self.events({"settings": 'keystroke "," using command down',
                     "End": "key code 119", "Return": "key code 36"}.get(key, f'keystroke "{key}"'))

    def capture(self, path):
        self.events("return name of window 1")
        run("screencapture", "-x", "-o", "-t", "png", "-l", self.window, str(path))


def bind(lib, name, result, *arguments):
    fn = getattr(lib, name)
    fn.restype, fn.argtypes = result, arguments
    return fn


def checked(result):
    if not result:
        raise ct.WinError(ct.get_last_error())
    return result


@contextlib.contextmanager
def windows_process(command, env):
    """Assign the suspended process before it can start any children."""
    import _winapi
    from ctypes.wintypes import BOOL, DWORD, HANDLE

    class Limits(ct.Structure):
        # JOBOBJECT_EXTENDED_LIMIT_INFORMATION including its basic limit prefix.
        _fields_ = [("times", ct.c_int64 * 2), ("flags", DWORD),
                    ("working_set", ct.c_size_t * 2), ("active", DWORD),
                    ("affinity", ct.c_size_t), ("priority", DWORD), ("scheduling", DWORD),
                    ("io", ct.c_uint64 * 6), ("memory", ct.c_size_t * 4)]

    class Accounting(ct.Structure):
        _fields_ = [("times", ct.c_int64 * 4), ("faults", DWORD), ("total", DWORD),
                    ("active", DWORD), ("terminated", DWORD)]

    kernel = ct.WinDLL("kernel32", use_last_error=True)
    create = bind(kernel, "CreateJobObjectW", HANDLE, ct.c_void_p, ct.c_wchar_p)
    assign = bind(kernel, "AssignProcessToJobObject", BOOL, HANDLE, HANDLE)
    resume = bind(kernel, "ResumeThread", DWORD, HANDLE)
    configure = bind(kernel, "SetInformationJobObject", BOOL, HANDLE, DWORD, ct.c_void_p, DWORD)
    query = bind(kernel, "QueryInformationJobObject", BOOL, HANDLE, DWORD, ct.c_void_p, DWORD, ct.c_void_p)
    terminate = bind(kernel, "TerminateJobObject", BOOL, HANDLE, DWORD)
    job = checked(create(None, None))

    def empty():
        info = Accounting()
        checked(query(job, 1, ct.byref(info), ct.sizeof(info), None))
        return info.active == 0

    try:
        limits = Limits(flags=0x2000)  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        checked(configure(job, 9, ct.byref(limits), ct.sizeof(limits)))
        proc, thread, pid, _ = _winapi.CreateProcess(
            str(command[0]), sp.list2cmdline(command), None, None, False,
            0x4 | sp.CREATE_NO_WINDOW, env, None, sp.STARTUPINFO())  # CREATE_SUSPENDED
        try:
            if not assign(job, proc):
                error = ct.WinError(ct.get_last_error())
                _winapi.TerminateProcess(proc, 1)
                raise error
            if resume(thread) == 0xffffffff:
                raise ct.WinError(ct.get_last_error())
            yield pid
        finally:
            try:
                # Keep the original process handle open through cleanup. Never kill by name.
                if _winapi.WaitForSingleObject(proc, 0) == _winapi.WAIT_TIMEOUT:
                    kill = Path(os.environ["SystemRoot"]) / "System32/taskkill.exe"
                    sp.run([kill, "/PID", str(pid), "/T", "/F"], stdout=sp.DEVNULL,
                           timeout=TIMEOUT, creationflags=sp.CREATE_NO_WINDOW)
            finally:
                _winapi.CloseHandle(thread)
                _winapi.CloseHandle(proc)
                if not empty():
                    checked(terminate(job, 1))
                wait_for(empty, f"surviving descendants of PID {pid}")
    finally:
        _winapi.CloseHandle(job)


class Windows:
    process = staticmethod(windows_process)

    def __init__(self, env):
        from ctypes import wintypes as w
        self.w = w
        user = self.user = ct.WinDLL("user32", use_last_error=True)
        self.gdi = ct.WinDLL("gdi32", use_last_error=True)
        # HWND, HDC, HBITMAP and LPARAM are pointer-sized even on 64-bit Windows.
        self.foreground = bind(user, "GetForegroundWindow", w.HWND)
        self.focus = bind(user, "SetForegroundWindow", w.BOOL, w.HWND)
        self.visible = bind(user, "IsWindowVisible", w.BOOL, w.HWND)
        self.owner = bind(user, "GetWindowThreadProcessId", w.DWORD, w.HWND, ct.POINTER(w.DWORD))
        self.dpi = bind(user, "GetDpiForWindow", w.UINT, w.HWND)
        self.move = bind(user, "MoveWindow", w.BOOL, w.HWND, *([ct.c_int] * 4), w.BOOL)
        self.rect = bind(user, "GetWindowRect", w.BOOL, w.HWND, ct.POINTER(w.RECT))
        self.client = bind(user, "GetClientRect", w.BOOL, w.HWND, ct.POINTER(w.RECT))
        self.screen = bind(user, "ClientToScreen", w.BOOL, w.HWND, ct.POINTER(w.POINT))
        self.frame = bind(ct.WinDLL("dwmapi"), "DwmGetWindowAttribute", ct.c_long,
                          w.HWND, w.DWORD, ct.c_void_p, w.DWORD)
        self.at = bind(user, "WindowFromPoint", w.HWND, w.POINT)
        self.post = bind(user, "PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
        aware = bind(user, "SetProcessDpiAwarenessContext", w.BOOL, w.HANDLE)
        if not aware(-4):  # per-monitor v2, including hosts that already set process awareness
            checked(bind(user, "SetThreadDpiAwarenessContext", w.HANDLE, w.HANDLE)(-4))

    def attach(self, pid, width, height):
        w = self.w
        windows = []

        @ct.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
        def visit(hwnd, _):
            owner = w.DWORD()
            self.owner(hwnd, ct.byref(owner))
            if owner.value == pid and self.visible(hwnd):
                windows.append(hwnd)
            return True

        def find():
            checked(self.user.EnumWindows(visit, 0))
            return windows

        self.window = wait_for(find, f"no Win32 window for PID {pid}")[0]
        self.pid = pid
        self.scale = checked(self.dpi(self.window)) / 96
        outer, client = w.RECT(), w.RECT()
        checked(self.rect(self.window, ct.byref(outer)))
        checked(self.client(self.window, ct.byref(client)))
        # Preserve the monitor. MoveWindow includes invisible resize borders.
        width_px = round(width * self.scale) + outer.right - outer.left - client.right
        height_px = round(height * self.scale) + outer.bottom - outer.top - client.bottom
        left = (outer.left + outer.right - width_px) // 2
        top = (outer.top + outer.bottom - height_px) // 2
        checked(self.move(self.window, left, top, width_px, height_px, True))
        self.expected = round(width * self.scale), round(height * self.scale)
        self.logical_height = height

    def check(self):
        owner = self.w.DWORD()
        checked(self.owner(self.window, ct.byref(owner)))
        if self.pid != owner.value or not self.visible(self.window):
            raise RuntimeError("Typeditor window closed or changed owner")
        if self.dpi(self.window) != self.scale * 96:
            raise RuntimeError("window DPI changed during capture")
        client = self.w.RECT()
        checked(self.client(self.window, ct.byref(client)))
        if (client.right, client.bottom) != self.expected:
            raise RuntimeError(f"unexpected Win32 client size {client.right}x{client.bottom}")

    def click(self, x, y):
        self.check()
        cx = round(x * self.scale)
        cy = round(y * self.scale)
        lparam = (cy << 16) | (cx & 0xffff)
        checked(self.post(self.window, 0x0200, 0, lparam))  # WM_MOUSEMOVE
        time.sleep(0.03)
        checked(self.post(self.window, 0x0201, 1, lparam))  # WM_LBUTTONDOWN
        time.sleep(0.03)
        checked(self.post(self.window, 0x0202, 0, lparam))  # WM_LBUTTONUP

    def key(self, key):
        self.check()
        if key == "settings":
            # Click the bottom-left Activity Rail Settings gear directly in background.
            self.click(21, self.logical_height - 26 - 24)
            return
        if key == "Return":
            checked(self.post(self.window, 0x0100, 0x0d, 0))
            checked(self.post(self.window, 0x0101, 0x0d, 0))
            return
        if key == "End":
            checked(self.post(self.window, 0x0100, 0x23, 0x01000000))
            checked(self.post(self.window, 0x0101, 0x23, 0xc1000000))
            return
        # GPUI's handle_char_msg replaces the selection directly. Posting a
        # digit keydown too can generate a second WM_CHAR via TranslateMessage.
        checked(self.post(self.window, 0x0102, ord(key), 1))  # WM_CHAR

    def capture(self, path):
        self.check()
        w, user, gdi = self.w, self.user, self.gdi
        rect, frame = w.RECT(), w.RECT()
        checked(self.rect(self.window, ct.byref(rect)))
        if self.frame(self.window, 9, ct.byref(frame), ct.sizeof(frame)) != 0:
            frame = rect  # DWMWA_EXTENDED_FRAME_BOUNDS unavailable
        width, height = rect.right - rect.left, rect.bottom - rect.top
        x, y = frame.left - rect.left, frame.top - rect.top
        fw, fh = frame.right - frame.left, frame.bottom - frame.top
        if min(x, y) < 0 or min(fw, fh) <= 0 or x + fw > width or y + fh > height:
            raise RuntimeError("inconsistent DWM frame bounds")

        get = bind(user, "GetDC", w.HDC, w.HWND)
        release = bind(user, "ReleaseDC", ct.c_int, w.HWND, w.HDC)
        compatible = bind(gdi, "CreateCompatibleDC", w.HDC, w.HDC)
        delete_dc = bind(gdi, "DeleteDC", w.BOOL, w.HDC)
        dib = bind(gdi, "CreateDIBSection", w.HBITMAP, w.HDC, ct.c_void_p, w.UINT,
                   ct.POINTER(ct.c_void_p), w.HANDLE, w.DWORD)
        select = bind(gdi, "SelectObject", w.HANDLE, w.HDC, w.HANDLE)
        delete = bind(gdi, "DeleteObject", w.BOOL, w.HANDLE)
        render = bind(user, "PrintWindow", w.BOOL, w.HWND, w.HDC, w.UINT)
        copy = bind(gdi, "BitBlt", w.BOOL, w.HDC, *([ct.c_int] * 4), w.HDC,
                    ct.c_int, ct.c_int, w.DWORD)
        header = struct.pack("<IiiHH6I", 40, width, -height, 1, 32, 0, 0, 0, 0, 0, 0)
        pixels = ct.c_void_p()
        with contextlib.ExitStack() as cleanup:
            screen = checked(get(None))
            cleanup.callback(release, None, screen)
            dc = checked(compatible(screen))
            cleanup.callback(delete_dc, dc)
            bitmap = checked(dib(dc, header, 0, ct.byref(pixels), None, 0))
            cleanup.callback(delete, bitmap)
            previous = checked(select(dc, bitmap))
            cleanup.callback(select, dc, previous)

            def read():
                checked(gdi.GdiFlush())
                return b"".join(ct.string_at(pixels.value + 4 * (i * width + x), fw * 4)
                                for i in range(y, y + fh))

            def blank(data):
                # PrintWindow can report success with a black GPU surface.
                # Exclude the DWM border. Every real workspace has contrasting
                # panes and glyphs, even if the paper itself is empty.
                offset = (fh // 2) * fw * 4
                return all(len(set(data[offset + 4 * 8 + c:offset + 4 * (fw - 8):4])) < 3
                           for c in range(3))

            data = read() if render(self.window, dc, 2) else None  # PW_RENDERFULLCONTENT
            if not data or blank(data):
                self.check()
                for px in (frame.left + 12, frame.right - 12):
                    for py in (frame.top + 12, frame.bottom - 12):
                        if self.at(w.POINT(px, py)) != self.window:
                            raise RuntimeError("screen fallback requires an unobscured window")
                checked(copy(dc, x, y, fw, fh, screen, frame.left, frame.top, 0x00CC0020))
                data = read()
                if blank(data):
                    raise RuntimeError("both PrintWindow and screen capture returned blank pixels")
            path.write_bytes(encode_png(fw, fh, data))


def preview_toolbar(width, scale):
    """First control's left edge, center line and full preview width in logical pixels."""
    def snap(value):
        return math.floor(value * scale + 0.5) / scale  # PaneGrid::snap_edges

    # shell/pane_grid.rs: 42 rail, pinned sidebar if it fits and three 6px gaps.
    available = width - 42 - 3 * 6
    room = available - 400 - 320 - 6
    if room >= 184:
        available -= min(room, max(240, min(340, width * 0.165))) + 6
    editor = max(400, available / 2)
    # chrome/mod.rs, preview_slot: the snapped slot includes one gap. The inner pane
    # retains its minimum width even when fractional DPI clips its right edge.
    slot = snap(available - editor + 6)
    return width - slot + 8, 40 + snap(3) + 20, max(320, slot - snap(6))


def preview_toggle(width, scale=1):
    """Logical center of the first preview toolbar icon in the default split.

    >>> preview_toggle(1440)
    (887.0, 63.0)
    """
    x, y, _ = preview_toolbar(width, scale)
    return x + 12, y


def page_field(width, scale=1):
    """Hit the page number for any u32 page count, even as navigation folds.

    At 1440 and 1600 the pinned sidebar takes 240 and 264 px respectively.
    Both preceding icons fit. The 780 px minimum has no dock and only one icon.

    >>> page_field(1440), page_field(1600), page_field(780)
    ((939.0, 63.0), (1031.0, 63.0), (500.0, 63.0))
    >>> page_field(969), page_field(970)  # the 184 px sidebar starts to fit
    ((580.0, 63.0), (690.0, 63.0))

    At preview widths 354 and 370, navigation appears for one and two
    digits respectively. At 125% DPI the 1060 px split snaps to 353.6 px.

    >>> [page_field(w)[0] for w in (813, 814, 829, 830)]
    [500.0, 517.0, 517.0, 521.0]
    >>> page_field(1060), page_field(1060, 1.25)
    ((763.0, 63.0), (746.0, 63.2))
    """
    x, y, preview = preview_toolbar(width, scale)
    # canvas/toolbar.rs Captions::plan reserves zoom, four icons, six gaps,
    # both insets and the page field plus its equally wide total label.
    step = 24 + 2
    left, right = 0, preview
    for digits in range(1, 11):
        field = 16 + 8 * digits
        spare = preview - (52 + 4 * 24 + 6 * 2 + 2 * 8 + 2 * field)
        # Thumbnails and Previous precede Page. Navigation needs four
        # extra slots. Intersect the hit intervals for every possible total.
        start = step * ((spare >= step) + (spare >= 5 * step))
        left, right = max(left, start), min(right, start + field)
    return x + (left + right) / 2, y


def preview_targets(width, height, scale, insets):
    """Return logical client coordinates for the page field, toggle and scrollbar.

    >>> preview_targets(1440, 900, 1, NO_FRAME_INSETS)
    ((939.0, 63.0), (887.0, 63.0), (1423.0, 861))
    >>> preview_targets(1440, 900, 1, (21, 21, 21, 21))
    ((939.0, 84.0), (887.0, 84.0), (1402.0, 840.0))
    >>> preview_targets(1440, 900, 2, (11, 0, 7, 5))
    ((944.5, 70.0), (892.5, 70.0), (1423.0, 856.0))
    >>> preview_targets(822, 900, 1, (21, 21, 21, 21))  # inner width 780
    ((521.0, 84.0), (495.0, 84.0), (784.0, 840.0))
    >>> preview_targets(1011, 900, 1, (21, 21, 21, 21))  # inner width 969
    ((601.0, 84.0), (549.0, 84.0), (973.0, 840.0))
    >>> preview_targets(1012, 900, 1, (21, 21, 21, 21))  # inner width 970 fits the dock
    ((711.0, 84.0), (685.0, 84.0), (974.0, 840.0))
    >>> preview_targets(821, 900, 1, (21, 21, 21, 21))
    Traceback (most recent call last):
    ...
    ValueError: X11 CSD leaves 779px of inner width, below the 780px preview minimum
    >>> preview_targets(1440, 900, 1, (0, 0, 0, 875))
    Traceback (most recent call last):
    ...
    ValueError: 25px of inner height cannot fit the preview controls
    >>> preview_targets(1440, 900, 1, (0, 0, 0, 800))
    Traceback (most recent call last):
    ...
    ValueError: 100px of inner height cannot fit the preview controls
    """
    left, right, top, bottom = insets
    inner_width = round(width * scale) / scale - left - right
    if any(insets):
        if inner_width < PREVIEW_MIN_WIDTH:
            raise ValueError(f"X11 CSD leaves {inner_width:g}px of inner width, "
                             f"below the {PREVIEW_MIN_WIDTH}px preview minimum")
        width = inner_width
        height = round(height * scale) / scale - top - bottom

    page_x, page_y = page_field(inner_width, scale)
    toggle_x, toggle_y = preview_toggle(inner_width, scale)
    # viewport.rs insets the paper one gap inside the preview island. Hit just
    # inside the track bottom, within half the minimum 28px thumb.
    track_x = width - 2 * 6 - 10 / 2
    track_y = height - 26 - 3 - 6 - 4
    if track_y <= page_y:
        raise ValueError(f"{height:g}px of inner height cannot fit the preview controls")
    return ((left + page_x, top + page_y), (left + toggle_x, top + toggle_y),
            (left + track_x, top + track_y))


def transition(desktop, args, state, insets):
    if state == "settings":
        desktop.key("settings")
        return
    page, toggle, bottom = preview_targets(args.width, args.height, desktop.scale or 1, insets)
    if state == "page":
        # PreviewCanvas::edit focuses the new InputState and selects all digits.
        desktop.click(*page)
        time.sleep(0.16)  # one full UI transition before typing into the new input
        for digit in str(args.target_page):
            desktop.key(digit)
        desktop.key("Return")
    else:
        desktop.click(*toggle)
        time.sleep(0.16)
        desktop.key("End")  # top of the last page, not necessarily bottom
        time.sleep(0.16)
        desktop.click(*bottom)


def launch_command(args):
    """
    >>> argv = ["--binary", "typeditor", "--project", "my paper.typ", "--out-dir", "out"]
    >>> launch_command(parse_args(argv + ["--root", "my project"]))
    ['typeditor', '--root', 'my project', '--main', 'my paper.typ']
    >>> launch_command(parse_args(argv))
    ['typeditor', '--', 'my paper.typ']
    """
    if args.root:
        return [str(args.binary), "--root", str(args.root), "--main", str(args.project)]
    return [str(args.binary), "--", str(args.project)]


def copy_user_fonts(host_local, isolated_local):
    """Copy only font files so read-only attributes never affect the originals.

    >>> with tempfile.TemporaryDirectory() as tmp:
    ...     host, local = Path(tmp) / "host", Path(tmp) / "local"
    ...     fonts = Path("Microsoft/Windows/Fonts")
    ...     copy_user_fonts(host, local)
    ...     assert not local.exists()
    ...     (host / fonts).mkdir(parents=True)
    ...     original = host / fonts / "Example.OTF"
    ...     _ = original.write_bytes(b"font")
    ...     (host / fonts / "desktop.ini").touch()
    ...     copy_user_fonts(host, local)
    ...     copied, = (local / fonts).iterdir()
    ...     assert copied.read_bytes() == original.read_bytes() and not copied.samefile(original)
    ...     assert original.stat().st_mode & stat.S_IWRITE and not copied.stat().st_mode & stat.S_IWRITE
    """
    if not host_local:
        return
    fonts = Path("Microsoft/Windows/Fonts")
    source = Path(host_local) / fonts
    if not source.is_dir():
        return
    destination = isolated_local / fonts
    destination.mkdir(parents=True)
    for font in source.iterdir():
        if font.suffix.lower() in {".otf", ".ttf", ".otc", ".ttc"} and font.is_file():
            copy = shutil.copyfile(font, destination / font.name)
            copy.chmod(stat.S_IREAD)


def capture_theme(args, system, theme, shots):
    backend = {"Windows": Windows, "Linux": X11, "Darwin": Mac}[system]
    with tempfile.TemporaryDirectory(prefix="typeditor-shots-", ignore_cleanup_errors=True) as directory:
        root = Path(directory).resolve()
        env, settings = profile(root, system, os.environ)
        settings.parent.mkdir(parents=True)
        if system == "Windows":
            local = Path(env["LOCALAPPDATA"])
            local.mkdir()
            copy_user_fonts(os.environ.get("LOCALAPPDATA"), local)
        # AppSettings reads light (boolean) and has no window geometry fields.
        settings.write_text(json.dumps({"light": theme == "light", "auto_save": False}), encoding="utf-8")
        desktop = backend(env)
        command = launch_command(args)
        started = time.monotonic()
        with desktop.process(command, env) as pid:
            desktop.attach(pid, args.width, args.height)
            time.sleep(args.settle_ms / 1000)
            for shot in shots:
                state = shot["state"]
                # Read after settling because GPUI publishes frame extents while rendering.
                insets = desktop.frame_insets(args.require_x11_csd) if system == "Linux" else NO_FRAME_INSETS
                if state != "main":
                    transition(desktop, args, state, insets)
                    time.sleep(args.settle_ms / 1000)
                path = root / shot["file"]
                desktop.capture(path)
                with path.open("rb") as stream:
                    header = stream.read(24)
                    if len(header) != 24 or not header.startswith(PNG) or header[12:16] != b"IHDR":
                        raise ValueError(f"invalid PNG from {system} capture")
                    width, height = struct.unpack(">II", header[16:24])
                    if desktop.scale is None:
                        desktop.scale = width / args.width
                    if system != "Windows" and (width, height) != (
                            round(args.width * desktop.scale), round(args.height * desktop.scale)):
                        raise RuntimeError(f"window manager returned unexpected size {width}x{height}")
                    stream.seek(0)
                    with (args.out_dir / path.name).open("xb") as dest:
                        shutil.copyfileobj(stream, dest)
                shot.update(width=width, height=height, sha256=sha256(args.out_dir / path.name),
                            elapsed_ms=round(1000 * (time.monotonic() - started)))
                started = time.monotonic()
        return desktop.scale


def provenance(binary, sidecar):
    return dict(git_head=run("git", "-C", str(ROOT), "rev-parse", "--verify", "HEAD"),
                binary_sha256=sha256(binary), tinymist_sha256=sha256(sidecar))


def audit(args):
    system = platform.system()
    if system not in ("Windows", "Linux", "Darwin"):
        raise ValueError(f"unsupported OS: {system}")
    if args.require_x11_csd and system != "Linux":
        raise ValueError("--require-x11-csd is supported only on Linux")
    args.binary = args.binary.expanduser().resolve(strict=True)
    name = executable("tinymist", system)
    sidecar = args.binary.with_name(name)
    if not sidecar.is_file():
        sidecar = args.binary.parent / "bin" / name
    for file in (args.binary, sidecar):
        if not file.is_file() or not file.stat().st_size or not os.access(file, os.X_OK):
            raise ValueError(f"missing, empty or non-executable: {file}")

    out = args.out_dir = args.out_dir.expanduser().resolve()
    if args.root:
        root_dir = args.root = args.root.expanduser().resolve(strict=True)
        if not root_dir.is_dir():
            raise ValueError("--root must be an existing directory")
        if out.is_relative_to(root_dir):
            raise ValueError("choose an output directory outside the read-only project root")
    if args.project:
        project = args.project = args.project.expanduser().resolve(strict=True)
        if not project.is_dir() and not (project.is_file() and project.suffix.lower() == ".typ"):
            raise ValueError("expected a .typ file or a project directory")
        if project.is_dir() and out.is_relative_to(project):
            raise ValueError("choose an output directory outside the read-only project")
    existing = next(p for p in (out, *out.parents) if p.exists())
    if not existing.is_dir() or not os.access(existing, os.W_OK | os.X_OK):
        raise ValueError(f"output directory is not writable: {existing}")
    shots = [dict(theme=t, state=s, file=f"{t}_{s}.png") for t in args.themes for s in args.states]
    manifest = out / "manifest.json"
    for target in [manifest, *(out / shot["file"] for shot in shots)]:
        if target.exists() or target.is_symlink():
            raise FileExistsError(f"refusing to overwrite {target}")

    hashes = provenance(args.binary, sidecar)
    receipt = dict(**hashes, binary_path=str(args.binary), tinymist_path=str(sidecar),
                   project_path=str(args.project) if args.project else None,
                   manifest_path=str(manifest), os=system, arch=platform.machine(),
                   window_size=dict(width=args.width, height=args.height), dpi_scale=None,
                   target_page=args.target_page, settle_ms=args.settle_ms, captured_at_utc=None,
                   dry_run=args.dry_run, shots=shots)
    if args.dry_run:
        return receipt

    out.mkdir(parents=True, exist_ok=True)
    for theme in args.themes:
        scale = capture_theme(args, system, theme, [s for s in shots if s["theme"] == theme])
        if receipt["dpi_scale"] not in (None, scale):
            raise RuntimeError("DPI changed between themes")
        receipt["dpi_scale"] = scale
    if provenance(args.binary, sidecar) != hashes:
        raise RuntimeError("HEAD or Release binaries changed during capture")
    receipt["captured_at_utc"] = datetime.now(timezone.utc).isoformat()
    with manifest.open("x", encoding="utf-8") as stream:
        json.dump(receipt, stream, indent=2)
        stream.write("\n")
    return receipt


def stop(signum, frame):
    # Let the active process and profile context managers perform teardown.
    raise SystemExit(128 + signum)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, stop)
    try:
        print(json.dumps(audit(parse_args()), indent=2))
    except (OSError, ValueError, RuntimeError, sp.SubprocessError) as error:
        sys.exit(f"capture failed: {error}")
