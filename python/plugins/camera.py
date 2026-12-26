"""Opt-in webcam capture returning an in-memory JPEG."""

import base64
import sys

CAPABILITY = "camera.capture"
ACTIONS = ["capture", "list", "names"]
PARAMS_SCHEMA = {}


def camera_names():
    """The names of the cameras in DirectShow's order. Opens none of them."""
    import ctypes
    import uuid
    from ctypes import wintypes

    pointer = ctypes.POINTER
    handle_type = ctypes.c_void_p

    class Guid(ctypes.Structure):
        _fields_ = [("bytes", ctypes.c_ubyte * 16)]

    class Variant(ctypes.Structure):
        _fields_ = [("kind", ctypes.c_ushort), ("reserved", ctypes.c_ushort * 3),
                    ("value", handle_type), ("more", handle_type)]

    def guid(text):
        return ctypes.byref(Guid((ctypes.c_ubyte * 16)(*uuid.UUID(text).bytes_le)))

    def call(target, index, types=(), *arguments):
        table = ctypes.cast(target, pointer(handle_type))[0]
        method = ctypes.cast(table, pointer(handle_type))[index]
        return ctypes.WINFUNCTYPE(ctypes.c_long, handle_type, *types)(method)(target, *arguments)

    ole32 = ctypes.WinDLL("ole32")
    oleaut32 = ctypes.WinDLL("oleaut32")
    started = ole32.CoInitialize(None) >= 0
    release = 2
    names = []
    system, every = handle_type(), handle_type()
    try:
        if ole32.CoCreateInstance(
                guid("62be5d10-60eb-11d0-bd3b-00a0c911ce86"), None, 1,
                guid("29840822-5b84-11d0-bd3b-00a0c911ce86"), ctypes.byref(system)) != 0:
            raise RuntimeError("Windows could not list the cameras")
        found = call(system, 3, (pointer(Guid), pointer(handle_type), wintypes.DWORD),
                     guid("860bb310-5d01-11d0-bd3b-00a0c911ce86"), ctypes.byref(every), 0)
        if found == 1:
            return names
        if found != 0:
            raise RuntimeError("Windows could not list the cameras")
        while len(names) < 64:
            camera, details, name = handle_type(), handle_type(), Variant()
            if call(every, 3, (wintypes.ULONG, pointer(handle_type), handle_type),
                    1, ctypes.byref(camera), None) != 0:
                break
            text = ""
            if call(camera, 9, (handle_type, handle_type, pointer(Guid), pointer(handle_type)),
                    None, None, guid("55272a00-42cb-11ce-8135-00aa004bb851"),
                    ctypes.byref(details)) == 0:
                if call(details, 3, (wintypes.LPCWSTR, pointer(Variant), handle_type),
                        "FriendlyName", ctypes.byref(name), None) == 0:
                    if name.kind == 8 and name.value:
                        text = ctypes.wstring_at(name.value)
                    oleaut32.VariantClear(ctypes.byref(name))
                call(details, release)
            call(camera, release)
            # Kept without a name too: the place in the list is what opens it.
            names.append(text)
    finally:
        for one in (every, system):
            if one:
                call(one, release)
        if started:
            ole32.CoUninitialize()
    return tell_apart(names)


def tell_apart(names):
    """Two of the same kind get a number: "Webcam", "Webcam (2)"."""
    told = []
    for name in names:
        name = name or "Camera"
        same, number = name, 2
        while same in told:
            same, number = f"{name} ({number})", number + 1
        told.append(same)
    return told


def handle(action, params):
    if action == "names":
        if sys.platform != "win32":
            raise RuntimeError("choosing a camera by name works only on Windows")
        return {"names": camera_names()}
    name = params.get("name")
    if name is not None:
        if sys.platform != "win32":
            raise RuntimeError("choosing a camera by name works only on Windows")
        names = camera_names()
        if name not in names:
            # Never another one instead of it.
            raise RuntimeError(f"the camera {name!r} is not connected")

    import cv2

    if action == "list":
        available = []
        for index in range(max(1, min(int(params.get("scan", 8)), 16))):
            camera = cv2.VideoCapture(index)
            try:
                if camera.isOpened():
                    available.append(index)
            finally:
                camera.release()
        return {"devices": available}
    if action != "capture":
        raise ValueError(f"unknown camera action: {action}")
    if name is None:
        device = max(0, min(int(params.get("device", 0)), 16))
        camera = cv2.VideoCapture(device)
    else:
        # The place in the list counts only for the system the list is from.
        device = name
        camera = cv2.VideoCapture(names.index(name), cv2.CAP_DSHOW)
    try:
        if not camera.isOpened():
            raise RuntimeError(f"camera {device} is unavailable")
        width = max(160, min(int(params.get("width", 1280)), 3840))
        height = max(120, min(int(params.get("height", 720)), 2160))
        camera.set(cv2.CAP_PROP_FRAME_WIDTH, width)
        camera.set(cv2.CAP_PROP_FRAME_HEIGHT, height)
        frame = None
        for _ in range(3):
            ok, frame = camera.read()
            if not ok:
                frame = None
        if frame is None:
            raise RuntimeError("camera did not return a frame")
        quality = max(30, min(int(params.get("quality", 85)), 100))
        ok, encoded = cv2.imencode(".jpg", frame, [cv2.IMWRITE_JPEG_QUALITY, quality])
        if not ok:
            raise RuntimeError("could not encode camera frame")
        if encoded.size > 25 * 1024 * 1024:
            raise RuntimeError("encoded camera frame exceeds 25 MB")
        actual_height, actual_width = frame.shape[:2]
        return {
            "mime_type": "image/jpeg",
            "name": name,
            "width": actual_width,
            "height": actual_height,
            "data_base64": base64.b64encode(encoded.tobytes()).decode("ascii"),
        }
    finally:
        camera.release()
