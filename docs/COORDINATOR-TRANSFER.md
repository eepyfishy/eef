# Moving the coordinator to another PC

Status: design, not built. Wanted for two cases:

- **Handing over** while the main runs, as with the owner of a Discord server:
  to another PC of your own, or to someone you trust.
- **The main is lost** for good. One key makes another PC the main, without
  pairing every node again.

A [takeover](BACKUP-COORDINATOR.md) is not enough for the second: it works only
for nodes that were added to that backup before, and the backup never becomes
the main.

## What makes a coordinator the main

A node trusts a pinned certificate and signs in with its own credential. It finds
the coordinator at its known addresses, or through the connect helper by the
helper's key. So the main is whoever holds:

| Part | Why |
| --- | --- |
| Coordinator id, certificate and its key | Nodes accept no other |
| The credential of each node, and who was removed | They sign in with it |
| Epoch | The new main goes above it, so the old one is fenced off |
| Key and pairs of the connect helper | Nodes in other homes find it again without an address |
| Names, groups, roles, trust, module permissions, invites, automations | The network looks the same |

Not part of it: jobs that ran, chat and its keys, what modules remember, models.

## The locked copy

- The main keeps one file with all of that, encrypted with a random 256-bit key
  that is itself encrypted with the **takeover key**. It is made again whenever a
  part changes.
- The takeover key is random (160 bits, written like the recovery key of module
  memory) and shown once, when the owner makes it. The main keeps only what it
  needs to lock new copies, not the key: a key pair, of which the takeover key is
  the private half.
- Backups that may stand in get the file with the setup they already copy. They
  cannot open it. The owner can also save it to a file, such as on a USB stick.
- Making a new key makes older copies useless only where they are replaced. The
  page says so, because a copy someone kept stays readable with the old key.

## Using the key

1. On the other PC, with an eef coordinator installed: **Settings, This
   coordinator, Become the main**, then the key. A PC without a copy asks for the
   file.
2. It shows what it found before it changes anything: the network, when the copy
   was made, how many nodes.
3. It keeps its own earlier identity in a backup folder, takes the main's over,
   raises the epoch by one and restarts.
4. Nodes find it: through the connect helper, by an answer in the local network
   that proves the pinned certificate, or as the backup they already know.
5. If the old main comes back, the nodes refuse it. It sees a higher epoch from
   any of them, stops acting as the main and says so on its page. Two helpers with
   the same key must not run at once, so it also stops its helper.

Only the person at that PC can do this. The key is never an argument of a
command, never in a log, and never sent to another node.

## Handing over

The same, without the key: the main sends the locked copy and its key once, sealed
for the one node the owner picked, after a question at both PCs. The old main
stops first, so there are never two.

Handing over to someone else gives them the network, not the PCs in it: nodes that
were yours become borrowed there, and each keeps its own permissions. They cannot
be asked for more than a borrowed node can.

## To check before building

- A node that knows only an address: the answer in the local network must prove
  the certificate before the node sends anything.
- The old main has to refuse to start as the main when a node has told it of a
  higher epoch, also after a restart.
- Windows locks some of these files to one account. They have to be opened there
  and locked again on the new PC.
- `tools/test-failover.mjs` gets both cases, with the old main coming back.
