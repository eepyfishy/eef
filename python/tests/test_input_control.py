"""No real input is sent: Windows' SendInput and PyAutoGUI are replaced."""
import importlib.util
import pathlib
import sys
import types
import unittest
from unittest.mock import patch

PLUGINS = pathlib.Path(__file__).resolve().parents[1] / "plugins"


def load(name):
    spec = importlib.util.spec_from_file_location(name, PLUGINS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


control = load("input_control")
UP, UNICODE, EXTENDED = control.UP, control.UNICODE, control.EXTENDED


class Input(unittest.TestCase):
    def setUp(self):
        self.sent, self.wheel, self.layout = [], [], {}
        gui = types.ModuleType("pyautogui")
        gui.failSafeCheck = lambda: None
        gui.scroll = self.wheel.append
        keys = types.ModuleType("pyautogui._pyautogui_win")
        keys.keyboardMapping = {"ctrl": 0x11, "shift": 0x10, "left": 0x25, "f5": 0x74, "none": None, "bad": 0xFF}
        for patched in (
            patch.dict(sys.modules, {"pyautogui": gui, "pyautogui._pyautogui_win": keys}),
            patch.object(control, "_send", lambda *events: self.sent.extend(events)),
            patch.object(control, "_event", lambda vk, up=False: (
                vk, 0, (EXTENDED if vk in control.EXTENDED_KEYS else 0) | (UP if up else 0))),
            patch.object(control, "_layout_key", lambda char, typing: self.layout.get(char)),
            patch.object(control.time, "sleep", lambda _: None),
        ):
            patched.start()
            self.addCleanup(patched.stop)

    def test_text_is_sent_as_characters_in_any_language(self):
        text = "a\u0e2a\U0001f600"
        self.assertEqual(control.handle("type", {"text": text}), {"typed": 3})
        self.assertTrue(all(vk == 0 and flags & UNICODE for vk, _, flags in self.sent))
        down = b"".join(code.to_bytes(2, "little") for _, code, flags in self.sent if not flags & UP)
        self.assertEqual(down.decode("utf-16-le"), text)
        self.assertEqual(len(self.sent), 8)

    def test_a_line_end_is_enter_once(self):
        control.handle("type", {"text": "\r\n\t"})
        self.assertEqual([vk for vk, _, _ in self.sent], [0x0D, 0x0D, 0x09, 0x09])

    def test_a_shortcut_uses_key_places_and_lets_go_in_reverse(self):
        control.handle("hotkey", {"keys": ["ctrl", "shift", "+"]})
        self.assertEqual([(vk, bool(flags & UP)) for vk, _, flags in self.sent],
                         [(0x11, False), (0x10, False), (0xBB, False), (0xBB, True), (0x10, True), (0x11, True)])

    def test_keys_follow_the_layout_in_front(self):
        self.layout = {"/": (0x37, True), "\u0444": (0x41, False)}  # German, Russian
        down = lambda: [vk for vk, _, flags in self.sent if not flags & UP]
        control.handle("hotkey", {"keys": ["ctrl", "/"]})
        self.assertEqual(down(), [0x11, 0x10, 0x37])
        self.sent.clear()
        control.handle("hotkey", {"keys": ["ctrl", "\u0444"]})
        self.assertEqual(down(), [0x11, 0x41])
        self.sent.clear()
        control.handle("press", {"key": "\u3042"})
        self.assertEqual(self.sent, [(0, 0x3042, UNICODE), (0, 0x3042, UNICODE | UP)])

    def test_arrows_are_not_the_number_pads(self):
        control.handle("press", {"key": "left"})
        self.assertTrue(all(flags & EXTENDED for _, _, flags in self.sent))

    def test_an_unknown_key_is_refused_before_anything_is_pressed(self):
        for key in ("nokey", "none", "bad", "\u0e2a"):
            with self.assertRaisesRegex(ValueError, "unknown key"):
                control.handle("hotkey", {"keys": ["ctrl", key]})
        self.assertEqual(self.sent, [])

    def test_keys_are_let_go_when_windows_refuses_one(self):
        def refuse(event):
            if event[0] == ord("C") and not event[2] & UP:
                raise OSError("refused")
            self.sent.append(event)

        with patch.object(control, "_send", refuse), self.assertRaises(OSError):
            control.handle("hotkey", {"keys": ["ctrl", "c"]})
        self.assertEqual(self.sent[-1], (0x11, 0, UP))

    def test_scrolling_counts_wheel_notches(self):
        control.handle("scroll", {"amount": -3})
        control.handle("scroll", {"amount": 1000})
        self.assertEqual(self.wheel, [-360, 12000])

    def test_the_keyboard_plugin_offers_keys_only(self):
        keyboard = load("keyboard")
        with self.assertRaisesRegex(ValueError, "unknown keyboard action"):
            keyboard.handle("click", {})


if __name__ == "__main__":
    unittest.main()
