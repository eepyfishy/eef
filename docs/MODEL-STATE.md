# Live model state from eef nodes (v0.5 development)

An eef node tells the coordinator about its models as they change, with
sequence numbers. Older coordinators and older eef nodes keep the plain
`models` registration they always had.

## How it is offered

The coordinator adds `"model_state_updates":{"schema_version":1}` to its
authentication reply. Only then does the eef node add a `model_state` block to
its registrations on that session:

```json
{"schema_version":1,"seq":3,"models":[
  {"backend":"llamacpp","model_id":"qwen","lifecycle":"unloading","availability":"unavailable","ownership":"owned"},
  {"backend":"ollama","model_id":"llama3","lifecycle":null,"availability":"available","ownership":"observed_not_owned"}]}
```

- It rides on the existing same-session registration refresh; no new message
  type and no new connection.
- `seq` starts at 1 on each session and increases with every snapshot. The
  coordinator ignores a snapshot that is not newer than the last one from the
  same session; a reconnect starts a new sequence.
- `lifecycle` is exact for models the eef node runs itself, including
  `unloading` and `unload_unconfirmed`, which the compatible registration folds
  into `loading` and `error`. The eef node checks every 2 seconds and sends a
  snapshot only when something changed.
- `ownership` is `owned` for llama.cpp models the eef node starts and stops,
  and `observed_not_owned` for Ollama models, which Ollama runs itself. eef
  never claims to load, stop or budget an observed model; a snapshot that marks
  an Ollama model as owned is refused.
- The gateway drops an invalid snapshot without ending the session.

## What the coordinator does

It keeps the latest snapshot per eef node (forgotten when the node disconnects)
and publishes `model.state` with `node_id`, `seq` and `models` when the state
changed. On the event-log branch, `model.state` is one of the logged topics.

## Tests

`crates/eefn/src/model_state.rs` unit tests cover the offer, sequence numbers,
ownership, stale snapshots and refused snapshots. `tools/test-model-metadata.mjs`
checks that a real eef node with a fake Ollama pushes both models as
`observed_not_owned`.
