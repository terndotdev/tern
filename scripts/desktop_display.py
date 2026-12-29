"""The display scripts/benchmark-desktop.py opens tern's window on, and what draws there
(docs/performance.md, "Desktop benchmarks")."""

import collections
import ctypes
import hashlib
import json
import os
import re
import shutil
import sys
import uuid

import benchmark

Problem, measure_loop = benchmark.Problem, benchmark.measure_loop

# What a Linux without a display gets, as the check of the installed packages does
# (scripts/check-linux-installation.sh): a virtual one, a bus and a window manager.
VIRTUAL = "1600x1000"
VIRTUAL_DISPLAY = [
    *("xvfb-run", "-a", "-s", f"-screen 0 {VIRTUAL}x24", "dbus-run-session", "--"),
    *("sh", "-c", 'openbox & exec "$0" "$@"'),
]

# A display as tern names it in its window.json, whether it is the main one, and where
# its top left is in the coordinates that file has.
Display = collections.namedtuple("Display", "id main x y")

APPLE = "/System/Library/Frameworks/{0}.framework/{0}"
MOST_DISPLAYS = 32


def virtual_display():
    """Runs this again in a virtual display, on a Linux that has none."""
    if not sys.platform.startswith("linux"):
        return
    if os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"):
        return
    for program in ("xvfb-run", "dbus-run-session"):
        if shutil.which(program) is None:
            raise Problem(
                f"There is no display, and no {program} to run a virtual one with. Install "
                "xvfb, openbox, dbus and mesa-vulkan-drivers, as Debian and Ubuntu name them."
            )
    os.environ["TERN_BENCHMARK_DISPLAY"] = f"Xvfb {VIRTUAL}"
    os.execvp(VIRTUAL_DISPLAY[0], [*VIRTUAL_DISPLAY, sys.executable, *sys.argv])


# --- Which display ----------------------------------------------------------


def choose(asked, found):
    """The one of the displays `found` to open the windows on: the one with the id `asked`, or
    one beside the main one, which a person may be working on. None leaves it to tern."""
    if asked is None:
        return next((display for display in found if not display.main), None)
    for display in found:
        if display.id == asked.lower():
            return display
    if not found:
        raise Problem("tern cannot choose its display here, so leave --display out.")
    known = ", ".join(display.id + (" (the main one)" if display.main else "") for display in found)
    raise Problem(f"There is no display {asked}. There is {known}.")


def displays():
    """The displays, or none on Linux: an X11 screen spans all of them, and a Wayland desktop
    places the windows itself."""
    if sys.platform == "darwin":
        return macos_displays()
    return windows_displays() if os.name == "nt" else []


def macos_displays():
    class Bytes(ctypes.Structure):
        _fields_ = [("bytes", ctypes.c_ubyte * 16)]

    services = ctypes.CDLL(APPLE.format("ApplicationServices"))
    foundation = ctypes.CDLL(APPLE.format("CoreFoundation"))
    services.CGDisplayCreateUUIDFromDisplayID.restype = ctypes.c_void_p
    foundation.CFUUIDGetUUIDBytes.argtypes = [ctypes.c_void_p]
    foundation.CFUUIDGetUUIDBytes.restype = Bytes
    foundation.CFRelease.argtypes = [ctypes.c_void_p]
    found, count = (ctypes.c_uint32 * MOST_DISPLAYS)(), ctypes.c_uint32()
    if services.CGGetActiveDisplayList(MOST_DISPLAYS, found, ctypes.byref(count)) != 0:
        return []
    listed = []
    for display in found[: count.value]:
        made = services.CGDisplayCreateUUIDFromDisplayID(display)
        if made:
            identity = uuid.UUID(bytes=bytes(foundation.CFUUIDGetUUIDBytes(made).bytes))
            foundation.CFRelease(made)
            # A window's place is told from its own display's top left.
            listed.append(Display(str(identity), bool(services.CGDisplayIsMain(display)), 0, 0))
    return listed


def windows_displays():
    from ctypes import wintypes

    class Monitor(ctypes.Structure):
        _fields_ = [
            ("size", wintypes.DWORD),
            ("bounds", wintypes.RECT),
            ("work", wintypes.RECT),
            ("flags", wintypes.DWORD),
            ("device", wintypes.WCHAR * 32),
        ]

    user32, shcore = ctypes.WinDLL("user32"), ctypes.WinDLL("shcore")
    each = ctypes.WINFUNCTYPE(
        wintypes.BOOL,
        wintypes.HMONITOR,
        wintypes.HDC,
        ctypes.POINTER(wintypes.RECT),
        wintypes.LPARAM,
    )
    user32.EnumDisplayMonitors.argtypes = [
        *(wintypes.HDC, ctypes.POINTER(wintypes.RECT), each, wintypes.LPARAM)
    ]
    user32.GetMonitorInfoW.argtypes = [wintypes.HMONITOR, ctypes.POINTER(Monitor)]
    shcore.GetDpiForMonitor.argtypes = [
        *(wintypes.HMONITOR, ctypes.c_int),
        *(ctypes.POINTER(wintypes.UINT), ctypes.POINTER(wintypes.UINT)),
    ]
    # Each display in its own pixels and scale, as tern sees them.
    user32.SetThreadDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4))
    listed = []

    def add(monitor, *_):
        told = Monitor(size=ctypes.sizeof(Monitor))
        dpi, other = wintypes.UINT(96), wintypes.UINT(96)
        if user32.GetMonitorInfoW(monitor, ctypes.byref(told)):
            shcore.GetDpiForMonitor(monitor, 0, ctypes.byref(dpi), ctypes.byref(other))
            place = (told.bounds.left * 96 / dpi.value, told.bounds.top * 96 / dpi.value)
            listed.append(Display(windows_id(told.device), bool(told.flags & 1), *place))
        return True

    user32.EnumDisplayMonitors(None, None, each(add), 0)
    return listed


def windows_id(device):
    """The id GPUI makes of a display's device name, which Windows keeps in 32 characters."""
    name = device.encode("utf-16-be").ljust(64, b"\0")
    made = hashlib.sha1(uuid.NAMESPACE_DNS.bytes + name).digest()[:16]
    return str(uuid.UUID(bytes=made, version=5))


# --- What draws there -------------------------------------------------------


def graphics():
    """What the window is drawn on and by, as the system names them, or None for what it
    does not say. Whether tern can draw there shows when it starts."""
    if sys.platform == "darwin":
        command, read = ["/usr/sbin/system_profiler", "-json", "SPDisplaysDataType"], macos_graphics
    elif os.name == "nt":
        ask = (
            "Get-CimInstance Win32_VideoController | Select-Object Name,"
            "CurrentHorizontalResolution,CurrentVerticalResolution | ConvertTo-Json"
        )
        command, read = ["powershell", "-NoProfile", "-Command", ask], windows_graphics
    else:
        command, read = ["vulkaninfo", "--summary"], linux_graphics
    try:
        display, gpu = read(measure_loop.answer(command))
    except (Problem, ValueError, KeyError, TypeError, AttributeError):
        display = gpu = None
    if sys.platform.startswith("linux"):
        wayland = "Wayland" if os.environ.get("WAYLAND_DISPLAY") else "X11"
        display = os.environ.get("TERN_BENCHMARK_DISPLAY") or wayland
    return {"display": display or None, "gpu": gpu or None}


def macos_graphics(printed):
    cards = json.loads(printed)["SPDisplaysDataType"]
    found = [
        display.get("_spdisplays_resolution") or display.get("_name", "")
        for card in cards
        for display in card.get("spdisplays_ndrvs", [])
    ]
    models = [card.get("sppci_model") or card.get("_name", "") for card in cards]
    return ", ".join(filter(None, found)), ", ".join(filter(None, models))


def windows_graphics(printed):
    cards = json.loads(printed)
    cards = cards if isinstance(cards, list) else [cards]
    fields = ("CurrentHorizontalResolution", "CurrentVerticalResolution")
    sizes = [[card[field] for field in fields] for card in cards]
    found = [f"{width}x{height}" for width, height in sizes if width and height]
    return ", ".join(found), ", ".join(card["Name"] for card in cards)


def linux_graphics(printed):
    names = re.findall(r"deviceName\s*=\s*(.+)", printed)
    return None, ", ".join(dict.fromkeys(name.strip() for name in names))
