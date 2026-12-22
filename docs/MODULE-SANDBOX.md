# What a module's program can do

A module that runs a program on the PC has one of two levels, which the
module's `module.json` states:

```json
{ "level": "sandboxed" }
```

| Level | What its program gets |
|---|---|
| `sandboxed` | its own folder, its settings, and what eef hands it |
| `full_access` | everything the person's own programs can do |

A module that states no level asks for full access. Dashboards run in the
dashboard and have no level, and neither do parts of eef itself (`eef.python`,
`eef.chat`). For a module that eef knows and runs itself, such as a llama.cpp
build, only a pinned archive or the person's answer counts, whatever level it
states.

## Full access

Before a module gets full access the person at that PC reads this, in red, and
types the module's name:

> **This module can do anything you can do on this PC.** It can read your
> files, use your network and control eef itself. eef can't limit it. Install
> it only if you trust the person who made it.

```powershell
eefn modules install someone.tool.zip --sha256 <hash>
eefn modules allow someone.tool
eefn modules disallow someone.tool
```

- Only the person at that PC answers. A request from another PC is refused,
  and so is one that eefn makes itself. A script adds `--full-access <name>`.
- Until then nothing is installed. When an update of a sandboxed module wants
  full access, the installed version keeps running.
- Later versions of a module with full access don't ask again. One that goes
  back to `sandboxed` gives it up.
- Archives pinned by the eef node's installer don't ask.
- The answers are in `module-access.json` beside the config, not in the
  config, so no settings change from another PC carries one.

### For apps

`POST /api/commands/modules` takes the same actions as `eefn modules`. When
one needs full access first, nothing changes and the answer is

```json
{
  "success": false,
  "applied": false,
  "needs_full_access": {
    "name": "someone.tool",
    "version": "1.0.0",
    "description": "...",
    "warning": "This module can do anything ...",
    "type_to_continue": "someone.tool"
  }
}
```

Show `warning` as it is, in red, let the person type the name, and send the
same action again with `"full_access"` set to what they typed: `install`,
`get`, or `{"allow": {"module": "someone.tool", "full_access": "someone.tool"}}`.
Each module in a list has `level` (`sandboxed`, `full_access` or null) and
`needs_full_access`, which is true for one that is installed and waits for
this answer. Mark `full_access` in red there too.

## The sandbox

Each sandboxed module runs as an identity of its own (a Windows AppContainer)
that has none of the person's rights:

- **Files.** It reads its own module folder and settings, and changes only
  `module-data/<id>/files/`. Other files, other modules' included, are closed,
  apart from the parts of Windows every program needs. Windows also keeps a
  small folder and registry branch for each identity, which go when the
  module's data is removed.
- **Network.** None: not the internet, not the home network, not this PC's
  own ports. So it cannot offer a coordinator endpoint either.
- **Programs.** It cannot start others, and cannot open eefn or the person's
  programs.
- **Screen.** It starts on an empty desktop of its own.
- **Environment.** It gets only the few variables Windows programs need, and
  the module ones.

It stops together with eefn and counts against the same limits as other
helpers. If the sandbox cannot be set up the program does not run; it is never
started without it. Other systems than Windows have no sandbox yet, so
sandboxed modules do not run there.

### What programs notice

The sandbox also closes Windows' own settings, the person's included. Some
programs need those to start: one that opens a network socket, or that loads a
library with an embedded manifest, stops at once. A module like that has to ask
for full access.

### What it does not stop

- What the person hands the module: its settings, and what a job sends a
  plugin.
- Using processor time, memory and disk space in its own folder.
- A mistake in Windows itself.

## Python plugins

Plugins listed under `python_plugins` in the settings run in the sandbox as
well: a plugin reads its own file and Python, and changes only the folder it
starts in, `module-data/plugin.<...>/files/`. One that needs more, such as a
camera, several files or other programs, gets full access by its file name:

```powershell
eefn modules allow C:\plugins\sensor.py
```

Python itself needs Windows' settings to load. eef lets it read them while it
starts and closes them before any of the plugin's code runs. For a plugin that
means:

- Packages it imports are loaded beforehand, wherever in the file the `import`
  is. A native package loaded by a name put together at run time fails.
- One event loop works, `asyncio.run` included. A second one in the same call
  fails, and so does any other socket.

Full access counts for the file as it is now; a changed file goes back to the
sandbox. It takes effect at the next start of the eef node. The plugins that
come with eef (media and input) are part of eef and run as before. On other
systems than Windows plugins run without a sandbox.

## With the bypass on

The question is skipped, unknown modules run, and plugins run with full access
([BYPASS.md](BYPASS.md)). A module that says it is sandboxed stays in the
sandbox, because it was made to work there. When the bypass is turned off,
modules that got full access that way stop and wait for the person's answer.
