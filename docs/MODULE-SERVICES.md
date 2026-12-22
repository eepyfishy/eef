# Module helper programs

A module can ship one helper program that eefn keeps running while the
module is installed and enabled on that PC. The core only supervises it:
what the program does is the module's own business, and it gets no
permission by running.

## The manifest

```json
{
  "service": {
    "command": "bin/helper.exe",
    "args": ["--settings", "{settings}", "--data", "{data}"],
    "restart": "on-failure"
  }
}
```

- `command`: a path inside the module's folder
  (`modules/<id>/<version>/`). Paths that leave the folder, absolute paths
  and backslashes are refused, and the file must be there when it starts.
- `args`: at most 32, each at most 512 printable characters. `{settings}`
  stands for the settings file and `{data}` for the module's data folder.
- `restart`: `never`, `on-failure` (the default) or `always`.
- UI modules (dashboards, notification renderers) have no helper.

## What eefn does

- Every 5 seconds it starts the helper of each installed, enabled module
  that has one, and stops the helper of a module that was disabled.
- The helper runs with no window, in the module's data folder
  (`module-data/<id>/`), with its input closed and the environment
  variables `EEF_MODULE_ID`, `EEF_MODULE_SETTINGS` and `EEF_MODULE_DATA`.
  On Windows it runs in a job object of its own, so it and anything it
  starts stop with eefn.
- When it exits, the restart policy decides. Restarts wait 1, 2, 4, ... up
  to 60 seconds; after 5 restarts within an hour it is left stopped until
  the module is enabled again or eefn restarts.
- A change of its files, its service entry or its settings restarts it.
- Its output goes to `module-data/<id>/service.log`; past 1 MB that file
  moves to `service.log.1`.

## Settings

The person at the PC gives a helper its settings, a JSON object of at most
64 KB, such as the keys it accepts:

```powershell
eefn modules service-settings eef.example settings.json
```

They are written to `module-data/<id>/service-settings.json`, the file
`{settings}` names, and the helper restarts with them. Settings cannot be
given remotely.

## State

```powershell
eefn modules services
```

lists each helper: whether it runs, its process id, restarts in the last
hour, its last exit code, why it is stopped, and its log. The running eefn
writes this to `module-services.json` beside its config each check.

## Not yet

- Helpers only for modules eefn knows (its catalogue), installed from a
  local archive with its SHA-256.
- A node-side API for a module to add or remove its own entry in eefn's
  coordinator endpoints.
