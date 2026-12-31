# Troubleshooting

[User guide](../USER_GUIDE.md) | [Installation](INSTALLATION.md) |
[Using nodes](USING_NODES.md) | [Requests](REQUESTS.md)

Run the commands in `%LOCALAPPDATA%\eefn` (the node) or `%LOCALAPPDATA%\eef` (the
coordinator), with `.\` in front of the name.

## The page does not open

Look for the eef icon near the clock, also behind the small arrow. If it is not
there, start eef from the Start menu. If it says that eef needs attention, choose
**Open logs** there.

## A node shows as offline

1. Is the PC on and awake, and is its eef icon there? A node comes back by itself,
   usually within seconds.
2. Is it paused? The icon's menu shows **Resume eef node** then.
3. On that PC, `.\eefn.exe connection show` says what it tries and why it fails.
4. Is the clock of both PCs right? More than 5 minutes apart, the coordinator lets
   the node in no more. In Windows: **Settings, Time & language, Sync now**.
5. On the same PC as the coordinator: restart both. On another PC: make a
   [new invite](INSTALLATION.md#another-pc) and use that.

A different network, a VPN or a firewall rule for an older copy of eef are the
usual reasons. Windows Firewall asks about the exact program file. Whoever closes
that question blocks eef; Home then says **Windows keeps other PCs out** and how to
allow it. See [firewall](../WINDOWS-FIREWALL.md).

## An action is refused

The PC that should do it decides. Look at the **Permissions** page *there*, and
whether it says that a restart is needed. For the camera and the microphone,
Windows has its own switches under Privacy and security. What a node may do to the
network is set by its [role](../ROLES.md) in the dashboard.

## A model does not answer

- The first answer after a pause takes longer, because the model loads.
- `.\eefn.exe models show` says which model is selected and on which backend.
- `.\eefn.exe models fit` compares models with the memory and the space there is.
- While the PC is in use, for example by a game, questions wait.
- A PC that asks another one's model needs that PC to be on.

## A download fails or the disk is full

`.\eefn.exe models download-status` says how far it got and why it stopped. The
space needed is the size of the model, and a little more for a moment. Do not
delete files from eef's folder to make room; remove models you no longer need on
the **Models** page.

## Setup says that eef is in use

Setup closes a running eef by itself. If it still says so, quit eef at its icon
near the clock and try again. If setup was interrupted, run
the same installer once more for the same folder.

## A job says unknown or interrupted

eef cannot tell how it ended, for example because a PC went off in the middle. It
may have been done. Look before you start it again; eef never repeats it by
itself.

## Files are damaged

```powershell
.\eefn.exe doctor          # compares the installed files with the package
.\eefn.exe repair --check  # looks for a way to repair them
```

Running the installer again also puts back missing or damaged files and keeps
your settings.

## Your antivirus reports eef

Leave the file in quarantine. Tell us the version, the file and the name of the
detection: [what is known](../ANTIVIRUS.md).

## Tell us

[Open an issue](https://github.com/eepyfishy/eef/issues) with what you did, what
you expected, what happened, and the versions from `.\eefn.exe --version` and
`.\eef.exe --version`. `.\eefn.exe network diagnose --json` helps with connections.

Read a report before you share it. Never post an invite, `config.json`, a file
ending in `.key`, or a database: they let others into your network. eef sends no
reports by itself.
