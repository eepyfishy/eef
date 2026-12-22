# Resource groups

eef rates each eef node's hardware and sorts the PCs into three read-only
groups, `tier-high`, `tier-mid` and `tier-low`. The groups work like the
other groups eef forms (NODE-GROUPS.md): `eef notify --group tier-high` and
`eef graphs propose --alternates-group tier-high` take their members.
When eef picks a PC for work, it prefers higher tiers after locality and
link health, and before current load.

eef provides the mechanism and a default policy. A granted client such as eve
can set a PC's tier or replace the policy. The owner's choice always wins,
and clearing it returns to the automatic rating.

## What is rated

The rating uses hardware only, never current load. A PC playing a game is
busy (busy detection handles that); it is not weaker.

| Axis | From | 100 at |
| --- | --- | --- |
| `gpu` | VRAM of the largest GPU, on a log scale (4 GB ≈ 35, 8 GB ≈ 55, 12 GB ≈ 70, 24 GB ≈ 100). +5 for CUDA compute capability 8.0 or newer. Halved when the PC has no GPU backend: no CUDA driver, and no llama.cpp Vulkan build. | 24 GB |
| `memory` | RAM, on a log scale (8 GB ≈ 35, 16 GB ≈ 55, 32 GB ≈ 75, 64 GB ≈ 100) | 64 GB |
| `compute` | CPU threads × base clock, 16 threads × 3.5 GHz ≈ 100 | 56 thread-GHz |
| `network` | the coordinator's recent pings to it: median latency on a log scale (5 ms = 100, 1 s = 0), 2 points off per percent lost | ≤ 5 ms, no loss |
| `storage` | free disk space the eef node reports, 100 GB ≈ 100 | 100 GB |

Each axis is 0 to 100, or `null` when it was not measured, never 0 in its
place. NVIDIA cards are read with nvidia-smi. On Windows, eefn also reads
each graphics adapter's name and dedicated memory through DXGI, skipping
software adapters, so AMD and Intel cards are rated by their memory, with
no CUDA bonus (reason `vram_from:dxgi`). A llama.cpp build with ggml's
Vulkan backend beside llama-server counts as a GPU backend (reason
`vulkan`). Every axis comes with machine-readable `reasons`, such as
`vram_mb:6144`, `cuda:12.4`, `no_gpu_reported`, `threads:12`.

`network` and `storage` are shown but not counted in the score: they say
where a PC is and how full it is, not how capable it is.

## Score and tier

The score combines `gpu`, `memory` and `compute`, weighted 35 : 25 : 20 and
normalized (43.75 % / 31.25 % / 25 %). An axis that is `null` is left out
and the others are renormalized, and `gpu_not_measured` is added to the
reasons. With none of the three measured the score and tier are `null`.

| Tier | Score |
| --- | --- |
| `high` | 70 and over |
| `mid` | 40 to 69 |
| `low` | under 40 |

A PC changes tier only when its score passes a boundary by 5 points, so a
score near 70 does not flip between `high` and `mid`. The rating is worked
out again when the hardware an eef node reports changes (a new GPU, more
RAM), not on every heartbeat.

Weights, tier boundaries and the hysteresis are network settings
(`eef nodes rating policy <file>`).

## Who decides

Each PC's rating shows:

- `auto_score`, `auto_tier`: eef's own rating, always included;
- `tier`: the tier in effect;
- `source`: `eef`, `client` or `owner`;
- `override`: the tier a client or the owner set, and when;
- `partial` and `missing`: `true` and the score's axes (`gpu`, `memory`,
  `compute`) that were not measured, so a page can say "graphics card not
  measured".

Who made a change is never taken from the request; it is who is calling.
The coordinator's loopback API and `eef nodes rating` are the local owner.
A client such as eve sends its change through its eef node as a signed
principal submission of kind `node.rating.set`, and it counts only with an
active standing grant of class `node_rating` (STANDING-GRANTS.md) for that
PC or for every PC: `eef standing-grants add --principal <id> --class node_rating`.
A client can set or clear a tier, but cannot change a tier the owner set,
and only the owner changes the policy. Clearing an override returns that
PC to `auto_tier`.

## Commands and API

```powershell
eef nodes rating
eef nodes rating set <node-id> high
eef nodes rating clear <node-id>
eef nodes rating policy policy.json
```

`GET /api/commands/node-ratings` lists each known eef node's rating and the
policy. `POST /api/commands/node-ratings` takes one of:

- `{"set":{"node_id":…,"tier":"high"|"mid"|"low"}}`
- `{"clear":{"node_id":…}}`
- `{"policy":{"weights":{"gpu":35,"memory":25,"compute":20},"high":70,"mid":40,"hysteresis":5}}`

Changes are kept in `data/node-ratings.json`; each one is a
`node.rating_changed` event, as is each automatic tier change.

## Not yet

- A short benchmark (opt-in, off by default, about 5 seconds, never while
  the PC is busy) to replace the `compute` estimate.
- GPUs other than NVIDIA on Linux, and other GPU backends (ROCm, SYCL).
- Network over 24 hours: today it is the recent ping window.
- Storage of the models folder in particular, rather than all free space.
