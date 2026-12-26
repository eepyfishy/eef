"""Choosing a camera or microphone by name, with fake devices only."""
import importlib.util
import pathlib
import sys
import types
import unittest
from unittest.mock import patch

PLUGINS = pathlib.Path(__file__).resolve().parents[1] / "plugins"


def load(name):
    spec = importlib.util.spec_from_file_location(f"{name}_under_test", PLUGINS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


camera = load("camera")
microphone = load("microphone")


class FakeCv2:
    CAP_DSHOW = 700
    CAP_PROP_FRAME_WIDTH = 3
    CAP_PROP_FRAME_HEIGHT = 4

    def __init__(self):
        self.opened = []

    def VideoCapture(self, *arguments):
        self.opened.append(arguments)
        return types.SimpleNamespace(isOpened=lambda: False, release=lambda: None)


class FakeSound:
    def __init__(self, systems, devices):
        self.systems, self.devices = systems, devices

    def query_hostapis(self):
        return [{"name": name} for name in self.systems]

    def query_devices(self):
        return [{"name": name, "hostapi": system, "max_input_channels": inputs}
                for name, system, inputs in self.devices]


class Cameras(unittest.TestCase):
    def open(self, params, names=("Desk", "Phone")):
        cv2 = FakeCv2()
        with patch.dict(sys.modules, cv2=cv2), patch.object(sys, "platform", "win32"), \
                patch.object(camera, "camera_names", lambda: list(names)):
            with self.assertRaises(RuntimeError) as failed:
                camera.handle("capture", params)
        return cv2.opened, str(failed.exception)

    def test_the_named_one_is_opened_and_no_other(self):
        self.assertEqual(self.open({"name": "Phone"})[0], [(1, 700)])
        self.assertEqual(self.open({})[0], [(0,)])

    def test_a_missing_one_opens_nothing(self):
        opened, why = self.open({"name": "Doorbell"})
        self.assertEqual(opened, [])
        self.assertIn("'Doorbell' is not connected", why)

    def test_names_open_nothing(self):
        with patch.dict(sys.modules, cv2=None), patch.object(sys, "platform", "win32"), \
                patch.object(camera, "camera_names", lambda: ["Desk"]):
            self.assertEqual(camera.handle("names", {}), {"names": ["Desk"]})

    def test_the_same_name_twice_is_told_apart(self):
        self.assertEqual(camera.tell_apart(["Webcam", "Webcam", "", "Webcam"]),
                         ["Webcam", "Webcam (2)", "Camera", "Webcam (3)"])


class Frame(bytes):
    def tobytes(self):
        return bytes(self)


class Pictures(unittest.TestCase):
    def take(self, frames, seconds=5.0):
        left = [None if frame is None else Frame(frame) for frame in frames]

        def read():
            if len(left) > 1:
                frame = left.pop(0)
            else:
                frame = left[0]
            return frame is not None, frame
        return camera.live_frame(types.SimpleNamespace(read=read), seconds)

    def test_the_waiting_picture_is_not_taken(self):
        frames = [b"wait"] * 9 + [b"%d" % n for n in range(20)]
        self.assertEqual(self.take(frames), (b"5", False))

    def test_a_real_camera_is_quick(self):
        self.assertEqual(self.take([b"%d" % n for n in range(20)]), (b"6", False))

    def test_one_that_never_moves_says_so(self):
        self.assertEqual(self.take([b"wait"], 0.05), (b"wait", True))

    def test_none_at_all(self):
        self.assertEqual(self.take([None], 0.05), (None, True))


class Microphones(unittest.TestCase):
    def test_whole_names_without_the_mapper_and_speakers(self):
        sound = FakeSound(["MME", "Windows DirectSound"], [
            ("Headset cut sho", 0, 1), ("Primary Sound Capture Driver", 1, 2),
            ("Headset cut short", 1, 1), ("Speakers", 1, 0), ("Headset cut short", 1, 1)])
        self.assertEqual(microphone.microphones(sound),
                         {"Headset cut short": 2, "Headset cut short (2)": 4})

    def test_other_systems_list_every_input(self):
        sound = FakeSound(["ALSA"], [("mic", 0, 1), ("out", 0, 0)])
        self.assertEqual(microphone.microphones(sound), {"mic": 0})

    def test_a_missing_one_records_nothing(self):
        sound = FakeSound(["ALSA"], [("mic", 0, 1)])
        with patch.dict(sys.modules, sounddevice=sound):
            with self.assertRaisesRegex(RuntimeError, "'desk' is not connected"):
                microphone.handle("record", {"name": "desk"})


if __name__ == "__main__":
    unittest.main()
