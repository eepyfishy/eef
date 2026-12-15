# Node trust: owner-controlled and borrowed nodes

Added in v0.5 (validation branch `validation/v0.5/slice1-owner-trust`; not released).

eef splits work across PCs. Some of those PCs are your own; others may be lent to
you for a while. Node trust records which is which, so that eef never moves work
onto a PC you did not mark as yours.

- **owner_controlled**: the scheduler and model routing may pick this node for
  any part of any job.
- **borrowed**: the scheduler and model routing skip this node. It runs a part
  only when the request names it exactly.

Trust is stored on the coordinator only. It is never sent to nodes, adds nothing
to node-facing grants (they stay schema 1), and grants no permission by itself.
A node still needs its usual permissions and grants to run anything.

## Commands

```
eef nodes show --json
eef nodes trust --node <node-id> --owned --json
eef nodes trust --node <node-id> --borrowed --json
```

`eef nodes trust` is a local owner command (the coordinator's command API, like
`eef credentials` and `eef scheduling`). Exactly one of `--owned` or `--borrowed`
is required. `local` and `*` are refused. A change applies at once, with no
restart. Setting the value a node already has changes nothing and adds no
history entry.

The report lists every node that has a trust row, has its own credential, or is
connected, with:

- `trust`: `owner_controlled` or `borrowed`.
- `source`: where the value comes from (see below).
- `connected`, and `schedulable` (true when the scheduler may pick the node on
  its own).
- `recent_changes`: the last 50 changes, oldest first. Each has the node, the
  `previous` recorded value (`null` when the node had no row), the new `trust`,
  the `reason` and `changed_ms`.

## Where a node's trust comes from

| source | meaning | trust |
| --- | --- | --- |
| `recorded` | a row in the trust table | as recorded |
| `credential_default` | no row; the node has its own credential | borrowed |
| `shared_key_default` | no row; no credential (pre-0.5 shared network key) | owner_controlled |
| `coordinator` | the coordinator's own adapters (`local`) | owner_controlled |

Rows are written by:

- **The upgrade step (`upgrade_migration`).** The first time a coordinator with
  node trust starts on a journal, every node that already has its own credential
  is recorded as owner-controlled. This runs once per journal. A credential
  provisioned afterwards has no row, so that node starts **borrowed**.
- **The owner (`owner_command`)**, with `eef nodes trust`.
- **Same-PC enrollment (`same_pc_enrollment`).** Enrolling an eef node that runs
  on the coordinator's own PC records it as owner-controlled, unless the owner
  already recorded a value. If that write fails, enrollment still succeeds and
  the node stays borrowed until the owner marks it.

Nodes on the pre-0.5 shared network key keep the 0.4 behaviour (schedulable)
until the owner marks them, because anyone holding that key was already trusted
with the whole network. Turn the shared key off (`eef credentials legacy --allow
false`) so that every new node pairs with its own credential and starts borrowed.

## What "names the node" means

A borrowed node serves a part only when that part's constraints contain its exact
`node_id`, or, for capability providers, its exact non-empty `node_name`. An
owner-approved executor scope, an interpreter policy's provider list or a model
tier does not count as naming. `eef models route --node <id>` names the node.

Placement is decided per part each time a provider is picked, so a job whose parts
run on several PCs is checked part by part. Nothing here assumes that a job runs on
one node or that a model runs on one node.

## Seeing the exclusion

`eef models route` shows skipped borrowed nodes in `placement_observation`:

- `borrowed_excluded_model_count` and `borrowed_excluded_node_count` appear only
  when at least one matching model on a connected borrowed node was skipped, so
  readers written for 0.4 see the same shape as before.
- `status` is `only_borrowed_nodes_match` when no model matched except on
  borrowed nodes (and no gate was full).

## When the person at a PC is busy

People don't always wait for a job to finish before starting a game. Each eef node
(v0.5) checks every heartbeat whether the person at that PC is busy:

- `gpu_in_use`: other programs use at least `gpu_busy_percent` of one GPU
  engine. eef's own processes, and programs in `gpu_ignored_apps` (by default
  eef's model servers: `ollama.exe`, `ollama app.exe`, `llama-server.exe`), don't
  count.
- `owner_listed_app`: a program in `apps` is running.
- `fullscreen_app`: a full-screen app, game or presentation is in front. Off
  by default: a full-screen window alone (a video, a maximised browser) does
  not mean the person needs the PC. Turn it on with `"fullscreen": true`.

By default only `gpu_in_use` and `owner_listed_app` count as busy.

The heartbeat carries only `local_activity`:
`{"schema_version":1,"busy":true,"reasons":["fullscreen_app"]}`. App names
and GPU figures stay on that PC. The coordinator then gives the node no new work
unless the work names it, exactly as for a borrowed node. When the node reports idle
again, or disconnects, it is schedulable again. Each change publishes the event
`node.local_activity` with the node, `busy` and `reasons`, and `eef nodes show`
lists `busy` and `busy_reasons` for each node.

Work already running on the node keeps running; pausing, moving or resuming it
is planned for slice 2. A 0.4 eef node sends no activity and is never treated as
busy. A signal that cannot be read counts as not busy. The coordinator's own
adapters (`local`) are not checked.

Each signal can be tuned or turned off in the eef node's config file (restart
the eef node to apply):

```json
"local_activity": {
  "enabled": true,
  "fullscreen": false,
  "gpu_busy_percent": 60,
  "apps": ["game.exe"],
  "gpu_ignored_apps": ["ollama.exe", "ollama app.exe", "llama-server.exe"]
}
```

`gpu_busy_percent: 0` turns the GPU signal off; `enabled: false` turns all of
them off. App entries are program file names, matched without regard to case.

## Storage

Three additive tables in the coordinator's job journal, created with
`CREATE TABLE IF NOT EXISTS`. No existing table or record changes.

- `node_trust`: one row per node (at most 1024).
- `node_trust_changes`: append-only history (at most 10000 entries). When full,
  further changes are refused and nothing is changed.
- `node_trust_migration`: one row recording when the upgrade step ran and how
  many nodes it recorded.

A test upgrades the journal schema written by the released eef 0.4.0
(`crates/eef/fixtures/journal-0.4.0.sql`) and checks that every 0.4.0 table keeps
its exact definition and rows.

## Open points

- Mixed versions are tested in CI (Windows headless, step "Mixed versions against
  the released v0.4.0"): the published v0.4.0 installers are downloaded, checked
  against their pinned SHA-256 and unpacked without installing. Then
  `tools/test-stored-results.mjs` pairs two eef nodes, runs a reviewed request and
  reads its stored result, once with this coordinator and 0.4.0 eef nodes and once
  with a 0.4.0 coordinator and this source's eef nodes.
- Whether a node on the shared key should start borrowed instead is the owner's
  choice; the current default keeps 0.4 networks working after the upgrade.

## Link quality

The coordinator pings each connected eef node every 10 seconds with the
authenticated `system.ping` control call, which 0.4 eef nodes also answer,
and keeps the last 30 results. `eef nodes show` reports them as `link`:
median round trip (`rtt_ms`), 95th percentile (`rtt_p95_ms`), jitter (mean
change between answered pings), and lost pings (a ping with no answer in
2 seconds). After three pings the link is graded:

| Grade | Lost | 95th percentile | Jitter |
| --- | --- | --- | --- |
| good | up to 5% | up to 300 ms | up to 100 ms |
| degraded | up to 20% | up to 1000 ms | up to 300 ms |
| bad | anything worse | | |

The default dashboard shows the grade on each eef node card. Placement
prefers good (and not yet graded) links over degraded ones, and degraded over
bad, after locality and before load. A bad link never refuses work: work that
names an eef node still goes to it, and work goes to a bad link when no other
eef node can do it. A disconnect starts a new window. Bandwidth is not
measured.
