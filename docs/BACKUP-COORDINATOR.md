# Backup coordinator

A second PC can stand in while the main coordinator is down. Design and the
reasons behind it: `docs/V0.5-COORDINATOR-FAILOVER-CHECK.md`. Built: each eef
node can be paired with a backup, an epoch fence on every eef node, a takeover
the owner starts by hand, an automatic takeover by witness majority (off by
default), handing back, and a read-only copy of the main's setup on the
backup. `tools/test-failover.mjs` runs all of it in CI with simulated PCs.

## Setup

1. The backup (for example the IdeaPad) runs its own `eef` coordinator with
   its own coordinator id. It starts empty: no job history, grants, schedules
   or trust records from the main.
2. Pair each eef node with the main, as always.
3. On the backup, make an invite: **Add a node** on its Network page, or
   `eef invites create --uses 0`. On each eef node paste it on its **Network**
   page, tick "Stay in my network and use this one only as a backup", and join.
   The command is `eefn connection join --backup`. Mark each as your own on the
   backup: `eef nodes trust --node NODE_ID --owned`.

The invite works when the eef node can reach one of the backup's addresses; the
connect helper ([CONNECT.md](CONNECT.md)) does not carry a backup yet.

Without an invite, give each eef node a credential of the backup by file. On the
backup PC:

   ```powershell
   eef credentials provision --node NODE_ID --address BACKUP_ADDRESS:51335 --json > code.json
   eef nodes trust --node NODE_ID --owned
   eef restart
   ```

   On the eef node's PC, with that private file:

   ```powershell
   eefn connection add-backup --code-file code.json
   ```

   Delete the file afterwards.

`eefn connection show` lists the backups by address and certificate
fingerprint, and `eefn connection remove-backup --fingerprint ...` removes
one. If the list is `null`, its file cannot be read: delete it and add the
backups again. An eef node has at most three
([which one goes first](#several-backups)). Their
credentials are in `backup-coordinators.json` beside the eef node's config,
never in the config or in a report. They belong to the main they were added
for: after pairing with another main they are not used. Removing a backup also
makes the eef node forget the epoch it took, so the main is accepted again.

**Removing a PC from the network has to be done on both coordinators.** A PC
that only the main has removed is refused there, moves to the backup and stays
signed in with it. A backup that keeps the main's setup (below) does the second
part by itself.

Credentials are never copied between coordinators. With the network-wide key
of 0.4 it is enough to list both addresses as endpoints, the main with the
higher priority. Such an eef node does not leave a working backup by itself,
though, so give each eef node its own credential.

## What an eef node does

- It uses the main whenever it can. Only when the main does not answer, or the
  fence refuses it, does it try the backups.
- It notices a main that closed or crashed at once, and one that cannot be reached
  any more as soon as Windows gives up on the connection, about 20 seconds. One
  that hangs while its PC still works is left after 90 seconds without a word.
- While it uses a backup it asks the main every 5 seconds whether that would
  accept it again, and returns by itself as soon as it can. That question opens
  no session: the main shows no eef node coming and going.
- Its status shows `connection.backup: true` meanwhile.
- It has a session with one coordinator at a time, so two never give the same eef
  node work at once.
- Chat belongs to the main's network. On a backup it shows as offline; what is
  written then is sent when the main is back.

## What the backup's dashboard says

While the main runs, no eef node is connected to the backup. Its dashboard then
says that it is the backup, and that roles, invites and settings of the network
are changed on the main. Making an invite there says that whoever joins with it
is not in the main's network.

## Several backups

You choose on the main: **Settings, This coordinator, Backups** lists the backups
that [keep its setup](#keep-the-mains-setup-on-the-backup), whether each may stand
in, and which goes first. Or

```powershell
eef coordinator backups
eef coordinator backups --node NODE_ID --place 1
eef coordinator backups --node NODE_ID --off
eef coordinator backups --node NODE_ID --see     # it shows what the main shows
```

with the eef node on the backup's PC. A new one may stand in and goes last. A change
reaches a backup within a minute, and it keeps that while the main is away. One that
may not stand in takes no eef node, unless you take over there by hand. The list
adds nobody: each eef node still needs its own sign-in with each backup.

With **sees what this one sees** the backup's dashboard gets a second page set,
**The main**: nodes, jobs and events as the main shows them, only to look at. It is
off until you allow it. The main answers only what its API lists as something to
see, so credentials, invites and settings that hold keys stay there, and nothing
can be changed from the backup.

When the main is gone, each eef node asks its backups for their priority and uses
the one with the highest, so all of them go to the same one. Those on the main's
list have 1000, 999 and so on, in its order. A backup that does not keep the main's
setup has a number of its own, 100 unless you change it: **Settings, This
coordinator, Backup** on that backup, or `coordinator.priority` in its settings,
then restart it. With the same number, the
one that was added first to that eef node goes first, which can differ between
nodes. So give each backup its own number.

While an eef node uses a backup, it looks every 5 seconds for one that goes first,
and moves to it. A backup that took over keeps the nodes until the main takes
charge again. Backups before this version count as 100.

## Keep the main's setup on the backup

Off until you turn it on at the backup: **Settings, This coordinator, Keep the
setup of the main coordinator**, or

```powershell
eef coordinator follow-main --on
```

Every minute the backup then copies from the main:

- the names, groups and roles, and what modules may ask for;
- which eef nodes are your own;
- which eef nodes you removed: they can no longer sign in to the backup either.

What is changed on the backup is replaced by the next copy, also what was changed
there during an outage. The copies stop while the main cannot be reached and go
on when it is back.

The eef node on the backup's PC asks for it over its own connection to the main,
so the coordinators need no key for each other. That eef node must be your own on
the main. The main answers no other one. The copy is bound to the network that
eef node was in when you turned it on. After it joined another network, nothing is
copied until you turn this on again.

Never copied: credentials, open invites, standing grants, jobs and their history,
limits and other settings of the coordinator. Schedules are not copied either:
they belong to one run of one coordinator and end when it restarts
([AUTOMATION-SCHEDULES.md](AUTOMATION-SCHEDULES.md)). A new eef node still needs an
invite from each coordinator.

## Pass nodes on to the main

The main PC may sit behind a home router while the backup can be reached. Such
a backup can pass eef nodes on to the main. Off until you turn it on at the
backup: **Settings, This coordinator, Pass nodes on to the main**, or

```powershell
eef coordinator follow-main --pass-on
eef coordinator follow-main --no-pass-on
```

It needs the main's setup kept there (above), and a way from the backup's PC to
the main that works by itself.

- An eef node that has this backup and cannot reach the main signs in to the
  backup and asks to be passed on. It is then on the main as always: jobs, chat
  and roles work, and its status shows `connection.through_backup: true`.
- The backup carries sealed bytes only. The node checks the main's certificate
  and uses its credential there inside them, so the backup can read neither, and
  it connects to nothing but the main.
- Only an eef node with a credential of the backup can ask, at most 64 at once.
  Removing the node, or turning this off, ends it within seconds.
- The node looks for a way of its own after five seconds, then less and less
  often, down to once a minute, and goes back to that one.
  When the main is really off, the backup stands in as before.

## Read-only copy of the main's setup

The backup starts empty. To have the main's setup at hand after a takeover:

```powershell
eef coordinator snapshot --out main-setup.json
```

on the main, then, after copying the file to the backup PC:

```powershell
eef coordinator keep-copy main-setup.json
```

The copy holds the main's eef node trust records, principals, standing
grants, scheduling limits and discovery grants. It never holds credentials,
keys or the network secret, and a copy that names one is refused. Nothing in
it is applied on the backup: `eef coordinator copy` (and
`GET /api/coordinator/standby-copy`) shows it so the owner can set up the same
by hand after a takeover. A newer copy replaces the older one.

## The epoch fence

- Each coordinator keeps an epoch in `data/coordinator-epoch.json`, 0 until a
  takeover. It sends its coordinator id and epoch when it accepts an eef
  node's session.
- Each eef node keeps the highest epoch it accepted in
  `coordinator-epoch.json` beside its config, written before the session is
  used. It refuses a session from a lower epoch, or from another coordinator
  at the same epoch, and then tries its next endpoint.
- Epoch 0 behaves exactly as before: a coordinator that sends no epoch (0.4)
  counts as 0, and while an eef node has only seen 0 it accepts any
  coordinator it is paired with. Nothing is recorded at 0.
- Each eef node tells the coordinator the epoch it holds when it signs in, so
  a fenced coordinator can show that another one took over.

## Takeover (main down)

On the backup PC, as its owner, press **Take over** on its dashboard (shown while a
backup that keeps the main's setup stands in), or:

```powershell
eef coordinator status
```

```powershell
eef coordinator takeover --expected-epoch 0 --yes
```

The new epoch is one above both the backup's own and the highest any eef node
reported. From then on, each eef node that connects to the backup records the
new epoch and refuses the main. Nothing is replayed: work that was in flight
on the main stays `unknown` there, and its final reports stay on the eef nodes
for an exact `recover-result` read.

The backup also tells each eef node connected to it the new epoch at once,
and each records it then. The fence otherwise works per eef node and at
session start. An eef node still
connected to a main that is actually up keeps that session; this is why the
takeover is only for a main that is down, and the command asks for `--yes`.

## Automatic takeover (off by default)

On the backup only, the owner can turn it on in the coordinator's config:

```yaml
coordinator:
  auto_takeover:
    enabled: true
    witnesses: [gigabyte-node-id, ideapad-node-id]
    delay_seconds: 60
```

The witnesses are eef nodes the owner names, each paired with the main and
with this backup. A witness uses the backup only while it cannot use the main.
It counts once that has lasted for the delay. A borrowed witness counts only while it is
connected to the backup. When a strict majority of the witnesses agrees, the backup takes
over as above, once per outage. A main that is back within the delay is not
taken over.

With two PCs a majority means both eef nodes, so the main must be down while
the Gigabyte's eef node still runs; if the whole Gigabyte is off, only one of
two agrees and the takeover stays manual. That is why manual is the default
with two PCs.

## Handback (main back)

When the main starts again, eef nodes that know the higher epoch refuse it,
and `eef coordinator status` on the main shows `superseded: true`. To hand
back, press **Take charge again** on the main's dashboard, or on the main:

```powershell
eef coordinator takeover --expected-epoch 0 --yes
```

with the epoch its status shows. Wait for `superseded: true` first, which
takes a few seconds: only then does the main know which epoch to go above.
The eef nodes notice by themselves and return to the main. Nothing has to be
restarted. The backup stands in again at the next outage, as before the takeover:
while the main holds the epoch, a backup with a lower one is used only as long as
the main cannot be. A job that runs on the backup at that
moment ends like one on a lost coordinator, so let it finish first.

## Two-PC test plan (with the owner, brief)

1. Pair both eef nodes with the Gigabyte's coordinator as the main, and add
   the IdeaPad's as the backup (Setup, above).
2. Stop the Gigabyte coordinator (only the one we started). Both eef nodes
   move to the IdeaPad coordinator within about 10 s.
3. On the IdeaPad: `eef coordinator takeover --expected-epoch 0 --yes`. Both
   connected eef nodes record epoch 1 at once.
4. Run one short job (a notice) through the IdeaPad coordinator.
5. Start the Gigabyte coordinator. Both eef nodes keep refusing it; its status
   shows `superseded`.
6. Hand back as above. Both eef nodes are on the Gigabyte at epoch 2 and
   use the IdeaPad only while the Gigabyte is away.

## Tests

`tools/test-failover.mjs` runs two real coordinators and two real eef nodes on
one PC: a short outage, a takeover by hand with a job on the main, jobs on the
backup, the old main coming back, handing back, and the automatic takeover
with its limits. `tools/test-coordinator-loss.mjs` covers what happens to a
running program when the coordinator is lost. Unit tests cover the fence rule,
the takeover arithmetic and the list of backups. It was also
done by hand with two real PCs on 2026-12-27: 1 second to the backup, a takeover,
a job there, and 5 seconds back after the handback. Not covered: a network that
fails in one direction only.
