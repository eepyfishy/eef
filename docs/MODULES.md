# Modules on an eef node

A module is an optional part of an eef node: the Python runtime (`eef.python`),
media (`eef.media`), input control (`eef.input`) and the llama.cpp server
(`eef.llamacpp`, with the graphics-card builds `eef.llamacpp-cuda`,
`eef.cuda-runtime` and `eef.llamacpp-vulkan`) today. eefn keeps what is
installed and enabled in `modules.json` beside its config; it never changes
`config.json` or any permission.

- `eefn modules list` shows each module and whether it is installed and enabled.
- `eefn modules enable|disable <id>` takes effect within seconds, without a
  restart: eefn loads or drops the module's parts while it runs and tells the
  coordinator what it offers now. Work that already runs finishes with what it
  started with, and a loaded model keeps its llama.cpp build until it loads
  again. A module whose requirement is disabled stays off (no `eef.python` means
  no Python, so no media or input plugins either). Without `modules.json`
  everything bundled runs as in 0.4.
- `eefn modules install <archive.zip> [--sha256 <hash>]` installs a module from
  a local file. Nothing is downloaded. Only the person at the PC can install;
  a request from another PC is refused. Files go to `modules/<id>/<version>/`
  beside the config.
- `eefn modules uninstall <id>` takes an installed module out and deletes its
  files, also only at that PC. It is refused while an enabled module needs it.
  Files a program still uses go as soon as it has ended. The module's settings
  and saved data stay. What came with eefn is disabled instead.

## Which archives install

An archive installs when its SHA-256 matches either the hash the owner gives
with `--sha256`, or a pin in `module-pins.json`. That file is shipped by the
eef node installer beside `eefn.exe`, lists the module archives released with
that eef version (for example `eef.python-3.11.9-module.zip`), and is covered
by the installed-file hash inventory (`files.sha256.json`) and the package
health check. A pinned archive must also contain exactly the pinned module id
and version. Modules never write to the installation folder.

What the pin protects against: a wrong, damaged or swapped archive. What it
does not protect against: code already running as the same Windows user,
which could change `module-pins.json` (or `eefn.exe`) like any other installed
file. Once release signing exists, a signed release manifest replaces this
file and is checked before any pin is trusted.

An archive without a pin that runs a program outside the sandbox also needs
the person's answer to a warning ([MODULE-SANDBOX.md](MODULE-SANDBOX.md)).
Modules this eef node does not know install the same way, except dashboards,
which are added at the coordinator.

While the bypass is on ([BYPASS.md](BYPASS.md)), an archive installs without a
hash, a pin or that answer. A module that needs the answer waits for it as
soon as the bypass is off; its files stay.

## Modules that come with the eef node

The installer brings the connect helper (`eef.connect`,
[CONNECT.md](CONNECT.md)) in `shipped-modules`, pinned like any released
module. eefn installs it on its first start, or at `eefn modules list`, and
turns it on. `shipped-modules.json` beside the config records which version a PC
was given. A newer one replaces it on an update, a module that was turned off
stays off, and one that was taken out stays out.

`node tools/add-module-to-installer.mjs <eefn-installer.exe> <module.zip> <new.exe>`
makes one installer that brings another module the same way, such as eve for a
friend who should not have to look for two files. The setup program stays the
same. With `--offer` at the end it is not installed: the Modules page and
`eefn modules available` offer it, and **Get** or `eefn modules get <id>` installs
it from the installer's copy, without a download. Once it is there, a newer eef
node updates it. It works on unsigned installers only, so sign the new one afterwards. What
the module may use here is still asked on this PC.

## Fresh installs and upgrades

A fresh eef node is core-only: its installer carries no Python runtime, so an
eef node without modules pairs, reports and runs models but starts no Python,
media or input plugins. Install the runtime with
`eefn modules install eef.python-<version>-module.zip` (released beside the
installers and pinned, so no hash is needed).

An upgrade never removes Python that an earlier eef node bundled. The installer
removes no earlier files, and in-app updates keep earlier `versions/` folders.
On its first start (or `eefn modules list`) the upgraded eef node records that
runtime in `modules.json` as the eef.python module, enabled, at the folder
where it already is; nothing is moved or copied. A record that is already
there, also a disabled one, is left as the owner set it.

## Python lookup

At start an eef node uses, in order: the `python` set in its config,
`EEF_PYTHON`, the enabled `eef.python` module under `modules/`, then the Python
bundled with it.

## Model backends

llama.cpp is the default model backend and Ollama is optional; see
MODEL-BACKENDS.md. An eef node without a bundled llama-server uses the one in
an enabled `eef.llamacpp` module (`modules/eef.llamacpp/<version>/`). An
installed graphics-card build is used in place of the bundled CPU one;
`eefn modules suggest-llama` names the one that suits the PC.

## Modules in the eef node app

The eef node app's Models page lists this PC's modules with a button to
enable or disable each and red text to uninstall it,
what the added module indexes offer with a Get button (the same as
`eefn modules get`), and the llama.cpp build in use and the one suggested for
this PC's graphics card. Only the person at this PC sees it (local API
`POST /api/commands/modules`, loopback only); changes apply within seconds.

## The modules page in the dashboard

The default dashboard shows the modules bundled with eef (the manifests above)
as a grid: a row per module, a column per PC. Pressing a square queues a
change; the review step shows the whole plan first (requirements enabled
first, dependents disabled with what they need, the permissions an enabled
module asks for). Apply sends it to each PC that allows changes from the
coordinator, and shows the `eefn modules` command to run at a PC that does
not. Module indexes (MODULE-INDEX.md) list installable modules on each eef
node with `eefn modules available`; the page does not show them yet.

Modules that add pages or blocks (MODULE-PAGES.md) are listed below with the
routes they want and the command that allows them. Their pages join the menu,
and their blocks can be added to Home under Look.

## Changing modules from the coordinator

`eef modules catalogue` (`GET /api/commands/modules/catalogue`) lists the
modules eef ships, as eefn knows them: what each needs, adds and asks for.
It reads only and changes nothing.

`eef modules plan --node <id> --enable <module> --disable <module>` asks the
eef node what it has and shows the ordered steps: requirements are enabled
first, and modules that need a disabled one are disabled before it. Each step
names its reason and the `eefn modules` command to run at that PC.

`eef modules apply ... --yes` (and `POST /api/commands/node/modules` with
`apply`) runs the steps over the eef node's session, one at a time, and logs
each as a `node.modules_step` event. If a step fails, the steps already done
are undone, newest first, and the report lists them. Changes take effect
within seconds, as locally; an eef node older than 0.5.0-alpha.16 uses them
from its next start.

Each eef node decides through its own remote-settings switch
(REMOTE-SETTINGS.md), Disabled by default: there nothing is sent, and apply
returns the local commands instead. Installing or uninstalling a module is
never done from another PC, unless that PC's owner turned on the bypass
(BYPASS.md).
