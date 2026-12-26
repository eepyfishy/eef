"""Opt-in microphone capture returning an in-memory WAV."""

import base64
import io

CAPABILITY = "audio.capture"
ACTIONS = ["record", "devices", "names"]
PARAMS_SCHEMA = {}


def microphones(sd):
    """Where each microphone is, by its name.

    Windows lists every one several times. DirectSound has the whole name, and
    takes any sample rate; MME cuts names at 31 characters.
    """
    systems = [system["name"] for system in sd.query_hostapis()]
    wanted = systems.index("Windows DirectSound") if "Windows DirectSound" in systems else None
    found = {}
    first = True
    for index, device in enumerate(sd.query_devices()):
        if device["max_input_channels"] < 1 or wanted not in (None, device["hostapi"]):
            continue
        if wanted is not None and first:
            # "Primary Sound Capture Driver": whichever one Windows uses.
            first = False
            continue
        name, number = device["name"], 2
        while name in found:
            name, number = f"{device['name']} ({number})", number + 1
        found[name] = index
    return found


def handle(action, params):
    import sounddevice as sd

    if action == "devices":
        return {"devices": [dict(device) for device in sd.query_devices()]}
    if action == "names":
        return {"names": list(microphones(sd))}
    if action != "record":
        raise ValueError(f"unknown microphone action: {action}")
    name = params.get("name")
    device = params.get("device")
    if name is not None:
        device = microphones(sd).get(name)
        if device is None:
            # Never another one instead of it.
            raise RuntimeError(f"the microphone {name!r} is not connected")
    import soundfile as sf

    duration = max(0.1, min(float(params.get("duration_seconds", 5)), 20.0))
    sample_rate = max(8000, min(int(params.get("sample_rate", 16000)), 48000))
    channels = max(1, min(int(params.get("channels", 1)), 2))
    frames = int(duration * sample_rate)
    recording = sd.rec(
        frames,
        samplerate=sample_rate,
        channels=channels,
        dtype="int16",
        device=device,
    )
    sd.wait()
    output = io.BytesIO()
    sf.write(output, recording, sample_rate, format="WAV", subtype="PCM_16")
    return {
        "mime_type": "audio/wav",
        "name": name,
        "sample_rate": sample_rate,
        "channels": channels,
        "duration_seconds": duration,
        "data_base64": base64.b64encode(output.getvalue()).decode("ascii"),
    }
