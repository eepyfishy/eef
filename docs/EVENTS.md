# Event log and stream (v0.5 development)

The coordinator keeps a bounded, durable log of lasting changes so a client can
follow them and pick up where it left off after a disconnect or a restart.

## What is logged

| Topic | When |
|---|---|
| `job.updated` | A job was written to the journal: `job_id`, `status`, `revision`, `approval_sha256` |
| `job.removed` | A finished job was removed |
| `job.changes_missed` | The coordinator could not publish some job changes; read the job list again |
| `approval.recorded` / `approval.cleared` | A job's approval changed: `job_id`, `revision`, `approval_sha256` |
| `node.connected`, `node.disconnected`, ... | Node registration and connection changes (not heartbeats) |
| `node.leaving` | A node said that it goes: `why` is `restart`, `update`, `stop`, `computer` (a restart of Windows asked through eef) or `windows` (it shuts down, restarts or signs out), `in_s` the seconds until then |
| `node.local_activity` | The person at an eef node became busy or idle (see NODE-TRUST.md) |
| `model.state*` | Model state reported by nodes (when available) |
| `update.*`, `runtime.*` | Updates and coordinator start/stop |

Job and approval events carry identity and state only, never request text or
results. Per-call events that may carry request context (`model.used`,
`task.*`) and node heartbeats (`node.updated`) are not logged. An event means a
change was written; read the job or node itself for its full current state.

The log is a separate SQLite file beside the job journal
(`<database>.events.sqlite`) and keeps the latest `events.max_count` events
(default 10000). Payloads over 64 KiB are replaced by a marker with the
identity fields.

## Reading it

`GET /api/events?after_seq=N&topics=job.*,node.local_activity&limit=100`

- Returns `events` with `seq`, `topic`, `data` and `timestamp_ms`, oldest
  first, plus `oldest_seq`, `latest_seq`, `more` and `next_after`. Use
  `next_after` as the next `after_seq` (with a topic filter it can be past the
  last event returned).
- Without `after_seq` only the bounds are returned.
- With `Accept: text/event-stream` the response is a server-sent event stream:
  the backlog after `after_seq` (or `Last-Event-ID`), then new events as they
  are logged. Each event has `event: eef`, `id: <seq>` and the event as JSON in
  `data`. Without a cursor the stream starts at the latest event.
- A cursor the log no longer covers (older than `oldest_seq`, or newer than
  `latest_seq`, for example from another database) is refused with HTTP 410,
  `error_code: event_cursor_too_old` and `resync_required: true`. A stream that
  falls behind that far sends `event: resync` and ends. Read current state
  again, then follow from `latest_seq`; events are never skipped silently.

## Command

```powershell
eef events --after-seq 0 --topics job.*
```

```powershell
eef events --follow --topics job.*,approval.*
```

`--follow` prints one JSON event per line until stopped. It starts at the
latest event (or after `--after-seq`) and, after a dropped connection or a
coordinator restart, resumes after the last event it printed.

## Tests

`crates/eef/src/event_log.rs` unit tests cover resume, filters, bounds, a
refused old cursor, large payloads and reopening. `tools/test-event-stream.mjs`
(CI step "Event log and stream") runs a real coordinator with two paired eef
nodes and a reviewed request, and checks the JSON and SSE reads, resume, the
refused cursor, `eef events --follow` and the log across a restart.
