# Module helper programs

A module can ship one helper program that eefn keeps running while the
module is installed and enabled on that PC. The core only supervises it:
what the program does is the module's own business, and it gets no
permission by running. Whether it runs in the sandbox or with full access is
in [MODULE-SANDBOX.md](MODULE-SANDBOX.md); a sandboxed helper's `{data}` and
`EEF_MODULE_DATA` are the `files` folder inside its data folder.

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
- `endpoint`: `true` if the helper may offer this eef node another way to
  its coordinator (see below). Default `false`.
- `link`: `true` if the helper talks to eefn over its own input and output
  ([MODULE-LINK.md](MODULE-LINK.md)). Only its error output goes to the log
  then. Default `false`.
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
- Its output goes to `module-data/<id>/service.log`; past 1 MB its
  text moves to `service.log.1`, also while the helper runs.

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

## Coordinator endpoints from a helper

A helper whose entry says `"endpoint": true`, such as a connection helper
that forwards a local port to the coordinator over another network, offers
it by writing `module-data/<id>/endpoint.json`:

```json
{"address": "127.0.0.1:51390"}
```

and withdraws it by removing the file. eefn reads these each time it
connects and tries them after every configured endpoint. Only ports on this
PC (loopback addresses) are accepted, and only while the module is enabled.
The connection is the same as any other: with credential connections the
coordinator's pinned identity is checked, so a helper can carry the traffic
but cannot read or change it.

## Not yet

- Helpers only for modules eefn knows (its catalogue), installed from a
  local archive with its SHA-256.
