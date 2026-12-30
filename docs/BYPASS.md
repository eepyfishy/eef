# Bypass everything

One switch on an eef node that makes it skip its own permission questions and
limits. It is off by default, covers only that PC, and is turned on only there.

```powershell
eefn bypass show
eefn bypass on
eefn bypass off
```

The eef node app has the same switch at the bottom of its Settings page. While it
is on, the settings it overrides are dark there and can't be changed. Both
use the local API: `GET /api/v1/settings/bypass`, and `PUT` with
`{"enabled": true}` or `{"enabled": false}`. Every answer is

| Field | Meaning |
|---|---|
| `enabled` | whether it is on |
| `since_ms` | since when, or null |
| `restart_needed` | always false since 0.5.0-alpha.16: the add-ons load within seconds |
| `skips` | what it skips today, as sentences to show |
| `keeps` | what stays as it is, as sentences to show |

## What it skips

- **Feature permissions.** Files in every folder, programs, applications, web
  requests, Wake-on-LAN, camera, microphone, screen, sound, speech output and
  mouse and keyboard count as allowed without a scope. Everything but the
  add-ons above changes at once, and the coordinator is told what the eef node
  now offers.
- **Modules.** An archive installs without a SHA-256 or pin and without the
  question about full access, and Python plugins run outside the sandbox
  ([MODULE-SANDBOX.md](MODULE-SANDBOX.md)). A module made for the sandbox stays
  in it. A hash that is given still has to match. A request from the coordinator counts as one made at this PC.
- **Looking and listening by modules.** A module on this PC, such as eve, may
  look at the screen, look through the camera and listen without a yes in the
  list of what modules may do ([MODULE-COMMANDS.md](MODULE-COMMANDS.md)). What
  was turned off for a module there stays off, everything else on that list
  still asks, and a module on another PC gets nothing from this.
- **Remote settings.** Changes from the coordinator apply as under Always
  ([REMOTE-SETTINGS.md](REMOTE-SETTINGS.md)).
- **Disruptive actions.** Restarting the PC, ending a program and mouse and
  keyboard control do not ask, also where they are set to Disabled
  ([OWNER-CONTROL.md](OWNER-CONTROL.md)).
- **Updates** the coordinator sends count as permitted.

## What stays

- **Who may talk to this eef node.** Pairing, TLS and credentials do not
  change. An eef node takes orders only from the coordinator it is paired
  with. If that is someone else's, its owner gets full use of this PC.
- **The coordinator's approval.** What another PC of the network asks for,
  a friend's included, still needs the network owner's approval or a standing
  grant before it reaches this PC.
- **An AI's own limit.** A principal made with `--needs-bypass` can use this PC
  only while the switch is on ([PRINCIPALS.md](PRINCIPALS.md)). The coordinator
  sees whether it is on.
- **Stop, the job journal and the change log.** Changes made because of the
  bypass are in the log as `bypass`, and so is turning it on and off (`here`).
- **Settings that would outlast it.** Permission settings, consent to remote
  management and the repair-setup policy keep following the normal mode when
  another PC asks to change them, so off really is off. Other settings another
  PC changed in the meantime stay changed.
- Size and time limits of one job, protected programs that are never ended,
  Windows' own questions, and features that need setting up first (always-on
  listening, speech to text, direct streams, interpreter sharing).

## How it is kept

The switch is `bypass.json` beside the config, not part of the config: no
settings proposal, whole-config save or restored backup carries it. A missing
or unreadable file means off. The permissions underneath are left untouched
and count again as soon as it is off; work already granted is checked against
them before it starts.

Turning it on needs a program of the same Windows account on this PC. Requests
made by eefn itself are refused, so a granted web request cannot reach it, and
a granted file write cannot create the file. A PC that already lets others run
any program has given them this much power anyway: eef cannot tell what such a
program does. When it is turned on, a notice says so on this PC's screen.
