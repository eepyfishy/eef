# Backup coordinator (manual takeover)

Status: first increment, on `validation/v0.5/chat`. Design and the reasons
behind it: `docs/V0.5-COORDINATOR-FAILOVER-CHECK.md`. This page covers what
is built: an epoch fence on every eef node and a takeover the owner starts
by hand, an automatic takeover by witness majority (off by default), and a
read-only copy of the main's setup on the backup. A graceful handback is not
built.

## Setup

- The backup (for example the IdeaPad) runs its own `eef` coordinator with
  its own coordinator id, and the owner pairs each eef node with it like with
  the main. Credentials are never copied between coordinators.
- On each eef node, list both coordinators as endpoints, the main with the
  higher priority. An eef node tries endpoints highest first, so it is back on
  the main whenever the main answers and the fence allows it.
- The backup starts empty: no job history, grants, schedules or trust records
  from the main.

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

On the backup PC, as its owner:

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

The witnesses are eef nodes the owner names. Each eef node connects to the
highest-priority coordinator it can reach, so a witness that has stayed
connected to the backup for the delay cannot reach the main. When a strict
majority of the witnesses has, the backup takes over as above, once per
outage. With two PCs that means both eef nodes, so the main must be down
while the Gigabyte's eef node still runs; if the whole Gigabyte is off, only
one of two agrees and the takeover stays manual. That is why manual is the
default with two PCs.

## Handback (main back)

When the main starts again, eef nodes that know the higher epoch refuse it,
and `eef coordinator status` on the main shows `superseded: true`. To hand
back:

1. On the main: `eef coordinator takeover --expected-epoch <its epoch> --yes`.
   Its new epoch is above the backup's.
2. On the backup: `eef restart`. Its sessions end; each eef node tries the
   main first, accepts the higher epoch and from then on refuses the backup.

## Two-PC test plan (with the owner, brief)

1. Pair the IdeaPad's eef node and the Gigabyte's eef node with both
   coordinators; Gigabyte's coordinator has the higher priority.
2. Stop the Gigabyte coordinator (only the one we started). Both eef nodes
   move to the IdeaPad coordinator within about 10 s (epoch 0, as today).
3. On the IdeaPad: `eef coordinator takeover --expected-epoch 0 --yes`. Both
   connected eef nodes record epoch 1 at once.
4. Run one short job (a notice) through the IdeaPad coordinator.
5. Start the Gigabyte coordinator. Both eef nodes keep refusing it; its status
   shows `superseded`.
6. Hand back as above. Both eef nodes are on the Gigabyte at epoch 2 and
   refuse the IdeaPad.

The unit tests cover the fence rule and the takeover arithmetic
(`eefn::coordinator_epoch`, `eef::takeover`); the CI coordinator-loss test
covers the reconnect timing today.
