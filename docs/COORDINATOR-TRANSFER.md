# Moving the coordinator to another PC

Status: built, except for the question at both PCs when
handing over. `tools/test-failover.mjs` runs it with two coordinators.

```
eef coordinator takeover-key --new           # at the main; shows the key once
eef coordinator takeover-key --save FILE     # the locked copy, for a USB stick
eef coordinator become-main [--file FILE]    # at the other PC; asks for the key
eef coordinator become-main --yes            # and does it
```

It is for two cases:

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
| Names, groups, roles, trust, module permissions | The network looks the same |

Not part of it: jobs, automations, open invites, approvals, chat and its keys,
what modules remember, models.

## The locked copy

- The main keeps one file with all of that, which only the **takeover key** opens
  (HPKE, X25519). It is made again within a minute after a part changes.
- The takeover key is random (160 bits, written like the recovery key of module
  memory) and shown once, when the owner makes it. The main keeps only what it
  needs to lock new copies, not the key: a key pair, of which the takeover key is
  the private half.
- Backups that may stand in get the file with the setup they already copy. They
  cannot open it. The owner can also save it to a file, such as on a USB stick.
- Making a new key makes older copies useless only where they are replaced. The
  page says so, because a copy someone kept stays readable with the old key.

## Using the key

1. On the other PC, with an eef coordinator installed: `eef coordinator
   become-main` or **Settings, This coordinator, Use a key**, then the key. A PC
   without a copy needs the file.
2. It shows what it found before it changes anything: the network, when the copy
   was made, how many nodes.
3. It keeps its own earlier identity in `data/before-main-…`, takes the main's
   over, goes above every epoch it knows and restarts.
4. Nodes find it through the connect helper, at the address of a backup they
   already know, or on their own PC. The pinned certificate has to match at each. A
   node that knows only the old main's address needs a new invite.
5. If the old main comes back, the nodes refuse it. One of the owner's nodes tells
   it that the same coordinator is at a higher epoch elsewhere. Two helpers with
   the same key must not run at once, so it then pauses its helper, also after a
   restart, until someone takes over by hand there.

Only the person at that PC can do this. The key is never an argument of a
command, never in a log, and never sent to another node.

## Handing over

While both PCs run nobody types a key. The other PC needs a coordinator that is a
backup of this one.

1. On the main: Settings, This coordinator, **Transfer** beside the backup, or
   `eef coordinator handover --to <node>`. The offer ends after 15 minutes, and
   `--cancel` takes it back.
2. On the backup within a minute: **Take it**, or
   `eef coordinator handover --accept`.

The two coordinators swap who they are. What happens after the second yes:

- The backup makes a key for this one time and sends only its public half,
  through the eef node on its PC. The main checks that the offer was for that
  node and that coordinator, and answers with its part, locked with it.
- The backup opens and checks it against the certificate it follows, and sends
  back what it was until now, locked the same way for the main.
- The main becomes that backup and restarts. A few seconds later the other PC
  becomes the main, at a higher epoch. So there are never two.
- If an answer is lost after that point, the new main goes on. The old one steps
  aside when a node tells it of the higher epoch.

Nodes that have the backup find both by themselves. A node that does not needs
the new address, unless it comes in through the connect helper. That helper must
then be on at the new PC too, or the main refuses. Both PCs keep what they were
in `data/before-main-…`.

The backup of the main has to run the same version of eef. A takeover key goes
on working with copies the new main makes.

Handing over to someone else gives them the network, not the PCs in it: nodes that
were yours become borrowed there, and each keeps its own permissions. They cannot
be asked for more than a borrowed node can.

## Still open

- Finding it in the local network, for a node that knows only the old address.
- Jobs, automations, approvals and who joined with which invite do not move. The
  page says so before the first yes.
