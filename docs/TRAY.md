# eef tray (Windows)

Since 0.4.1, each Windows package includes `eef-tray.exe`, a small windowless
program that puts one eef icon in the notification area. It starts the
installed eef coordinator and/or eef node at sign-in without a console window,
keeps them running and shows how they are doing. The command line is
unchanged: `eef.exe` and `eefn.exe` still run directly from a terminal.

## What the tray does

- **Starts the roles quietly.** It launches `eef.exe --config
  config\default_identity.yaml` and `eefn.exe --config config.json` from their
  installation folders, the same launch the earlier `.cmd` launchers used,
  with no console window. Their output goes to log files instead.
- **Shows state.** The icon color and tooltip summarize both roles:
  the o-v-o mark with a colored state badge (see Logo and animation). The menu lists each role with its current state, the reason
  for its last stop and, for the eef node, its connection state as reported by
  its own local status page (`/api/status`).
- **Restarts after a crash.** If a role exits unexpectedly, the tray records
  why and starts it again after 1, 2, 4, 8 and 16 seconds (capped at 30). A
  run that lasts a minute resets the count. After six quick failures in a row
  it stops retrying, marks the role "needs attention" with the last reason and
  shows a notification. Choose **Restart** once the cause is fixed.
- **Adopts a running role.** If the role is already running from the same
  installation (for example started by an earlier launcher or handed over by
  the updater), the tray watches that instance instead of starting a second
  one.

- **Renews itself after an update.** An update cannot replace the program of a
  tray that runs. The updated eef or eef node therefore starts the tray that
  came with it (from `versions\`), once each time it starts. That tray asks
  the running one how new it is, takes its place when it is older and watches
  the same roles, which keep running; else it ends at once. Where no tray runs,
  none appears. The same happens at sign-in, when the shortcut still starts the
  tray of the first installation.

## Menu

| Item | Effect |
| --- | --- |
| Open dashboard (per role when both are installed) | Asks the running role to open its dashboard, through the role's existing second-launch behavior |
| Pause / Resume eef node | Calls the node's existing local pause switch (`/api/network/pause`), the same as the dashboard's control |
| Restart | Stops the roles cleanly and starts them again; also clears "needs attention" |
| Open logs | Opens `%LOCALAPPDATA%\eef-tray\logs` |
| Check for updates | Calls the running role's existing update check (`/api/update/check`) and shows the answer; it installs nothing |
| Quit | Stops the roles cleanly and closes the tray |

## Stopping cleanly

The tray stops a role through its normal Ctrl+C shutdown: it sends Ctrl+C to
the role's own (hidden) console, the same as pressing Ctrl+C in a terminal.
If a role has not exited 30 seconds later, the tray ends it. A role that the
tray adopted but that has no console of its own (for example started by a
pre-0.4.1 launcher) is left running and the tray says so.

## What the tray never does

The tray only starts, stops and observes the roles through commands and
loopback status pages a person at the PC already has. It does not pair
devices, change permissions, approve requests, change settings other than the
eef node's pause switch, or install updates. It has no network listener.

## Sign-in entry and Start menu

The installers create per-user shell links that start the tray:

- `Startup\eef coordinator.lnk` / `Startup\eef node.lnk` (when "start at
  sign-in" is chosen), running `eef-tray.exe --coordinator "FOLDER"` or
  `--node "FOLDER"`.
- `Programs\eef\eef coordinator.lnk` / `eef node.lnk`, the same command.

eef never opens a browser tab by itself: not at sign-in, after setup, on
Restart or when the tray restarts a role. The dashboard opens only from the
tray's **Open dashboard** item or an explicit `eef --open-dashboard` /
`eefn --open-dashboard` command.

Only one tray runs per Windows account. When both roles are installed, the
second shortcut hands its role to the tray that is already running, so the
PC still shows a single icon.

The dashboards' "start at sign-in" switch writes the same tray shortcut when
the tray is installed beside the role and the role uses its default settings
file; otherwise it keeps the earlier `.cmd` launcher.

### Upgrading from 0.4.0 or earlier

An installer that contains the tray replaces the earlier `.cmd` launchers
(`Startup\eef Coordinator.cmd`, `Startup\eef Node.cmd` and the
`Programs\eef\*.cmd` entries). The sign-in choice is kept: if either the old
launcher or the new shortcut exists, quiet setup keeps sign-in start on. The
old launchers are moved, not deleted, to
`%LOCALAPPDATA%\eef-tray\replaced-launchers`; move one back to the Startup
folder to undo the change. Settings, node IDs and credentials are not touched.

If a role is running when you upgrade, setup asks you to quit it first; choose
**Quit** in the tray menu.

### Removing the sign-in entry

Turn off "start at sign-in" in the role's dashboard, or run the installer
again with `--no-startup`. The self-extracting installers have no uninstaller;
to remove eef by hand, choose **Quit** in the tray, delete the installation
folder and the `.lnk` files listed above.

## Logo and animation

The tray icon is the o-v-o mark (two round lenses, a short bridge off each
and a narrow v between). It is drawn at the display's small-icon size: a light
mark on a dark taskbar and a dark mark on a light one, switching when the
Windows theme changes. The state is the small colored badge in the lower right
corner (green running, amber connecting, blue paused, gray stopped, red needs
attention); the tooltip and menu spell it out.

- **Start:** the mark builds up once (the v draws from its tip, the bridges
  grow out of it, then each lens draws around), about 1.2 seconds, and then
  stays.
- **Quit:** the same animation plays in reverse to blank before the icon is
  removed. It never delays quitting by more than 1.5 seconds and is skipped
  when Windows is signing out or shutting down.

`tools/gen_logo.py` is the design source. It writes the program icon
(`eve-app.ico`, used by eef, eefn, the tray and both installers), the tray
icon pair, 512 px previews and the intro frame strips into `assets/icons`.
The tray draws the same geometry itself (`crates/tray/src/logo.rs`), so it
stays sharp at every display scale and needs no image decoder.

## Logs

`%LOCALAPPDATA%\eef-tray\logs` holds:

- `tray.log` — starts, stops, exit reasons, restarts and notices.
- `eef.log`, `eefn.log` — the roles' own output.

Each file is moved to `*.previous.log` when it grows past 8 MiB.

## Not covered yet

- Linux and macOS: `eef-tray` builds there but only prints that it is
  Windows-only. Start `eef`/`eefn` directly or with your service manager.
- The MSI packaging experiments do not include the tray yet.
