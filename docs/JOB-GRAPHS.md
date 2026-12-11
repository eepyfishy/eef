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

Not yet in this increment: compiling a graph from a reviewed request, the owner
approval flow, issuing per-part grants, moving a part to another PC, and the
API and CLI. Those follow in the next increments.
