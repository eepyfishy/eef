# Footprint

The v0.5 goal is to start as light as possible and let people add to their own
network. This page records where 0.4 stands, so later work can show what it
adds. CI reports the sizes on every Windows application build and fails when
one grows past `tools/footprint-budget.json` (about 10% above 0.4.1).

## Sizes

Installer sizes are the published files. "Installed" is what setup writes
before any data: the uncompressed files in the installer's payload, read by
`node tools/report-footprint.mjs --installers DIR`.

| | 0.4.0 | 0.4.1 (test.1) |
| --- | ---: | ---: |
| `eef-installer.exe` (coordinator) | 23.1 MiB | 23.5 MiB |
| installed coordinator | 47.4 MiB, 57 files | 48.1 MiB, 58 files |
| `eefn-installer.exe` (eef node) | 109.9 MiB | 110.4 MiB |
| installed eef node | 276.4 MiB, 2313 files | 277.1 MiB, 2314 files |

0.4.1 adds `eef-tray.exe` (0.7 MiB) to each package. The applications in the
0.4.1 build: `eef.exe` 24.3 MiB, `eefn.exe` 22.6 MiB.

Most of the installed eef node is the bundled Python runtime: on the Gigabyte
its `python` folder is 211.6 MiB and `tools` 42.6 MiB of 280.4 MiB in total.
The coordinator's `python` folder is 20.7 MiB. These are the first candidates
for making the default install lighter (for example, fetching them only when
a feature that needs them is turned on).

### 0.5: core-only eef node

Since slice 3 the eef node installer carries no Python runtime: it ships as
the `eef.python` module archive beside the installers (see docs/MODULES.md),
and an upgrade keeps the Python an earlier version installed. Measured in CI
run 49537861178 (validation/v0.5/slice3-python-module):

| | 0.4.1 (test.1) | 0.5 core-only |
| --- | ---: | ---: |
| `eefn-installer.exe` (eef node) | 110.4 MiB | 29.6 MiB |
| installed eef node | 277.1 MiB | 68.7 MiB |
| `eef.python-3.11.9-module.zip` (optional) | - | 80.8 MiB |

The eef node budget was lowered to match (34 MB installer, 80 MB installed).

The connect helper comes with the eef node since test.14, packed as a module of
about 3.2 MB. Measured in CI run 51486916095: `eefn-installer.exe` 33,299,856
bytes and 76,571,465 installed, still within the budget. Once added on the first
start, the helper takes 7.8 MB more. It is a program of its own, so eef and eefn
did not grow, and it sleeps until an invite or a joined PC uses it.

### eef.exe over its budget in 0.5 test.7 (fixed by full LTO)

`eef.exe` reached 28,109,824 bytes (26.8 MiB) in CI run 49862471676
(0.5.0-alpha.7), past its 28 MB budget, after the coordinator gained node
groups and presets, the remaining owner CLI commands, owner alerts, input
control sessions and job-graph alternates. The core must not grow, so the
budget stays at 28 MB: test.7 shipped as a test build with a temporary raise.
Full LTO in the release profile (CI run 50931064946, e51cb2e) brought
`eef.exe` to 27,286,528 bytes and `eefn.exe` to 24,880,128 with no change in
behaviour. That leaves eef.exe only 0.7 MB of room: the next coordinator
features should go into modules, not the core (input control sessions belong
with the input module; node groups and owner alerts are candidates too). The installers stayed within theirs
(`eef-installer.exe` 25.8 MB, `eefn-installer.exe` 31.7 MB, `eefn.exe`
25.7 MB).

## Running (Gigabyte, 0.4.1 test.1)

Measured on 2026-12-10 on the Gigabyte (13th Gen Intel Core i5-13420H, 32 GB),
coordinator and eef node both running under the tray, one remote eef node
connected, no requests in flight. CPU is the share of one core over 60 s.

| | working set | private | idle CPU | threads |
| --- | ---: | ---: | ---: | ---: |
| `eef.exe` | 20.6 MiB | 5.0 MiB | 0.18% | 14 |
| `eefn.exe` | 23.6 MiB | 7.7 MiB | 0.16% | 16 |
| `eef-tray.exe` | 15.9 MiB | 2.5 MiB | 0.10% | 4 |

Start-up, from process start to the line in its log:

- coordinator: API listening after 47 ms.
- eef node: command API listening after 37 ms; model provider chosen after
  60 ms (it probes the local model server); authenticated to the coordinator
  after 1.4 s.

The IdeaPad has not been measured yet. 0.4.0's running figures were not taken
before the upgrade; its applications differ from 0.4.1 only by the tray.

## SQLite

`eef` and `eefn` each contain SQLite. It is built for size, and without
full-text search, R-trees, `dbstat` and `soundex`, which nothing here uses
(`Cargo.toml`, `.cargo/config.toml`). Measured on Linux on 2026-12-22 without
link-time optimization, this made each program 1.18 MB smaller. To use one of
those parts, take it out of `LIBSQLITE3_FLAGS`.

Measured in Windows CI with full link-time optimization (run 51052629436),
the SQLite change made `eef.exe` 922,112 bytes and `eefn.exe` 926,208 bytes
smaller, after node chat had taken both past their budgets.

## eef's and eefn's own code

The `eef` and `eefn` crates are built for size (`opt-level = "s"` in
`Cargo.toml`); their dependencies, such as `ring`, `rustls`, `aes-gcm`,
`hyper` and `tokio`, keep full optimization. Measured in Windows CI on
2026-12-22 (run 51054219089), this made `eef.exe` 1,195,520 bytes and
`eefn.exe` 630,272 bytes smaller. Run 51054517748 timed the native
fixtures that depend on timing (coordinator loss, chat, stored results with a
job graph, event stream, invites, principals, node output and process
lifetime) three times each against release builds with and without it: all
passed, and none was slower. `opt-level = "z"` would save about 2.3 MB more
on each, at more cost in speed, so it is not used.

### eefn.exe over its budget in 0.5 test.19 (limit now 50 MB)

`eefn.exe` reached 26,176,000 bytes in run 51780675765, 176,000 past its
budget; test.18 had already come to 25,981,440. Building 17 more dependencies
for size (command lines, settings, logs, certificates, archives, downloads)
made it larger instead: 26,475,008 bytes in run 51784476152, and `eef.exe`
27,787,776. That change was taken back, and test.19 shipped with a raise in its
own commit. Since then the dashboard is kept compressed inside `eefn.exe`,
about 168,000 bytes less.

On 2026-12-25 the owner set the hard limit of `eef.exe` and `eefn.exe` to
50 MB each. The installers may be 50 MB too, and what they install grew by the
same room (78 MB and 104 MB). The programs are far below it (27.4 and 26.2 MB
in test.19); the sections above tell of the earlier limits.

## Model backends

The eef node bundles llama-server for the default llama.cpp backend; Ollama
is never installed by eef. Moving llama-server into an opt-in module is
planned (MODEL-BACKENDS.md).

## Re-measuring

- Sizes: `node tools/report-footprint.mjs --apps DIR --installers DIR
  --budget tools/footprint-budget.json`, with the folders of a CI application
  build and its installers.
- Running figures: sample each process's working set and CPU time 60 s apart
  (for example with PowerShell `Get-Process`) while idle, and read start-up
  times from `%LOCALAPPDATA%\eef-tray\logs`.

Raise a budget only on purpose, and add the reason here.
