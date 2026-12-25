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
- A module can ask for a graph too ([MODULE-LINK.md](MODULE-LINK.md)); `asked`
  then says which one, on which node and why. The report of a proposed graph has
  every part's `params`.
- At most 500 graphs are kept. When full, the oldest finished graph makes
  room; proposed and running graphs are never dropped.
- Proposed graphs survive a coordinator restart; running ones are interrupted.

Graph example:

```json
{"parts":[
  {"part_id":"split","node_id":"device-…","capability":"system.info","action":"run"},
  {"part_id":"left","node_id":"device-…","capability":"system.info","action":"run","depends_on":["split"]},
  {"part_id":"right","node_id":"device-…","capability":"system.info","action":"run","depends_on":["split"],
   "repeat_safe":true,"max_attempts":2},
  {"part_id":"merge","node_id":"device-…","capability":"system.info","action":"run","depends_on":["left","right"]}
]}
```

Each part also names its `action` and may set `resource_id`, `model_id`,
`backend`, `model_role`, `max_execution_ms` (default and at most 30000) and
`max_result_bytes` (default 64 KiB, 1 KiB to 1 MiB). `propose` refuses a
part whose grant would not be a valid eef node grant.

## Increment 1c: running an approved graph

Approving a graph starts running it on the coordinator.

- Every part whose dependencies all succeeded starts at once, so `left` and
  `right` above run at the same time on their own eef nodes.
- Each attempt gets its own schema 1 execution grant from the part's eef
  node session. All of one graph's grants carry the graph's job ID, the
  digest of the approved graph and the approval's operation ID as origin;
  each part keeps one task ID and each attempt a new grant ID and number.
- Before a grant is sent the coordinator checks that the node is still
  fresh and advertising the capability, that the part's limits fit the
  node's grant limits and that the node has scheduling capacity, then saves
  the grant ID in the journal. A part that fails these checks is marked
  `failed` with the reason (`refusal`) and no attempt is used.
- The node's confirmed grant reports settle the attempt: acceptance is
  recorded, a successful completion succeeds, a failed completion or a
  rejection fails, and the report is saved. A report that does not match
  the attempt's grant is refused.
- A failed attempt of a `repeat_safe` part with attempts left runs again
  under a new grant. An attempt with no confirmed outcome, an `unknown`
  report or a lost connection is `interrupted` and never retried, and the
  graph stops issuing new parts.
- A coordinator restart interrupts running graphs, as before.

## Increment 2a: Stop

`eef graphs stop --graph ID` stops a running graph (local owner only).

- The Stop is saved first, with its time (`stop_requested_ms`). Every part
  still waiting becomes `stopped` at once, and no part starts again, even
  one whose dependencies finish later or that would have been retried.
- Each running attempt's eef node gets one exact stop intent for that
  attempt's grant, all at the same time. The one send per attempt is
  reserved in the journal, with the Stop, before any network I/O. The eef node's stop receipt, or
  the fact that none came back, is saved with the attempt and shown in the
  command's `stop_deliveries`. An unconfirmed Stop is not sent again.
- A running attempt still ends by its eef node's report or its lease. Once
  nothing runs, the graph ends as `stopped`, or `succeeded` if every part
  had already succeeded. Each part shows how far it got.
- An attempt that the Stop was sent to and that then ends without
  succeeding is recorded as `stopped`, not `failed`, whatever the eef node
  reported, and is never retried. One that ends unknown stays `interrupted`.
- Stopping again changes nothing. A finished graph cannot be stopped.
- Core CI stops a real running part: a helper process that would run for 30
  seconds on an eef node. This source's eef nodes must confirm the stop and
  the graph must end as `stopped` within 20 seconds. In the mixed-version run
  the same check runs against released 0.4.0 eef nodes, which only need to end
  as `stopped`.
- Every attempt's full grant is saved before it is sent, so the stop intent
  names exactly the grant that was issued.

## Increment 2b: continuous parts with lease windows

A part can run continuously:

```json
{"part_id":"watch","node_id":"device-…","capability":"system.info","action":"run",
 "repeat_safe":true,"max_execution_ms":2000,
 "continuous":{"session_ms":600000,"interval_ms":1000}}
```

- The part runs as one lease window after another. Each window is a new
  schema 1 grant with its own task ID that ends after `max_execution_ms`
  (at most 30 s), so it works with 0.4 eef nodes too.
- The coordinator issues the next window only after the last one was
  confirmed as succeeded, while the graph runs and the session (at most one
  hour, from the first window) still has room for a whole window. Between
  windows it waits `interval_ms` (at most 60 s).
- That is the lease: if the coordinator stops, crashes or loses the eef node,
  no new window is issued and the work ends with its current window, at most
  30 s later. A coordinator restart interrupts the open window.
- The part succeeds when its session ends, and the parts after it start then.
  A window that fails or ends unknown ends the part with no retry.
- A continuous part must be `repeat_safe`, with `max_attempts` 1, because
  every window runs the operation again.
- Stop between windows ends the part at once. Stop during a window sends the
  window's grant its stop intent, and the part ends as `stopped` with it.
- Core CI runs a 5-second session (several windows, then the next part) and
  stops a 10-minute session after two windows.

This is coordinator-renewed windows of finite grants. The eef node session
leases for long-running media sources (`WORKLOAD-LEASES.md`) are a separate,
older mechanism and are not used by job graphs yet.

## Increment 2c: yielding to the person at the PC

eef nodes report when the person at their PC is busy: heavy GPU use by other
programs, a program the owner listed under `local_activity.apps` in the eef
node's settings, or, when the owner turns on `local_activity.fullscreen`, a
full-screen app. Job graph parts yield to
them by default.

- Before each attempt, and before each window of a continuous part, the
  coordinator checks the part's eef node. If its user is busy, the part moves
  to the first of its approved `alternates` whose user is not busy and that
  can take it now, or else it is held (`paused_ms`, `pause_reason`).
- A held part goes on as soon as the user is no longer busy. Nothing is sent
  to a busy PC while the part is held.
- A running attempt or window is never cut short for this. A continuous part
  yields at its next window, so within one window (at most 30 s).
- Alternates are listed in the graph and approved with it; a part never moves
  to an eef node the owner did not approve. A moved part stays where it moved.
  `placed_on` and `moves` show where each part is.
- `"yield_to_user": false` runs a part on its node even while the user there
  is busy. Such a part cannot have alternates.
- Stop still works while a part is held.
- `"requires_cuda": "12"` (or `"12.4"`) runs a part only on an eef node whose
  NVIDIA driver reports at least that CUDA version in its heartbeat (see
  NODE-TRUST.md). An attempt on a node with an older or unreported CUDA is
  refused, and a busy part moves only to an alternate that has it.
- Core CI makes this source's executor busy with an owner-listed program, then
  checks that a part moves to its alternate and that a part without one waits,
  sends nothing, and runs once the program exits.

Each part in `eef graphs show` (and `/api/commands/graphs`) also has a
`timeline` for drawing it over time:

- `started_ms`: when its first attempt or window started;
- `finished_ms`: when its last one finished, or `null` while one is open;
- `attempts`: `{attempt, node_id, started_ms, accepted_ms, finished_ms,
  outcome}` per attempt, oldest first;
- `windows`: the same per lease window of a continuous part (`window_no`);
- `moves`: `{from_node, to_node, at_ms, reason}` per move, where `reason` is
  `busy` today (`lost` and `manual` are reserved). Each move is recorded in
  the same journal transaction that moves the part.

The counts `attempts`, `windows` and `moves` beside it are kept as they were.

Not yet: compiling a graph from a reviewed request, and the dashboard.

## Running a model

Inference is an ordinary graph part, so it is approved, journaled and stopped
like any other work. One `llm.infer` part names the model, its backend and the
eef node, and carries a `messages` array: multi-turn input is just more
messages (`{"role":"system"|"user"|"assistant","content":…}`), so a client keeps
its own conversation and sends it each turn. `max_tokens` bounds the answer.

- `eef models run <model> "prompt"` (or `@file`) finds an eef node that
  advertises the model, proposes and approves a one-part graph, waits, and
  prints the answer. `--node` picks the eef node.
- Any client does the same through `/api/commands/graphs`: `propose`,
  `approve`, poll `show`, then `output` (`{"operation":"output","graph":…,
  "part":…}`) returns the part's latest saved report: what it returned, or its
  error code. `stop` stops it.

Time limits: a model part (`llm.infer`, `vlm.analyze`) may run for up to
10 minutes, loading the model included; every other part keeps the 30-second
grant limit, and so does a model call made for the interpreter. The PC that runs
it sets its own lower limit with `grants.max_model_duration_ms` in its
configuration; that value stays on the PC, which refuses a longer part when it
arrives. `eef models run --timeout <seconds>` (default 300, at most 600) sets
the part's limit, and Ctrl+C stops the run on its PC.

Thinking: many models think privately before they answer, which can take several
times as long as the answer. `"thinking": false` in a part's parameters asks for
the answer straight away, `true` asks the model to think; left out, the model
does what it usually does. `eef models run --thinking off` does the same. If the
owner of the PC set a thinking mode there, that setting wins.

Live output: a model part with `"live_output": true` in its parameters sends
its text to the coordinator while it is written (Ollama models; llama.cpp
answers still arrive whole). `output` on a running part returns it as
`live_text`, so a client polls `output` to show the answer as it grows.
`eef models run` asks for it and prints the text on stderr as it arrives. Live
text is a preview, at most 64 KiB, and may skip pieces on a slow link; the
part's report is the whole answer. A part that did not ask for it sends
nothing extra, and an older coordinator never receives it.

A chat or voice interface is not part of eef: that is eve's (or any other
client's) job, built on this API.
