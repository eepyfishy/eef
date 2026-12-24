"""Optional Windows keyboard adapter. Enable it explicitly in the eef config."""

import importlib.util
import pathlib

CAPABILITY = "keyboard"
ACTIONS = ["type", "press", "hotkey", "key_down", "key_up"]
PARAMS_SCHEMA = {
    "text": {"type": "string", "required": False},
    "key": {"type": "string", "required": False},
    "keys": {"type": "list", "required": False},
    "interval": {"type": "number", "required": False, "min": 0, "max": 2},
}


def handle(action, params):
    if action not in ACTIONS:
        raise ValueError(f"unknown keyboard action: {action}")
    # The same keys as input.control, from the plugin beside this one.
    path = pathlib.Path(__file__).with_name("input_control.py")
    spec = importlib.util.spec_from_file_location("eef_input_control", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.handle(action, params)
