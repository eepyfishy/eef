eef coordinator

This folder holds the eef coordinator program (eef), its settings and what it
keeps about your network. Setup made it; please do not move it.

A network has one coordinator. It works through nodes, so install the eef node
on this PC too. The other PCs only need the eef node.

Open it
  Start menu > eef > eef coordinator, or http://127.0.0.1:51334 on this PC.
  The eef icon near the clock also opens it and quits it.

Add another PC
  Install the eef node there. Here, open Invites, make an invite and paste it on
  that PC. An invite is secret: whoever has it can join.

Who may do what
  Roles say what a node may do to the network. What may be done on a PC is
  decided on that PC.

Take it off again
  Windows Settings > Apps > Installed apps > eef coordinator, or uninstall.exe
  in this folder. Your settings and the network's data stay unless you say that
  they should go too.

If something is wrong
  eef doctor         checks the installed files
  eef repair --check looks for a way to repair them
  eef --help         lists all commands
  The log is in the logs folder here.

The files are not signed yet, so Windows may warn before setup starts. If your
antivirus reports eef, do not switch it off; please tell us instead:
  https://github.com/eepyfishy/eef/issues

LICENSE holds the licence. TWO_PC_TEST.md is for testing eef on two PCs.
