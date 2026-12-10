# Icons

Drop-in icon files for the Windows builds. Every file is optional: when one is
missing, the build keeps working without it (the tray then draws its round
status light on its own).

| File | Used for |
| --- | --- |
| `eve-app.ico` | Program icon of `eef.exe`, `eefn.exe`, `eef-tray.exe` and both installers (resource ID 1) |
| `eve-tray-light-on-dark.ico` | Tray logo on a dark taskbar (resource ID 101 in `eef-tray.exe`) |
| `eve-tray-dark-on-light.ico` | Tray logo on a light taskbar (resource ID 102 in `eef-tray.exe`) |

Requirements:

- 32-bit images with an alpha channel (PNG-compressed entries are fine).
- Include at least 16, 20, 24 and 32 px for the tray logos (small-icon sizes
  at 100–200 % display scaling), and 16–256 px for `eve-app.ico`.
- Keep the lower right quarter of the tray logos fairly plain: the tray draws
  its colored status badge there (green running, amber connecting, blue
  paused, gray stopped, red needs attention).

The tray picks the logo that matches the taskbar theme and switches when the
theme changes. Build scripts read these files from `shared/windows_version.rs`
(`crates/tray/build.rs` for the tray pair).
