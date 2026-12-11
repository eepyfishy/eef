# Multi-PC job graphs

Added in v0.5 slice 2 (validation branches `validation/v0.5/slice2-*`; not released).

A graph job is a set of parts. Each part runs on one eef node under its own
schema-1 grant. A part lists the parts it depends on, so one part can fan out
to several PCs and a later part can fan in their results. The owner approves
the whole graph once.

## Increment 1a: graph state in the job journal

- Three new tables in the coordinator's job journal: `job_graphs`,
  `graph_parts` and `graph_part_attempts`, created with `IF NOT EXISTS`.
  `durable_jobs` rows keep their 0.4 shape, so a downgraded 0.4 coordinator
  still lists its requests and does not see graph jobs.
- A graph has 1-64 parts. Part IDs are unique; each part names one eef node
  (never `local` or `*`), a capability and at most 16 dependencies. Cycles,
  unknown or repeated dependencies are refused.
- A part starts only when every part it depends on has succeeded.
- A failed attempt is retried on its own only when the part is marked
  `repeat_safe` and has attempts left (at most 3 in all). Any other failure
  fails the part. An interrupted attempt is never retried, because whether it
  took effect is not known.
- Once a part fails or is interrupted, no new part starts; parts already
  running finish, then the graph ends failed or interrupted.
- When a coordinator starts, every graph still running is marked interrupted,
  with its unfinished parts and attempts. Nothing is resumed; a new request is
  needed.

## Increment 1b: review and one owner approval

```
eef graphs show [--graph <id>] --json
eef graphs propose --graph <id> --spec @graph.json --json
eef graphs approve --graph <id> --json
eef graphs withdraw --graph <id> --json
```

`/api/commands/graphs` (GET shows recent graphs, POST takes
`{"schema_version":1,"expected_runtime_id":…,"command":{"operation":…}}`)
is a local owner command, like `eef nodes`.

- `propose` records the graph as `proposed`. Nothing runs.
- `show` lists each part with its eef node, capability, dependencies and,
  while proposed, its placement: whether the node is connected, fresh and
  advertising the capability now, and its trust. A graph names each part's
  node exactly, so a borrowed node can be used here.
- `approve` checks that every part can be placed now, then records one
  approval (an operation ID) for the whole graph and marks it `running`.
  Approving again, or approving a withdrawn graph, is refused.
- `withdraw` removes a proposed graph. An approved graph cannot be withdrawn.
- At most 500 graphs are kept. When full, the oldest finished graph makes
  room; proposed and running graphs are never dropped.
- Proposed graphs survive a coordinator restart; running ones are interrupted.

Graph example:

```json
{"parts":[
  {"part_id":"split","node_id":"device-…","capability":"system.info"},
  {"part_id":"left","node_id":"device-…","capability":"system.info","depends_on":["split"]},
  {"part_id":"right","node_id":"device-…","capability":"system.info","depends_on":["split"],
   "repeat_safe":true,"max_attempts":2},
  {"part_id":"merge","node_id":"device-…","capability":"system.info","depends_on":["left","right"]}
]}
```

Not yet: issuing per-part grants and running the parts, moving a part to
another PC, compiling a graph from a reviewed request, and the dashboard.
Those follow in the next increments.
