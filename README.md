# eef

**eve's extensible framework** connects your computers into one network and lets
you add the abilities you choose, as modules. eve, an assistant, is one of them
and the reason eef exists; eef works without her, and without any AI model.

- See all your PCs in one dashboard, and what each is doing.
- Run work on the PC that fits, within what its owner allows.
- Share a model: a PC without one can ask a PC that has one.
- Invite people and give them roles, much like in Discord.
- Chat between PCs, notices where you want them, automations.

What may be done on a PC is decided on that PC. Almost everything is off until
its owner turns it on, and the dashboards open only on the PC itself.

**[Install it](docs/user/INSTALLATION.md)** | [User guide](docs/USER_GUIDE.md) |
[Troubleshooting](docs/user/TROUBLESHOOTING.md)

## State

[v0.4.0](https://github.com/eepyfishy/eef/releases/tag/v0.4.0) is the latest
stable release, for Windows. This branch is v0.5, which can be tried as a
[prerelease](https://github.com/eepyfishy/eef/releases); the guides here describe
v0.5. [Status](docs/STATUS.md) lists what was tested and how.

The files are not signed yet, so Windows may warn about an unknown publisher. If
an antivirus names a threat, do not go around it:
[what is known](docs/ANTIVIRUS.md).

## What is in a release

- `eef-installer.exe`: the coordinator and its dashboard. One per network.
- `eefn-installer.exe`: the eef node, for every PC.
- `eef.python-*-module.zip`: Python for modules that need it. Optional.

No installer contains or downloads a model. Models run on llama.cpp; an Ollama
that is already there can be used too ([models](docs/NODE_MODELS.md)). Both
install for your Windows account without an administrator and can be
[uninstalled](docs/UNINSTALL.md) like any app, with your data kept if you want.

## Development

eef is written in Rust; its pages are plain JavaScript modules.
[Architecture](docs/ARCHITECTURE.md), [building](docs/BUILD.md),
[API](docs/API.md), [writing a module](docs/MODULES.md),
[security](docs/SECURITY.md).

For development, start the coordinator from PowerShell:

```powershell
$env:EEF_NODE_PSK = '<a random secret of at least 12 characters>'
.\eef.exe --config .\config\default_identity.yaml
```

The coordinator dashboard is at `http://127.0.0.1:51334/`; this PC's eef node
pages, in the same design, are at `http://127.0.0.1:51336/`. Both update in
place, so typing is never interrupted by a refresh.

## Rebuild

The storage-aware bundler downloads temporary, checksum-verified LLVM-MinGW,
official CPython, and official llama.cpp runtime packages. It runs tests,
creates the two installer executables, and removes build output afterward:

```powershell
.\tools\bundle-windows.ps1
```

It refuses to overwrite existing outputs. There is no reserved 5 GB floor;
installers and model downloads check the space needed for their payloads.
Development details are in
[`docs/BUILD.md`](docs/BUILD.md).

Update behavior is configurable as `off`, `prompt` (default), or `auto`; see
[`docs/UPDATES.md`](docs/UPDATES.md). Official packages default to this
repository's feed, and forks can replace or disable it in the dashboard.

## License

eef is MIT licensed. Bundled third-party runtimes retain their own notices.
