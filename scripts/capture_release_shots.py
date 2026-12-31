#!/usr/bin/env python3
"""Capture Typeditor Release on an idle, unlocked desktop (Python 3.10+).

Use a trusted, self-contained fixture. No save or export is invoked. Keep
output outside the project. Give heavy builds enough --settle-ms, then check
the visible page numbers and surfaces before accepting the manifest.

Windows uses Win32. macOS needs Accessibility and Screen Recording permission.
Linux needs X11 (or Xvfb), xdotool and ImageMagick import or scrot with -w.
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


def executable(name, system):
    return name + (".exe" if system == "Windows" else "")


def parse_args(argv=None):
    """
    >>> parse_args(["--dry-run", "--out-dir", "out"]).states
    ('main', 'thumbs_bottom', 'settings')
    >>> args = parse_args("--out-dir out --project a.typ --states settings page --target-page 13".split())
    >>> args.target_page, args.states, args.width, args.height, args.settle_ms
    (13, ('page', 'settings'), 1440, 900, 1800)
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
    minimum = 42 + 400 + 320 + 3 * 6 if {"page", "thumbs_bottom"}.intersection(args.states) else 510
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
    >>> x, cfg = profile(home, "Linux", parent)
    >>> cfg == Path(x["XDG_CONFIG_HOME"]) / "typeditor/settings.json" and "WAYLAND_DISPLAY" not in x
    True
    >>> Path(x["XDG_DATA_HOME"]).is_relative_to(home) and parent["APPDATA"] == "real"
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

    def chunk(kind, payload):
        return (struct.pack(">I", len(payload)) + kind + payload
                + struct.pack(">I", zlib.crc32(payload, zlib.crc32(kind))))

    stride = 1 + 3 * width
    rows = bytearray(height * stride)
    for y in range(height):
        row = bgra[y * width * 4:(y + 1) * width * 4]
        for channel in range(3):
            rows[y * stride + 1 + channel:(y + 1) * stride:3] = row[2 - channel::4]
    header = struct.pack(">2I5B", width, height, 8, 2, 0, 0, 0)
    return PNG + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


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


class X11:
    process = staticmethod(unix_process)

    def __init__(self, env):
        if not env.get("DISPLAY") or not shutil.which("xdotool"):
            raise RuntimeError("Linux capture needs DISPLAY (X11/Xvfb) and xdotool")
        self.tool = shutil.which("import") or shutil.which("scrot")
        if not self.tool:
            raise RuntimeError("install ImageMagick import or scrot with window support")
        self.scale = float(env["GPUI_X11_SCALE_FACTOR"])
        if not math.isfinite(self.scale) or self.scale <= 0:
            raise ValueError("GPUI_X11_SCALE_FACTOR must be numeric and positive")

    def attach(self, pid, width, height):
        def find():
            result = sp.run(["xdotool", "search", "--onlyvisible", "--pid", str(pid)],
                            capture_output=True, text=True, timeout=TIMEOUT)
            if result.returncode and result.stderr:
                raise RuntimeError(result.stderr)
            return result.stdout.splitlines()

        self.window = wait_for(find, f"no X11 window for PID {pid}")[0]
        self.pid = str(pid)
        w, h = str(round(width * self.scale)), str(round(height * self.scale))
        run("xdotool", "windowsize", self.window, w, h, "windowmove", self.window, "0", "0",
            "windowraise", self.window, "windowfocus", self.window)

        def resized():
            lines = run("xdotool", "getwindowgeometry", "--shell", self.window).splitlines()
            return f"WIDTH={w}" in lines and f"HEIGHT={h}" in lines

        wait_for(resized, f"window manager did not apply {w}x{h}")

    def check(self):
        if (run("xdotool", "getwindowfocus", "-f") != self.window
                or run("xdotool", "getwindowpid", self.window) != self.pid):
            raise RuntimeError("Typeditor lost X11 focus")

    def click(self, x, y):
        self.check()
        run("xdotool", "mousemove", "--window", self.window, str(round(x * self.scale)),
            str(round(y * self.scale)))
        if f"WINDOW={self.window}" not in run("xdotool", "getmouselocation", "--shell").splitlines():
            raise RuntimeError("preview control is obscured or off screen")
        run("xdotool", "click", "1")

    def key(self, key):
        self.check()
        run("xdotool", "key", {"settings": "ctrl+comma", "jump": "ctrl+g"}.get(key, key))

    def capture(self, path):
        self.check()
        option = "-window" if Path(self.tool).name == "import" else "-w"
        run(self.tool, option, self.window, str(path))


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
                     "jump": 'keystroke "g" using command down',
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
        if key == "jump":
            checked(self.post(self.window, 0x0100, 0x11, 0))  # WM_KEYDOWN VK_CONTROL
            checked(self.post(self.window, 0x0100, 0x47, 0))  # WM_KEYDOWN 'G'
            checked(self.post(self.window, 0x0101, 0x47, 0))  # WM_KEYUP 'G'
            checked(self.post(self.window, 0x0101, 0x11, 0))  # WM_KEYUP VK_CONTROL
            return
        if key == "Return":
            checked(self.post(self.window, 0x0100, 0x0d, 0))
            checked(self.post(self.window, 0x0101, 0x0d, 0))
            return
        if key == "End":
            checked(self.post(self.window, 0x0100, 0x23, 0x01000000))
            checked(self.post(self.window, 0x0101, 0x23, 0xc1000000))
            return
        code = ord(key)
        checked(self.post(self.window, 0x0100, code, 0))
        checked(self.post(self.window, 0x0102, code, 0))  # WM_CHAR
        checked(self.post(self.window, 0x0101, code, 0))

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


def preview_toggle(width):
    """Logical center of the first preview toolbar icon in the default split.

    >>> preview_toggle(1440)
    (887.0, 63)
    """
    # shell/pane_grid.rs: 42 rail, pinned sidebar if it fits and three 6px gaps.
    available = width - 42 - 3 * 6
    room = available - 400 - 320 - 6
    if room >= 184:
        available -= min(room, max(240, min(340, width * 0.165))) + 6
    editor = max(400, available / 2)
    preview = available - editor
    # shell/title.rs and canvas/toolbar.rs: 40px bars, 3px inset, 8px padding, 24px icon.
    return width - 6 - preview + 8 + 12, 40 + 3 + 20


def transition(desktop, args, state):
    # viewport.rs: paper is inset one more gap inside the preview island.
    track = args.width - 2 * 6 - 10 / 2
    if state == "page":
        desktop.click(track, args.height / 2)  # focus preview before Ctrl/Cmd+G
        desktop.key("jump")
        time.sleep(0.16)  # one full UI transition before typing into the new input
        for digit in str(args.target_page):
            desktop.key(digit)
        desktop.key("Return")
    elif state == "thumbs_bottom":
        desktop.click(*preview_toggle(args.width))
        time.sleep(0.16)
        desktop.key("End")  # top of the last page, not necessarily bottom
        time.sleep(0.16)
        # Just inside the track bottom, within half the minimum 28px thumb.
        desktop.click(track, args.height - 26 - 3 - 6 - 4)
    elif state == "settings":
        desktop.key("settings")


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
                if state != "main":
                    transition(desktop, args, state)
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
