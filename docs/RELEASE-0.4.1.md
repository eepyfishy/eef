# v0.4.1 (draft)

Draft notes for a small follow-up to v0.4.0. Not released: publishing 0.4.1
needs the owner's approval after the hands-on test below.

## What changes

- **eef in the notification area.** Both Windows packages now include
  `eef-tray.exe`. At sign-in it starts the installed eef coordinator and/or
  eef node without a console window, shows one icon per PC with their state,
  restarts a role that crashes (with backoff, giving up with a reason after
  repeated quick failures) and offers open dashboard, pause/resume eef node,
  restart, open logs, check for updates and quit. Quit stops eef through its
  normal Ctrl+C shutdown. See [TRAY](TRAY.md).
- **Sign-in entries.** Setup writes `.lnk` shortcuts that start the tray in
  place of the earlier `Startup\*.cmd` and `Programs\eef\*.cmd` launchers. An
  upgrade keeps the sign-in choice, settings, node IDs and credentials, and
  moves the old launchers to `%LOCALAPPDATA%\eef-tray\replaced-launchers`
  instead of deleting them. The dashboards' "start at sign-in" switch writes
  the same tray shortcut.
- The command line is unchanged; `eef.exe` and `eefn.exe` still run directly.
- The tray grants nothing: no pairing, permission, approval or settings
  changes beyond the eef node's existing pause switch.

## Owner hands-on test (not yet done)

On both PCs, after installing the 0.4.1 test build over 0.4.0:

1. Sign out and back in: one eef icon appears; no console windows open.
2. Hover and open the menu: each installed role shows its state; the eef node
   shows connected once it reaches the coordinator.
3. End `eefn.exe` in Task Manager: the tray restarts it within seconds and
   `tray.log` records the exit.
4. Pause and resume the eef node from the menu; check the coordinator sees it.
5. Quit: both roles stop cleanly (the coordinator marks the node offline), and
   the icon disappears.
6. Turn "start at sign-in" off and on in a dashboard and sign in again.

## Known limits

- Windows only; on other systems start `eef`/`eefn` directly.
- A role started by a pre-0.4.1 launcher and adopted by the tray cannot be
  stopped cleanly by the tray (it has no console the tray can reach); the tray
  leaves it running and says so. Signing out and back in once after the
  upgrade avoids this.
- The self-extracting installers still have no uninstaller.
- Installers remain unsigned; automatic-update feeds stay paused and never
  install prereleases.
