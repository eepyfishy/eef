# Taking eef off a PC

Setup lists eef in Windows under Settings, Apps, Installed apps: "eef node" and,
where it is installed, "eef coordinator". Uninstall there, or start
`uninstall.exe` in the folder eef was installed in. No administrator is needed,
except to take back a Windows Firewall rule that setup once added.

Two questions:

1. **Remove it from this PC?** The program, its Start menu entry and its start at
   sign-in go. What runs from the folder is stopped first: eefn or eef is asked
   to stop, and ended after 15 seconds.
2. **Also delete its settings, models, modules and everything they remember?**
   No is the answer for Enter. With No they stay in the folder, and installing
   eef again brings the same node back. Yes cannot be undone.

Even with Yes, only files and folders whose names eef itself uses are deleted.
Any other file in the folder stays, and links that lead out of it are not
followed.

The file by which eef's programs on this PC find each other, with the network's
key in it, goes with the program both times. With Yes, what Windows noted down
for sandboxed modules goes too, and with the last eef program the tray's logs.

Without questions, for scripts:

```powershell
& "$env:LOCALAPPDATA\eefn\uninstall.exe" --quiet                 # keeps the data
& "$env:LOCALAPPDATA\eefn\uninstall.exe" --quiet --delete-data
```

It returns at once and goes on from a copy in the temporary folder; the entry in
the installed apps disappears when it is done. A node that is gone stays listed
on the coordinator as offline.

An update keeps the entry at the version that is in use. An installation from
before this existed gets one with its next update or when its installer runs.
