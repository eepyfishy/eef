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
- **New o-v-o logo.** The program and installer icon, and the tray mark
  (light or dark to match the taskbar) with a small colored state badge. The
  mark builds up when the tray starts and plays back to blank on Quit.
- **No browser tabs by themselves.** Setup, sign-in, Restart and the tray's
  automatic restarts no longer open the dashboard; it opens from the tray's
  Open dashboard item or an explicit `--open-dashboard` command.
- **Quit and Restart fixed (after test.1).** On test.1 the tray itself ended
  with the Ctrl+C it sent to stop the coordinator, leaving the eef node
  running without it.
- The command line is unchanged; `eef.exe` and `eefn.exe` still run directly.
- The tray grants nothing: no pairing, permission, approval or settings
  changes beyond the eef node's existing pause switch.

## Owner hands-on test (not yet done)

On both PCs, after installing the 0.4.1 test build over 0.4.0:

1. Sign out and back in: one o-v-o icon appears and builds up; no console
   windows open. Switch Windows between light and dark mode: the mark
   follows.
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

## Turning automatic updates back on (with the stable release only)

The feeds stay paused for the test builds: `update/eef.json` and
`update/eefn.json` on `main` say `"enabled": false`, and a feed never installs
a version with a `-` suffix such as `0.4.1-test.1` (the updater reports it as
`prerelease_blocked`). After the owner approves the 0.4.1 stable release:

1. Publish the stable `v0.4.1` release with `eef-installer.exe` and
   `eefn-installer.exe` (marked latest).
2. Replace each paused feed file on `main` with the release's own installer:

   ```json
   {
     "version": "0.4.1",
     "url": "https://github.com/eepyfishy/eef/releases/download/v0.4.1/eefn-installer.exe",
     "sha256": "<64 hex characters of that exact file>",
     "size_bytes": <its size in bytes>
   }
   ```

   (`eef-installer.exe` in `update/eef.json`). Take the hash and size from
   the published asset, not from a local rebuild.
3. Check one PC with the dashboard's **Check for updates** before others pick
   it up on their schedule. To pause again, restore the `"enabled": false`
   file.
