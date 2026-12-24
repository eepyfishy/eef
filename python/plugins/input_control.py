"""Opt-in keyboard and mouse control with PyAutoGUI's corner failsafe.

Text goes to Windows as characters, not as keys, so it arrives the same
whichever keyboard layout is on. Keys are sent by their place on a US keyboard,
so ctrl+c works while a Thai layout is on too.
"""

import ctypes
import time
from ctypes import wintypes

CAPABILITY = "input.control"
ACTIONS = ["type", "press", "hotkey", "key_down", "key_up", "move", "click", "scroll"]
PARAMS_SCHEMA = {}

SHIFT = 0x10
EXTENDED, UP, UNICODE = 0x1, 0x2, 0x4
WHEEL_NOTCH = 120
# The keys beside letters and digits, and what each gives with shift.
SYMBOLS = {";": 0xBA, "=": 0xBB, ",": 0xBC, "-": 0xBD, ".": 0xBE, "/": 0xBF,
           "`": 0xC0, "[": 0xDB, "\\": 0xDC, "]": 0xDD, "'": 0xDE, " ": 0x20}
SHIFTED = dict(zip(')!@#$%^&*(:+<_>?~{|}"', "0123456789;=,-./`[\\]'"))
# Keys Windows tells apart from the number pad's by a flag.
EXTENDED_KEYS = {*range(0x21, 0x29), 0x2C, 0x2D, 0x2E, 0x5B, 0x5C, 0x5D, 0x6F, 0x90,
                 0xA3, 0xA5, *range(0xA6, 0xB8)}


class _Key(ctypes.Structure):
    _fields_ = [("vk", wintypes.WORD), ("scan", wintypes.WORD), ("flags", wintypes.DWORD),
                ("time", wintypes.DWORD), ("extra", ctypes.c_size_t)]


class _Mouse(ctypes.Structure):
    _fields_ = [("x", wintypes.LONG), ("y", wintypes.LONG), ("data", wintypes.DWORD),
                ("flags", wintypes.DWORD), ("time", wintypes.DWORD), ("extra", ctypes.c_size_t)]


class _Either(ctypes.Union):
    _fields_ = [("key", _Key), ("mouse", _Mouse)]


class _Input(ctypes.Structure):
    _fields_ = [("kind", wintypes.DWORD), ("what", _Either)]


def _send(*keys):
    """Send (virtual key, scan code or character, flags) events in one go."""
    events = (_Input * len(keys))(*(_Input(1, _Either(key=_Key(*key, 0, 0))) for key in keys))
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    if user32.SendInput(len(keys), events, ctypes.sizeof(_Input)) != len(keys):
        raise OSError("Windows did not accept the input; the screen may be locked")


def _find(name):
    """The virtual key for a name, and whether it needs shift."""
    if len(name) == 1:
        base = SHIFTED.get(name, name)
        shift = base != name or ("A" <= name <= "Z")
        if base.isascii() and base.isalnum():
            return ord(base.upper()), shift
        if base in SYMBOLS:
            return SYMBOLS[base], shift
    else:
        from pyautogui._pyautogui_win import keyboardMapping

        vk = keyboardMapping.get(name.lower())
        if vk is not None and 0 < vk < 0xFF:
            return vk, False
    raise ValueError(f"unknown key: {name!r}")


def _event(vk, up=False):
    scan = ctypes.windll.user32.MapVirtualKeyW(vk, 0)
    return vk, scan, (EXTENDED if vk in EXTENDED_KEYS else 0) | (UP if up else 0)


def _type(text, interval):
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    for i, char in enumerate(text):
        if i and interval:
            time.sleep(interval)
        if char in "\n\t":
            vk = 0x0D if char == "\n" else 0x09
            _send(_event(vk), _event(vk, True))
            continue
        units = char.encode("utf-16-le")
        codes = [int.from_bytes(units[n:n + 2], "little") for n in range(0, len(units), 2)]
        _send(*((0, code, UNICODE) for code in codes), *((0, code, UNICODE | UP) for code in codes))
    return len(text)


def _together(names):
    """Press keys in order and let go in reverse, whatever happens between."""
    found = [_find(name) for name in names]
    held = []
    try:
        for vk, shift in found:
            for key in ([SHIFT] if shift and SHIFT not in held else []) + [vk]:
                held.append(key)
                _send(_event(key))
                time.sleep(0.01)
    finally:
        for key in reversed(held):
            _send(_event(key, True))


def handle(action, params):
    import pyautogui

    pyautogui.FAILSAFE = True
    pyautogui.failSafeCheck()
    if action == "type":
        text = str(params.get("text", ""))
        if len(text) > 10000:
            raise ValueError("text exceeds 10000 characters")
        interval = max(0.0, min(float(params.get("interval", 0.01)), 2.0))
        return {"typed": _type(text, interval)}
    if action in {"press", "key_down", "key_up"}:
        key = str(params.get("key", ""))
        if not key:
            raise ValueError(f"{action} requires 'key'")
        if action == "press":
            _together([key])
            return {"pressed": key}
        _send(_event(_find(key)[0], action == "key_up"))
        return {action: key}
    if action == "hotkey":
        keys = [str(key) for key in params.get("keys", [])]
        if not keys or len(keys) > 8:
            raise ValueError("hotkey requires between 1 and 8 keys")
        _together(keys)
        return {"hotkey": keys}
    if action == "move":
        x, y = int(params.get("x", 0)), int(params.get("y", 0))
        duration = max(0.0, min(float(params.get("duration", 0.2)), 5.0))
        pyautogui.moveTo(x, y, duration=duration)
        return {"x": x, "y": y}
    if action == "click":
        button = str(params.get("button", "left"))
        if button not in {"left", "middle", "right"}:
            raise ValueError("button must be left, middle, or right")
        clicks = max(1, min(int(params.get("clicks", 1)), 10))
        pyautogui.click(params.get("x"), params.get("y"), clicks=clicks, button=button)
        return {"button": button, "clicks": clicks}
    if action == "scroll":
        # In notches of the wheel; up is positive.
        amount = max(-100, min(int(params.get("amount", 0)), 100))
        pyautogui.scroll(amount * WHEEL_NOTCH)
        return {"amount": amount}
    raise ValueError(f"unknown input action: {action}")
