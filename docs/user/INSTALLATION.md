# Installation and connection

[User guide](../USER_GUIDE.md) | [Using nodes](USING_NODES.md) |
[Requests](REQUESTS.md) | [Troubleshooting](TROUBLESHOOTING.md)

You need Windows 10 or 11 with 64 bits. No administrator is needed.

## The first PC

1. Get `eef-installer.exe` and `eefn-installer.exe` from the
   [releases](https://github.com/eepyfishy/eef/releases), both from the same one.
2. Run each. Setup asks for the folder, whether eef starts when you sign in and
   whether other PCs may connect through Windows Firewall. If you want to add
   other PCs, say yes to the last one; Windows asks you to approve it.
3. Both find each other by themselves, usually within a few seconds. The
   dashboard at `http://127.0.0.1:51334` then shows your node.

The files are not signed yet, so Windows may show "Windows protected your PC".
That is about the unknown publisher. A message of your antivirus that names a
threat is something else: leave the file in quarantine and
[tell us](https://github.com/eepyfishy/eef/issues). See
[antivirus](../ANTIVIRUS.md).

## Another PC

It only needs `eefn-installer.exe`.

1. In the dashboard of the first PC open **Invites** and choose **Invite
   people**. You can say how long the invite works, for how many PCs, and which
   role they get.
2. Send the invite to that person privately. Whoever has it can join.
3. On the other PC open `http://127.0.0.1:51334`, choose **Network**, paste the
   invite and press **Join**.

The PCs may be in different homes: when they cannot reach each other directly,
the connect helper that comes with every node looks for a way
([how](../CONNECT.md)). Joining turns on no permission on the PC that joins, and
nothing runs there unless a request names it.

You can also put settings that you suggest into the
[link of an invite](../INVITES.md#settings-in-a-link).

## Afterwards

- **Name:** click it in the dashboard. An emptied name brings back the first one.
- **Permissions:** on the node's own page. Only the person at that PC sets them.
- **Models:** none is included, and none is downloaded until you choose one.
- **Modules:** everything optional is one, such as chat, Python or eve.

## Updates

eef looks for new releases and tells you. You can also let it install them by
itself, or never look: **Settings**, *New versions*. Test versions are offered
only on a PC where [dev mode](../DEV-MODE.md) is on.

For a node on another PC: **Nodes**, the node, **Look for an update**. That works
if the person there allows updates from the network.

Running a newer installer over the old one also works. Settings, models and
modules stay. If eef is running, setup closes it first and starts the new one.

## Uninstall

Windows **Settings**, **Apps**, **Installed apps**, *eef node* or *eef
coordinator*. Your settings, models and what modules such as eve remember stay
unless you say that they should go too. [More](../UNINSTALL.md).

## If setup was interrupted

Run the same installer again and choose the same folder. It puts back or
finishes what it had begun. If it says that eef is still running, quit eef at
its icon near the clock and try again. [Details](../EXE-SETUP-ROLLBACK.md).
