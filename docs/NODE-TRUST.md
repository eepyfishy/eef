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
  provisioned afterwards, or made with an [invite](INVITES.md), has no row, so
  that node starts **borrowed**.
- **The owner (`owner_command`)**, with `eef nodes trust`.
- **Same-PC enrollment (`same_pc_enrollment`).** Enrolling an eef node that runs
  on the coordinator's own PC records it as owner-controlled, unless the owner
  already recorded a value. If that write fails, enrollment still succeeds and
  the node stays borrowed until the owner marks it.

Nodes on the pre-0.5 shared network key keep the 0.4 behaviour (schedulable)
until the owner marks them, because anyone holding that key was already trusted
with the whole network. New installations take that key only from the
coordinator's own PC. Elsewhere, turn the shared key off (`eef credentials legacy --allow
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
(v0.5) works out at every heartbeat whether the person at that PC is busy. eef
only provides the mechanism. Who decides is the owner's choice: the built-in
detector below is the fallback, and a person or a granted client (eve, or any
other) can override it.

### The built-in detector

A PC is busy when the person's own use of it passes a limit:

| Reason | When | Default limit |
|---|---|---|
| `cpu_in_use` | programs outside eef use this much CPU (all cores) | 80% |
| `ram_in_use` | memory in use, less eef's own, reaches this share | 90% |
| `gpu_in_use` | programs outside eef use this much of one GPU engine | 60% |
| `vram_in_use` | programs outside eef hold this much dedicated memory on one GPU | 4096 MiB |
| `owner_listed_app` | a program in `apps` is running | none listed |
| `fullscreen_app` | a full-screen app, game or presentation is in front | off |

eef's own processes, and programs in `ignored_apps` (by default eef's model
servers: `ollama.exe`, `ollama app.exe`, `llama-server.exe`), never count. A
full-screen window alone (a video, a maximised browser) does not mean the person
needs the PC, so that signal is off unless the owner turns it on.

Short spikes don't count. A figure must stay at or over its limit for
`sustain_seconds` (10 s) before the PC becomes busy, and below its release level
(`release_margin_percent`, 10%, under the limit) for `release_seconds` (30 s)
before it is idle again. A figure that cannot be read counts as not busy. Disk
and network use are not measured.

So by default the PC is busy when CPU, memory, GPU or VRAM use by other programs
stays over its limit, or when a listed app runs.

### Overrides

An override marks the PC `busy` or `idle` in place of the detector, until it is
cleared, it expires (at most 7 days) or the eef node restarts. It can be set by:

- the person at that PC: `eefn busy set busy|idle [--reason TEXT]
  [--expires-in-s N]` and `eefn busy clear`, or `POST /api/commands/busy` on the
  eef node's local API. They can always see (`eefn busy show`) and clear any
  override, whoever set it;
- the owner through the coordinator: `POST /api/commands/node/busy` with
  `{"schema_version":1,"node_id":…,"command":{"set":{"mode":"busy"}}}`
  (`show`, `set`, `clear`, `limits`). Reading is always allowed; a change
  applies only where that PC allows remote management, and each one is
  journaled as `node.busy_command`;
- any client holding an execution grant for the capability `node.busy`
  (actions `set` with `{mode, reason?, expires_in_s?}`, and `clear` with `{}`).
  Nothing here is specific to eve. The grant is scoped and journaled like any
  other, and `node.busy` is in the `other` class, so it is not on the safe
  list: by default it asks. A grant can set or clear an override, never change
  the limits.

An override set to `idle` and renewed by a client replaces the detector
entirely; `busy` reports the reason `override_busy`.

### What the coordinator sees

The heartbeat carries `local_activity`
(`{"schema_version":1,"busy":true,"reasons":["cpu_in_use"]}`) and `local_usage`:
the figures above (CPU, RAM and GPU in percent, VRAM in MiB), the limits in
effect and any override. App names stay on that PC. `/api/status` shows
`local_usage` in each device's telemetry, and the dashboard draws it on the
eef node card.

Where an NVIDIA driver is installed, the heartbeat also carries `gpus`: each
card's use, VRAM used and total, temperature, power and CUDA compute
capability, the driver version, the highest CUDA version the driver supports
and an installed CUDA toolkit's version (from `CUDA_PATH`). eefn reads them
with the driver's own `nvidia-smi` at most every 4 seconds; a PC without it
sends nothing and is asked again only every 5 minutes. eef installs nothing
for this. AMD and Intel cards are not read yet. `/api/status` shows `gpus` in
each device's telemetry.

The coordinator then gives the node no new work unless the work names it,
exactly as for a borrowed node. When the node reports idle again, or
disconnects, it is schedulable again. Each change publishes the event
`node.local_activity` with the node, `busy` and `reasons`, and `eef nodes show`
lists `busy` and `busy_reasons` for each node. Being busy never blocks an action
the owner asks for; it only steers where new work is placed.

Work already running on the node keeps running; pausing, moving or resuming it
is planned for slice 2. A 0.4 eef node sends no activity and is never treated as
busy. An older coordinator does not know the new reasons and treats such a node
as idle. The coordinator's own adapters (`local`) are not checked.

### Changing the limits

`eefn busy limits --cpu 80 --ram 90 --gpu 60 --vram-mb 4096
--sustain-seconds 10 --release-seconds 30 --fullscreen false`, or the `limits`
command through the coordinator, saves them in the eef node's config and
applies them at the next sample. They can also be edited there:

```json
"local_activity": {
  "enabled": true,
  "cpu_busy_percent": 80,
  "ram_busy_percent": 90,
  "gpu_busy_percent": 60,
  "vram_busy_mb": 4096,
  "sustain_seconds": 10,
  "release_seconds": 30,
  "release_margin_percent": 10,
  "fullscreen": false,
  "apps": ["game.exe"],
  "ignored_apps": ["ollama.exe", "ollama app.exe", "llama-server.exe"]
}
```

With a limit of 0 that signal never counts, though its use is still shown;
`enabled: false` turns the detector off
(overrides still apply). App entries are program file names, matched without
regard to case. `gpu_ignored_apps`, the earlier name, is still read.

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
