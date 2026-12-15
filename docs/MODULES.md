# Modules on an eef node

A module is an optional part of an eef node: the Python runtime (`eef.python`),
media (`eef.media`) and input control (`eef.input`) today. eefn keeps what is
installed and enabled in `modules.json` beside its config; it never changes
`config.json` or any permission.

- `eefn modules list` shows each module and whether it is installed and enabled.
- `eefn modules enable|disable <id>` takes effect at the next start of the eef
  node. A module whose requirement is disabled stays off (no `eef.python` means
  no Python, so no media or input plugins either). Without `modules.json`
  everything bundled runs as in 0.4.
- `eefn modules install <archive.zip> [--sha256 <hash>]` installs a module from
  a local file. Nothing is downloaded. Only the person at the PC can install;
  a request from another PC is refused. Files go to `modules/<id>/<version>/`
  beside the config.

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

## Python lookup

At start an eef node uses, in order: the `python` set in its config,
`EEF_PYTHON`, the enabled `eef.python` module under `modules/`, then the Python
bundled with it.
