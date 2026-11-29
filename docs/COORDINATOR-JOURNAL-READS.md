# Bounded coordinator evidence reads

The existing `requests receipt`, `requests result`, and `requests stop-receipt`
services now read their coordinator job through a bounded native journal worker.
This applies to the local eef owner and authenticated origin-node commands;
workload receipts use the same path. A stalled coordinator SQLite mutex no longer
runs directly on their asynchronous runtime thread.

The same `JobStore`, connection, validation, quota and exclusive file ownership
are used. This is not a new job database or request scheduler. One lazy worker
per store admits at most four reads in total, including the executing read.
Capacity stays held by the actual operation after its waiter times out or is
cancelled. A full queue refuses instead of waiting, growing, retrying or falling
back to synchronous execution. Queued reads whose waiter has gone or original
deadline has expired are discarded before querying.

Each evidence command captures one ten-second deadline before the coordinator
read. Its subsequent independently authenticated executor query shares that
deadline rather than gaining another allowance after storage delays. A result
observed after the deadline is refused, including an immediately ready late
response. Reads retain the existing origin, exact issuance and typed evidence
checks; they never reconcile coordinator state, start a source, renew a lease,
send stop intent, or repair a record. Evidence can become stale after inspection.

The idle worker owns no store or runtime. An admitted reader keeps the exact
journal alive until its actual read ends; cancelling its waiter does not unlock
or replace the database. Runtime shutdown does not join a blocked SQLite read.
The existing journal-retirement signal still waits for the connection and file
lock to be released. A query already entered can outlive its caller; the bound
limits observation, not an OS filesystem operation's duration.

Four new regressions use actual temporary journals and an explicitly held
coordinator mutex. They cover unchanged and damaged history, bounded capacity
after cancellation/timeouts with current-thread timers still progressing,
expired-before-admission refusal, idle-store retirement, and runtime shutdown
while a reader holds journal ownership. A fifth regression refuses executor
inspection before polling an expired future and rejects an immediately ready
response that crosses its original bound. Existing owner/origin/TLS receipt,
result and stop-inspection checks remain required. The foundation's checks are
included in the accepted source matrices recorded in [status](STATUS.md).
The basic-job extension below needs its own verification.

## Basic public job inspection (development)

Basic job inspection now shares this existing four-slot reader. The owner HTTP
handlers for `GET /api/jobs` and `GET /api/jobs/{id}`, and authenticated origin
commands `jobs.list`, `jobs.find`, `jobs.get` and `jobs.output`, use the same
historical service with a five-second caller deadline. It admits only those
read operations; creation, removal, pause, resume and Stop cannot enter this
callback. There is no synchronous fallback when the reader is busy or late.

The existing owner/origin filtering, output selection, redaction, validation and
JSON responses remain unchanged. An origin-looking payload field cannot replace
the context supplied by the authenticated submission handler. This adds no
principal registry, information-flow policy or module isolation guarantee.
Output inspection remains explicit; moving it to a worker does not authorize a
new recipient or a control operation.

The actual read retains capacity and journal ownership after caller cancellation.
Its result cannot acquire a new deadline or be presented after the original
deadline. Other consumers of this reader share its existing capacity; no new
thread pool, store, cache or execution authority is introduced. The direct Rust
`job_request` interface remains synchronous for existing internal callers;
mutating public job operations still need their own integration.

New regressions cover the actual public handlers under journal contention,
cancelled-reader ownership, unchanged origin filtering and explicit text output,
and rejection of controls before worker admission with zero journal writes.
Initial output fixtures were rejected by the existing fresh-job and task-origin
rules. The corrected setup supplies origin to the planner, admits a pending job
and checkpoints synthetic completion through the ordinary journal edit. All three
focused regressions pass. Frozen source `65cae5e` also passes the full local
workspace/all-target run: 1,951 tests with three ignored across 20 groups.
[All four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/45921897326)
also pass. Raw logs confirm 1,980 Windows/headless Rust tests with three ignored,
all 40 native suites and retained extra gates. Windows/dashboard passes 1,951;
both Linux jobs pass 1,879. Matching-package acceptance remains pending; deployed
packages have not been updated.

This is the read side of the coordinator journal integration. Issuance,
consumption ACKs, event/completion writes, `AttemptJournal` updates and remaining
legacy synchronous callers have independent worker contracts and acceptance
gates. This read path does not establish general journal responsiveness or
public continuous execution acceptance. No new public launch command,
continuous-source time, model limit, permission or stable-release claim follows.

## Legacy owner task history (development)

The owner-only `GET /api/tasks` handler now uses the same four-slot historical
reader and five-second observation deadline. Its existing `plans` response and
complete retained-plan serialization are unchanged. This does not create a node
submission command or widen the route's existing access boundary. Basic job
views retain their separate redaction and explicit output-selection rules.

The extended public-handler contention regression includes this task-list
handler alongside job get/list. It checks current-thread timer progress, shared
admission, capacity retention after caller cancellation, unchanged responses and
zero journal writes. Frozen source `9604ced` passes the complete unfiltered
workspace/all-target matrix in [all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/46109575905):
Windows/headless has 1,995 passing Rust tests, three ignored and all 41 native
suites; Windows/dashboard has 1,966 passing tests and both Linux jobs have 1,894.
The public-handler test is compiled in each configuration; quiet test output
reports group outcomes rather than individual test names.

This follow-up is separate from the frozen alpha.9 installation candidate at
`c179ce2`. Matching packages and physical acceptance remain pending for this
task-history change. Pause/removal integration is described below; creation,
resume and remaining internal synchronous callers still require separate work.

## Pause and removal (development)

Owner HTTP and authenticated origin-node pause/removal requests now use a
separate two-slot native history-control worker. It reuses the existing bounded
queue implementation and original journal. It cannot consume the four reader
slots or Stop's separately reserved admission. Full admission refuses without a
queued retry or a synchronous fallback. Only pause/removal can enter this
service; creation, resume and Stop retain their separate execution/control paths.

Each caller has one five-second observation deadline. The worker retains its
actual slot and original journal until its native operation ends, even if the
async caller is cancelled or times out. Origin matching and caller currency are
checked while holding that journal, before changing the retained job. A queued command
whose caller has gone or whose original deadline expired is discarded. Removal
still checks finished state and schedule/occurrence lineage; reviewed execution
still refuses pause without an acknowledgement contract. Existing view redaction
and response JSON shapes are preserved. Synchronous Rust callers keep their
original interface.

Cancellation does not undo a write already entered. A native write can finish
after its caller's observation ends; inspect the job before issuing another
command. This adds no execution dispatch, principal verification, stronger remote
stop or OS isolation guarantee.

Three new focused regressions cover origin/state rules, blocked-journal timer
progress, caller cancellation, expired queued deletion, retained capacity,
independent Stop/read admission, and rejection of execution operations. The
public-handler contention regression also exercises pause/removal alongside
historical reads, cancels those controls before releasing the journal, and checks
unchanged job state with zero writes.

Frozen source `3877f46` passes [all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46167808003).
Windows/headless passes 1,998 Rust tests and all 41 native suites;
Windows/dashboard passes 1,969 and both Linux configurations pass 1,897, each
with three ignored tests across 20 groups. The first source failed compilation
because an existing ignored timer-profiling fixture omitted the new queue field.
The corrected source adds that field without removing a test or weakening a gate;
the failed run remains retained separately.

Matching packages and physical acceptance are pending. This increment is not in
the published alpha.9 installers. Creation, resume and other synchronous callers
still require their own integration; this is not general journal responsiveness.

## Origin draft inspection (development)

The authenticated `requests.draft_get` path now shares the existing four-slot
historical reader and a five-second observation deadline. The reader invokes
only the fixed inspection operation. It preserves the original payload/schema
checks, origin ownership, retained draft/context and response shape. Inspection
does not require a currently available executor, interpreter or browser.

This introduces no queue, store, model call or execution authority. Actual
native work retains its slot and journal after caller cancellation. Abandoned
queued reads are discarded, full capacity refuses without retry or synchronous
fallback, and late results cannot be presented as timely evidence. Other users
of the historical reader share its existing capacity.

Three regressions compare the exact inspection response and unchanged journal,
deny another origin, verify timers and capacity ownership under contention,
refuse expired reads, and reject injected answer/revise/resolve operations while
the journal is held. Frozen source `daf5d8a` passes
[all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46232875902):
Windows/headless has 2,006 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,977 and both Linux jobs have 1,905, each with three
ignored tests across 20 groups. Complete raw logs, exact native dispatch and
retained extra gates are audited. This source includes raw-input persistence;
the earlier camera failure below remains unexplained. Matching packages and
physical acceptance are separate. This frozen inspection checkpoint predates
the separate review-writer increment below. Other synchronous journal callers
still need separate integration. This is not a
claim of general command responsiveness or new principal isolation.

## Origin review writes (development)

Authenticated `requests.open`, `requests.draft_answer`, `requests.draft_revise`
and `requests.draft_resolve` now share a separate two-slot native review writer
on the original journal. Its strict operation list excludes inspection, planning,
approval and execution. Existing payload limits, immutable origin/area snapshots,
opening deduplication, answer/proposal receipts, expected revisions, capability
vocabulary checks and source-bound resolution evidence remain in force. Neither
a model nor an available executor is required to save an answer.

The original five-second observation window includes vocabulary discovery for
new or revised proposals. Full capacity refuses without retry or synchronous
fallback. Cancelled/expired queued work is discarded; a native operation already
waiting for storage retains its actual slot and journal. After acquiring the
journal, opening checks caller currency and shutdown state during admission and
before insertion. Edits check them before reading, before returning an unchanged
receipt and immediately before the final update. The short engine admission
check never waits on the opposite lock order or holds its mutex over disk I/O.

A write already entered can still finish after observation or shutdown. Inspect
the original draft or `jobs.find` receipt before another command. This is bounded
observation, not cancellable SQLite, atomic shutdown with an entered write,
principal verification, execution authority or general journal responsiveness.
The worker reserves no reader, input, history-control or Stop admission slots.
It starts lazily and owns no journal when idle.

Five regressions cover opening through answers/resolution/revision without an
executor, exact receipt reuse, origin denial and unchanged authority; contention
and expired/cancelled work across all four operations; responsive shutdown for
opening and editing; operation/payload/expiry refusal before worker creation;
and the final write/unchanged-receipt currency fence with zero durable changes.
Frozen source `e3a356c` passes
[all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46234967581):
Windows/headless has 2,011 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,982 and both Linux jobs have 1,910, each with three
ignored tests across 20 groups. Complete raw logs, native dispatch and extra
gates are audited. The combined candidate with the separate startup-provider
fix requires its own full acceptance. This source result is not matching
application/package or physical acceptance. Other synchronous callers, including planning,
approval and interpreter transitions, still need separate integration. Published
alpha.9, installed profiles and update feeds are unchanged.

## Raw input persistence (development)

The authenticated `requests.intent` submission now saves raw input through a
separate two-slot native admission worker. It preserves the original job store,
owner quotas, origin/operation deduplication, saved origin/area snapshot, source
digest and response schema. This stage records input only; it does not interpret
text, discover a model, create a proposal, approve work or dispatch execution.

The five-second observation deadline is captured before input construction.
Full capacity refuses without retry or synchronous fallback. A cancelled caller
does not release an actual native operation's slot or journal ownership. Abandoned
queued inputs are discarded. After obtaining the journal, the operation checks
currency and closing state before reads and immediately before its first write,
without holding the engine's admission mutex over disk I/O. A busy admission
mutex refuses instead of waiting under the opposite lock order. Shutdown can
close admission while storage is blocked. Stop, history-control and historical
read admission remain separate.

A write already entered may finish after observation or shutdown; it retains
the original journal until it ends. Inspect the original operation with
`jobs.find` before another submission. The saved raw input still provides no
execution authority. There is no new principal, isolation or strong Stop claim.

Four regressions cover native receipt reuse and immutable origin snapshots,
conflicting receipts, independent origins, cancellation/expired queued work,
capacity retention, timer progress, shutdown during contention, invalid/expired
input refusal and a final pre-write currency fence with zero writes. Successor
source `13d52ca` passes [all four configurations](https://github.com/eepyfishy/eef/actions/runs/46231477069):
Windows/headless has 2,003 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,974 and each Linux job has 1,902, with three ignored
tests across 20 groups. The complete source and native/extra gates are audited.
The combined `daf5d8a` inspection source is independently accepted above.

Earlier source `70b7531` passes both Linux configurations
(1,902 tests each) and Windows/dashboard (1,974 tests), with three ignored tests
in each completed configuration. Windows/headless fails an existing native
continuous-camera test: five events are retained, followed by an interrupted
coordinator record. All four new raw-input regressions pass, but this does not
override the failed full matrix. The cause is unproven. Failure-only fixture
diagnostics now also inspect the original receipt and markers after interruption
and enable the existing driver warning target. Deadlines, required completion
evidence, event counts and no-retry rules are unchanged. The unused synchronous
raw-input setup helpers are restricted to unit-test builds. The passing successor
runs do not establish the earlier failure's cause. Its successful application
build remains unexecuted; it is not execution or release acceptance. Matching
successor application builds, packages and physical acceptance remain separate.

Review opening/edits are covered by the separate writer above. Compilation,
approval and other synchronous journal users remain unfinished integration work;
this is not a claim of general request responsiveness.

## Retained concrete receipt inspection (development, verification pending)

An already-compiled concrete creation receipt is historical inspection. It now
uses one validated retained source snapshot for both the existing node planning
view and job view, instead of entering planning again and rereading the store.
There is no retained cache between calls or authority cached for later dispatch.
The snapshot is historical; concurrent state changes are not promised to appear
in a response already being constructed.

Before serialization, explicit origin ownership, originating request ID,
deterministic compilation receipt, source revision one, exact concrete input and
absence of preparation must match. The existing planning-view validator confirms
the response; that serializer alone is not an authorization check. Existing
immutable original text, proposal, answers and typed source checks still apply.
A manually compiled or conflicting receipt cannot be relabelled as authoring
reuse. Fresh/uncompiled requests still enter the normal scoped compiler and
source-bound checkpoint, with separate approval and execution. No queue capacity,
deadline, schema, grant, lease, permission or dispatch rule is widened.

The motivating planning run `46266387964` / `8042483` passes all Rust groups but
fails its Windows/headless native model-metadata assertion: eight concurrent exact
creation receipts did not all correlate and report reuse. The original responses
were not retained in the job log, and there is no uploaded private fixture.
Shared four-slot historical-read admission during redundant planning lookup is
a source-traced mechanism to test, not an established explanation of that failure.
The failed full run remains failed even if a successor turns green.

Two new regressions require eight exact receipts to return unchanged inspection
while all four reader slots are occupied by unrelated callbacks without holding
SQLite; moved area metadata cannot rebind the original context. They also cover
immutable source conflicts, foreign origins and non-authoring compilation
receipts, with no source write, compilation, approval, dispatch or new read
admission. Hosted verification is pending; no old-source native reproduction of
this deterministic case is claimed. The unchanged eight-way native assertion
gains failure-only diagnostics: complete replies stay in its private fixture,
and public failure logs contain fixed error classifications and booleans without
request text, IDs, parameters or result data.

The first retained-source lookup remains synchronous and can still wait for its
journal. This change avoids redundant receipt reads; it does not establish
general authoring responsiveness, physical behavior, package or stable-release
acceptance. Other pending source increments retain separate verification.

## Owner session approval (development, verification pending)

The version-two session approval command keeps its existing owner-only entrypoint
and response schema. It uses the four-slot historical reader and two-slot native
planning checkpoint worker on the original journal. One absolute five-second
observation covers snapshot lookup, fresh grant-session/source inspection and
the final checkpoint; waits cannot renew it. The existing authenticated
before/source/after equality check remains necessary for new approval. Execution
still independently revalidates and requires a separate explicit command.

Exact retained receipt inspection uses one validated historical snapshot, with
the original issuer and exact command. It works offline after expiry or
cancellation and does not reread merely to refresh pins, renew timestamps or
claim a newer state. It is a historical view, not an execution authorization.
A concurrent identical checkpoint returns unchanged data with reuse reported;
conflicting receipts or issuers cannot replace the retained record.

Prepared approval metadata keeps its original timestamps. Under journal ownership,
the final checkpoint rechecks source identity/context, immutable review, revision,
plan digest, issuer, template and receipt, including that the original approval
validity has not elapsed. An expired prepared record is refused without renewing
its deadline. The ordinary final journal currency/closing gate also remains.
Abandoned queued work cannot write; entered SQLite work may finish after an
observer leaves, so uncertain responses require receipt inspection without replay.
No node-origin approval variant, signing authority, grant, lease, dispatch,
unbounded queue or new wire/report schema is introduced.

Five regressions cover native approval and exact concurrent reuse without renewal
or dispatch; cancelled/expired observers retaining real capacity with no later
write; invalid original approval times rejected before persistence; the actual
owner API inspecting an offline cancelled receipt while fresh offline approval
is refused; and responsive owner snapshot reads with schema/runtime refusal
before journal admission. Hosted verification is pending. Interpreter transitions,
other journal users, matching applications/packages, physical timing and the full
stable-release requirements remain separate.

## Planning snapshots and checkpoints (development, verification pending)

The private owner planning command and authenticated origin planning commands
read the existing journal through its four-slot historical reader. This includes
the origin's first saved-input lookup; the ordinary compiler still rereads and
checks current state rather than trusting client-recreated JSON. One absolute
five-second observation covers source reads, live preparation and checkpointing;
neither another lookup nor the native queue renews it. Source preparation can be
cancelled at that boundary without starting execution.

Finite compilation, continuous-source compilation and finite owner approval use
a separate lazy native checkpoint worker with two admissions. Actual native work
retains the slot and exact journal until it ends, including after caller timeout,
cancellation or runtime drop. The idle receiver owns neither the journal nor a
runtime. This queue carries prepared metadata and no issuer/lease/execution
driver. Input, review, historical controls and reserved Stop slots stay separate.

The existing edit operation rechecks currency under journal ownership, before
returning an unchanged receipt and immediately before UPDATE. A brief nonblocking
engine-admission check detects closing without holding that lock across disk
I/O or waiting for a caller that owns admission while waiting on the journal.
Source/context, revision, immutable review, plan digest, preparation evidence,
approval expiry and receipt reuse checks are preserved. Continuous compilation
still requires the original fresh disclosed source inspection; it creates no
session approval. Finite approval still checks the selected executors and their
advertised grant bounds before preparing its metadata, and dispatch is separate.

Abandoned queued work cannot make a checkpoint. Once the final check passes,
SQLite can still finish a write after observation ends; timeout/cancellation is
not rollback. Inspect the original plan and operation receipt before any new
mutation. There is no automatic retry, new wire schema or execution authority.

Six regressions cover compile/approval receipt reuse and no dispatch; blocked
compilation/approval with cancelled and expired observers and retained capacity;
responsive engine closing with queued writes refused; final currency before
changed or unchanged results; runtime drop retaining native journal ownership;
and real owner/origin planning entrypoints keeping single-thread timers and
engine closing responsive during contention. Hosted verification is pending.
Existing full command fixtures cover continuous compilation separately. Local
formatting and source checks are not a native run. Continuous-session approval,
interpreter transitions, policy/issuance and other synchronous users remain
separate. Full runtime shutdown also writes automation-timer metadata; this
increment does not establish its general responsiveness. Matching applications,
packages, physical workloads and stable release acceptance remain open.

## Raw input save uncertainty (development, verification pending)

An entered native INSERT can continue after its five-second observation ends.
The earlier implementation returned a generic submission error on timeout. Raw
input clients treat that negative reply as proof of refusal and set
`outcome_unknown: false`, even though the original write may still commit. The
earlier passing source matrices and real workflow do not cover that ordering.

The candidate adds an atomic choice immediately before the first INSERT, under
the original journal: either observation closes before entry, prohibiting any
later write, or native entry wins and remains irrevocably marked. Observation
drop/cancellation also closes the gate. There is no second store or replacement
worker. Native work still retains its actual admission slot and journal until
it ends. Ordinary origin, receipt, quota, closing and currency checks remain.

An unsuccessful or late observation after entry is a typed internal unconfirmed
outcome, not a refusal. Failure to construct a fresh persisted input's report
also remains unconfirmed. The coordinator withholds a conclusive submission
reply for these cases. This preserves legacy compatibility: existing clients
would interpret any negative submission result as a definite refusal. The raw
node command keeps its existing 15-second observation bound, reports unknown
status, preserves the operation ID and directs users to `jobs find` before any
new command. There is no new wire frame, fake saved report, automatic retry,
model call or execution permission. Timely complete saves and definite
pre-write refusals keep their original reply shapes and behavior.

Four added regressions cover a real second SQLite connection holding the write
lock while the native INSERT outlives observation, later committing exactly
once; observation closure despite a stale ordinary currency check; known versus
unconfirmed response behavior, including wrapped errors; and the actual node's
silent-reply timeout with no reconnect replay. The SQLite case uses the original
five-second busy timeout and a shorter injected observation deadline; production
deadlines are unchanged. Hosted verification is pending. This is not rollback,
cancelled physical I/O, general mutation-error classification or stable release
acceptance. Read/review, other mutations, packages and physical gates retain
their separate evidence and limits.

## Execution refusals before storage (development)

Shipping task engines require reviewed execution grants. Legacy `jobs.create`
and `jobs.resume` now check that existing boundary before parsing or reading job
history. In particular, a resume request no longer waits for SQLite just to
return `ExecutionGrantRequired`. Unknown job operations are also refused before
lookup. The production engine does not gain a legacy execution path.

The actual public-handler contention regression now holds the journal while
checking owner create/resume refusals for existing, missing and empty IDs, the
authenticated-origin engine entrypoint, and unknown operations. It checks elapsed
wall time as well as worker counters, then retains its existing bounded reads,
pause/removal cancellation and zero-write checks. Tokio timeouts alone would not
detect synchronous blocking when the inner future returns ready after the wait.

Frozen source `42e7c92` passes
[all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46192061069):
Windows/headless has 1,999 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,970 and both Linux jobs have 1,898, each with three ignored
tests across 20 groups. Matching packages and physical acceptance remain pending.
Legacy runners remain available only to existing test fixtures. This is early
rejection, not a new native writer, support for
resuming uncertain grants, or general journal responsiveness. Reviewed creation,
approval, issuance and remaining synchronous callers retain their separate gates.

## Retained job identifiers (development)

The existing node job-command contract accepts 1-128 ASCII letters, digits,
hyphens or underscores. Retained legacy jobs can use these identifiers even
though new review/draft records require compact UUIDs. The native history and
Stop adapters had reused the stricter draft validator, rejecting some job IDs
that the existing command interface and journal accepted.

These generic job controls now share the existing job-ID validator with the node
command encoder. Draft/review, grant and receipt validation keep their separate
rules. A regression inserts valid non-draft jobs, including a maximum-length ID,
then exercises public command encoding, native pause, Stop, its human-readable
acknowledgement and removal. Frozen source `a864a7e` passes
[all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46172924563):
Windows/headless has 1,999 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,970 and both Linux jobs have 1,898, each with three
ignored tests across 20 groups. The earlier source's run was cancelled when the
human-output correction was added; it is not accepted as a passing run.

This changes no serialized command fields, origin ownership rule or execution
authority. Matching application builds, packages and physical acceptance remain
separate; published alpha.9 does not contain this correction.

## Matching real command workflow (2026-11-29)

Accepted source `daf5d8a`, its [full core matrix](https://github.com/eepyfishy/eef/actions/runs/46232875902)
and [matching unpackaged applications](https://github.com/eepyfishy/eef/actions/runs/46235468602)
pass an isolated command workflow through two independently enrolled logical
nodes on one PC. The input node has no model. Both use pinned TLS, separate
credentials and explicit directional discovery, with no dashboard.

Raw input saves through the new native worker without interpretation or
execution. Exact receipt reuse retains the same record; conflicting text is
refused and inspection confirms no change. A separately supplied declarative
clarification proposal is saved and inspected through `requests.draft_get`.
Another authenticated node cannot inspect that origin's draft. These operations
leave the executor's last-workload observation empty.

A separate concrete text request remains idle through review and owner approval,
then executes exactly once on the selected model node using the existing cached
CPU GGUF/runtime. The origin retrieves completed text and the retained executor
report. Reusing the execution receipt changes neither the plan, attempt count
nor last-workload observation. After shutdown, a direct offline executor read
matches the complete retained report. Application/runtime/model inventories and
five exact-source fixture inputs remain unchanged. Only the ordinary persistent
installation ownership file is added beside the immutable application inventory.
Native child exits and the original model process's PID/creation-time exit are
independently observed; this is scoped cleanup evidence, not general strong Stop
or physical memory-release acceptance.

The first independent auditor incorrectly expected only manifest files in the
execution directory and rejected the new zero-byte `.package-use.lock`. Its
failure and original auditor remain retained. The correction permits only that
exact regular empty ownership file and still checks every immutable byte. It
rechecks the original offline result without rewriting it or repeating inference.

Old startup still probes Ollama inventory despite an explicit llama.cpp choice;
this fixture redirects those four inventory queries to its own inventory-only
endpoint. Actual generation uses real owned llama.cpp, with no shared-provider
inference, unload or stop. See the [older evidence qualification](MODEL-LIFECYCLE.md#startup-provider-probe-qualification).

No model/runtime downloads or copies, second application deployment copy,
installed-profile changes, remote-node changes, package publication or feed
changes occur. This does not validate the later review-writer/startup-fix
candidates, physical two-PC behavior, semantic interpretation, an approved
default model, automatic onboarding, remaining journal users, resource/Stop
guarantees or stable v0.4.0. The model fixture's resource limits and timing are
recorded in [the model follow-up](MODEL-LIFECYCLE.md#matching-raw-input-and-inspection-follow-up-2026-11-29).
