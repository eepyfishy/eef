# Retained executor results (unreleased after alpha.6)

Granted operations now save bounded final reports/output in the existing node
grant journal **before** sending completion. This supplies independent evidence
after a lost reply or failed coordinator checkpoint, without repeating work.

```powershell
eefn requests result JOB_ID --grant-id GRANT_UUID --json
eef requests result JOB_ID --grant-id GRANT_UUID --json
eefn grants result --id GRANT_UUID --json
```

The input-node command uses its running connection and discovered local API.
eef permits only that immutable origin or its local owner, selects the retained
issuance and queries its exact executor. Local `grants result` works offline,
starts no runtime/model/listener and creates no file. No command retries work or
falls back to ordinary RPC, another executor or local adapters.

Remote `grant_result` is a distinct reserved-control query. It requires independent
credentials/pinned TLS, the current issuer equal to the original issuer, exact
executor and complete issuance digest. eef checks the full original grant,
including old session, job/task/attempt, plan, result limit and scope digest.
Session replacement permits inspection but never revives an old lease. Executors
advertise `retained_results`; missing/false advertisements deny without fallback.

Availability is `retained_final_report` (inspect terminal state/success/error),
`no_final_checkpoint` (consumed but potentially running/interrupted/uncertain), or
`legacy_metadata_only` (no saved output/success evidence). Migration never invents
results. Responses set `execution_requested`, `automatically_retried`, `reconciled`
to false. eef state/revision remains an unchanged snapshot even when node evidence
reports completion. Separate explicit journal reconciliation is available through
[recover-result](RESULT-RECOVERY.md); this read command still never reconciles.
Automatic recovery and safe remaining-step continuation are still open. Completion is
not proof of external termination, rollback, exactly-once effects or model truth.

Final reports may contain private text/results. They are stored in plaintext
beside node configuration and included in backups; keep that directory private.
This is not encrypted or tamper-proof storage. Parameters/original prompts/media
inputs are not separately copied, but output may itself contain sensitive input.
Routine receipts, job listings/status and diagnostics do not expose cached output.
Outputs are not automatically logged or added to ordinary UI/job views.

The existing `CONFIG.grant-receipts.sqlite3` migrates additively from schema 1 to 2,
retaining consumed identities/digests/states/timestamps with no fabricated report.
Owner/version/records are validated before migration. Damaged/future journals fail
closed and remain intact, never repaired/recreated. Read-only schema-1 inspection
does not migrate. Older binaries reject schema 2: stop old runtimes, keep backups
and do not downgrade/overlap runtimes sharing the journal.

Admission reserves the result limit plus bounded report/SQLite headroom before
consumption/ACK/effects. Accounting includes all unfinished reservations across
independent handles. Terminal state/report update is one FULL-synchronized SQLite
transaction; that checkpoint releases its reservation.
The checkpoint also saves a canonical SHA-256 report checksum, checked on reads
and startup. It detects changed cached bytes, not malicious-owner/node tampering
when the checksum can also be replaced; it is not a signature or attestation.
Existing configurable receipt-count/journal-byte/result bounds apply, with fewer
grants potentially fitting now that outputs consume the same budget. Dropped
accepted runtimes best-effort retain null-output uncertainty and release unfinished
reservations, never success/remote-stop evidence; process crashes and failed
writes may still leave no final checkpoint. See [recovery limits](RESULT-RECOVERY.md).
There is no unlimited cache or automatic pruning. Deleting/replacing the journal
loses replay protection.

Logical reservations/page caps are not physical free-disk guarantees; rollback
journal overhead is additional. A failed final write cannot confirm success: the
earlier consumed receipt remains uncertain without recoverable output or replay.
Oversized output is omitted with `result_too_large`, never retrieved by repeating
effects. The deadline remains `rpc_future_only`, not process-tree termination.

Guarded API contracts, with no extra retry/authority fields:

- Node local `POST /api/commands/grants/result`: `schema_version:1`,
  `expected_node_id`, `grant_id`.
- Origin node `POST /api/commands/requests/result`: `schema_version:1`,
  `expected_node_id`, `request_id`, `command:{id,grant_id}`.
- eef owner `POST /api/commands/requests/result`: `schema_version:1`,
  `expected_runtime_id`, `command:{id,grant_id}`.

Existing local-owner/cross-site guards apply. Other origins, changed issuers/scopes
and damaged reports reject. Reads use consistent SQLite snapshots and check stored
size before materializing/parsing report text. Missing evidence never proves no
effects and never authorizes inference, grant renewal or automatic recovery.

## Saved finite results on the coordinator (development; verification pending)

When the executor is offline, explicitly inspect an existing finite grant's
coordinator checkpoint:

```powershell
eefn requests stored-result JOB_ID --grant-id GRANT_UUID
eef requests stored-result JOB_ID --grant-id GRANT_UUID --json
```

This is a separate read. `requests result` continues to query the exact executor;
it does not silently substitute coordinator history. The new command requires
support in the running node and coordinator. Older implementations refuse it;
there is no legacy query or execution fallback.

The coordinator validates the original origin, issuance, approval, full grant,
task/result consistency and original result bound in one journal snapshot. Local
owners can inspect their journal; other nodes cannot read another origin's
result. It returns `source: "coordinator_job_journal"`,
`executor_ledger_verified: false` and a distinct `coordinator_stored_result`
report. It neither manufactures consumed-receipt timestamps nor independently
checks the executor's current ledger. Report checksums detect changed bytes;
they are not signatures or attestations.

`availability` is `saved_report` or `no_saved_report`. Top-level `success`
confirms the read; inspect the saved report's own state/success/error. Missing or
unknown evidence is not success or proof that no effects occurred. Reads do not
reconcile, replay, renew, migrate, contact an executor or start a model. Saved
finite failures remain failures. Continuous workloads keep their existing typed
result commands. Existing plaintext storage and local trust limits still apply.

Snapshot loading, validation and output assembly share the existing four-slot
native reader and one five-second observation. Cancelled observers retain actual
native capacity/journal ownership until work ends; no replacement work is queued.
The original journal is unchanged. This is not general scheduler or storage
responsiveness, instantaneous revocation, or a new principal/isolation guarantee.

Node and owner API adapters use `POST /api/commands/requests/stored-result` with
the same respective request identity fields and `{id, grant_id}` command as
result inspection. The authenticated submission operation is
`requests.stored_result`; existing local-owner and cross-site guards apply.
Five Rust regressions and a public-command native fixture are added; hosted
execution and matching application acceptance are pending.

## Continuous workload results (development)

Completed workloads use the same `requests result` command to read the
coordinator's persisted event summary and approved bounded analysis text. This
path works with the executor offline. It does not query a model or device.

An interrupted workload instead returns a distinct
`coordinator_workload_uncertain_result` snapshot. `success: true` confirms the
read, while `job_completed: false`, `outcome_confirmed: false` and
`coordinator_attempt_state: "unknown"` retain the job's uncertainty. A completed
node receipt alone cannot complete the coordinator job. `analysis_availability`
is `retained_snapshot`, `unavailable_or_unconfirmed`, or `not_applicable` for a
metadata-only workload. An unavailable snapshot does not prove that no analysis
or effects occurred. No node receipt is invented when the executor is unavailable.

Vision inspection uses existing authenticated original-issuer reads and fixed
page/aggregate limits. All pages must describe the same receipt, completion and
summary; checksums, full-prefix order and pending rows are validated together.
If a read cannot establish that consistency, it returns metadata with unavailable
analysis. The coordinator rechecks job/origin/grant scope after the remote wait.
Reading does not write a new checkpoint, reconcile, retry, renew a lease or start
a source/model. Already-completed checkpoint reads retain their existing format.
The interrupted-result core passes all four hosted jobs at `b16e053` in
[run 44096657632](https://github.com/eepyfishy/eef/actions/runs/44096657632).
This verifies the bounded reader, independent evidence semantics and coordinator
offline-metadata path. The positive shipping-executable vision/stop composition
and final assembly-deadline check also pass all four jobs at `2f9ad02` in
[run 44098166237](https://github.com/eepyfishy/eef/actions/runs/44098166237).
Same-node and distinct-node vision restart/reconnect, immutable result ownership
and validated readable node/owner output also pass all four jobs at `fe3a642` in
[run 44141704685](https://github.com/eepyfishy/eef/actions/runs/44141704685).
Explicit `--json` is unchanged. Lost model replies, real models/devices, broader
resources and stable release acceptance remain open.
