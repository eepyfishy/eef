"""Tiny isolated JSON bridge used by the Rust PythonRuntime.

A plugin is a .py file defining:
  CAPABILITY = "sensor_temperature"
  ACTIONS = ["read"]
  PARAMS_SCHEMA = {...}  # optional
  def handle(action, params): ...  # may also be async
"""

import ast
import asyncio
import contextlib
import importlib
import importlib.util
import inspect
import json
import os
import pathlib
import sys
import traceback


def load(path):
    spec = importlib.util.spec_from_file_location("eef_user_plugin", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load plugin: {path}")
    module = importlib.util.module_from_spec(spec)
    with contextlib.redirect_stdout(sys.stderr):
        spec.loader.exec_module(module)
    return module


def run_awaitable(value):
    return asyncio.run(value) if inspect.isawaitable(value) else value


def close_sandbox(plugin):
    """Give up what only starting Python needed (module_sandbox.rs, `Start`).

    Two things can't be done afterwards: loading native packages, and making
    the socket an event loop needs. So the packages the plugin names are
    imported here, from Python's own folders, and the first loop is made. None
    of the plugin's code has run yet.
    """
    for node in ast.walk(ast.parse(plugin.read_bytes())):
        names = []
        if isinstance(node, ast.Import):
            names = [alias.name for alias in node.names]
        elif isinstance(node, ast.ImportFrom) and node.module and not node.level:
            names = [node.module]
        for name in names:
            # What is really missing fails again when the plugin runs.
            with contextlib.suppress(Exception), contextlib.redirect_stdout(sys.stderr):
                importlib.import_module(name)
    import ctypes

    first = [asyncio.new_event_loop()]
    make = asyncio.events.new_event_loop
    asyncio.events.new_event_loop = lambda: first.pop() if first else make()
    if not ctypes.WinDLL("advapi32").RevertToSelf():
        raise OSError("the sandbox could not be closed")


def main():
    path = pathlib.Path(sys.argv[1]).resolve()
    if os.environ.pop("EEF_SANDBOX_GIVE_UP", None):
        close_sandbox(path)
    request = json.load(sys.stdin)
    module = load(path)
    if request.get("op") == "inspect":
        data = {
            "path": str(path),
            "capability": str(getattr(module, "CAPABILITY", "")),
            "actions": list(getattr(module, "ACTIONS", ["run"])),
            "params": getattr(module, "PARAMS_SCHEMA", {}),
        }
    elif request.get("op") == "invoke":
        handler = getattr(module, "handle", None)
        if not callable(handler):
            raise RuntimeError("plugin must define handle(action, params)")
        with contextlib.redirect_stdout(sys.stderr):
            data = run_awaitable(handler(request.get("action", "run"), request.get("params", {})))
    else:
        raise RuntimeError("unknown plugin host operation")
    json.dump({"ok": True, "data": data}, sys.stdout, default=str,
              ensure_ascii=False, separators=(",", ":"))


try:
    main()
except Exception as exc:
    json.dump({"ok": False, "error": str(exc), "trace": traceback.format_exc(limit=5)},
              sys.stdout, ensure_ascii=False, separators=(",", ":"))
    raise SystemExit(1)
