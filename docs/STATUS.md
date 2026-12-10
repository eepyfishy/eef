# Architecture conformance status

Newest checkpoints appear first. Earlier entries retain the implementation and
verification boundaries at their own checkpoint, not claims about later code.

## Stable v0.4.0

The owner approved [v0.4.0](RELEASE-0.4.0.md) as the first stable 0.4 release on
2026-12-10, after the two-PC hardware session on matching test builds. The release
source is the development line with the 8-second reconnect cap and the hosted
installer bundling. The scope the owner moved to v0.5 or skipped is listed in the
release notes; automatic-update feeds stay paused and the installers are unsigned.

## Lost trigger launch interruption off the async worker: source verification pending

When a scheduled trigger's launch task was lost (it panicked), the timer interrupted every
schedule still launching, including healthy launches, as launch_failed with synchronous
journal writes on its async loop. The timer now keeps each launch task's schedule and trigger
by task ID, so a lost task interrupts only its own trigger, and only while that exact trigger
is still in flight and its launch has not started (a schedule that settled or claimed a new
trigger meanwhile is left alone; a started launch is left to the timer's poll, which settles
it or interrupts it as job_unresolved from its job). The interruption is a fenced native
write on the trigger failure record slots, run as its own task in the timer's launch set; the
schedule stays marked as launching until that record is observed, so the timer's poll does not
act on it meanwhile. A lost record task is logged and not repeated.

The ten-second limit on a failed launch's refusal or interruption record (from `a5f5662`) is
removed: an attempt still waiting for the journal at that limit wrote nothing, so a refusal
could be lost and the schedule later interrupted as job_unresolved. Like the synchronous
writes they replaced, these records (and the lost-launch record) now wait for a busy
journal, retried until the coordinator stops; the first attempt still runs after the shutdown
signal. A launch start that is interrupted right after its commit (caller gone or shutdown)
is still reported as unconfirmed, though its interruption was saved. If the timer
itself closes first, the record task is dropped with the other launch tasks and the timer's
close interrupts the schedule as shutdown instead. A new runtime test shows that the record
leaves a settled schedule, a newer trigger and a started launch untouched and interrupts its
own trigger once, after shutdown begins, on the failure slots. The timer branch itself (a panicking launch
task) has no dedicated test.

The eef node test `bounded_final_wait_keeps_control_responsive_and_cannot_restore_execution`
failed once on a hosted Windows runner (core 47403529501, first round): its helper waited
five seconds for the eventual unknown state after releasing the held journal. That wait is
a fallback for an eventual state, not a latency check, and is now thirty seconds. No race in
the code under test was found. Fresh full hosted verification is required.

## Scheduled trigger launch checkpoints off the async worker: hosted verification passed

A scheduled trigger's launch start, its refusal before launch and its interruption after a
failed or timed-out launch were synchronous journal writes on the coordinator's async worker
(the launch start also held the coordinator's active-job lock across the write). Each is now
one native write, committed only inside a fence, on two native slots of its own (launch starts
and failure records have separate slots, so starts waiting on a busy journal cannot starve a
failure record), and
classified like the other native checkpoints: an attempt not observed before its write began
wrote nothing and is retried with backoff, and an attempt that began but was not observed is
reported as unconfirmed with the instruction to inspect the schedule and its exact trigger.
The launch start waits for a busy journal until the coordinator stops or the launch timeout
ends; no new launch starts once shutdown begins (checked inside the fence; a start that
commits as shutdown begins is interrupted as shutdown in the same job, before anything is
submitted, and needs inspection like any started launch). A launch start
saved after its caller left (the timeout or the timer's close dropped it) is interrupted as
launch_failed in the same native job, so no launch stays in flight without an owner; if that
interruption fails, the journal interrupts it when next opened, as before. The refusal and
interruption after a failure are now one transaction, still saved while the coordinator
stops, recorded by the timer after the launch timeout (so the timeout can no longer drop a
failure's refusal), and observed for at most ten seconds; a record not confirmed in time is logged and
added to the launch error, which keeps its original reason first, and the record itself is
not cancelled. When the timer closes during that wait, its launch tasks are dropped as before
and a record not yet begun is not written; the timer's close then interrupts the schedule as
shutdown, as before. New store tests show that each fenced write commits
nothing when abandoned before its query or refused in its fence, that a failure before the
launch start is the refusal (saved once) and after it only the interruption; a new
single-threaded runtime test holds the journal and shows that the launch start waits on its
own slot without blocking the runtime, and that after shutdown no launch starts while the
failure record is still saved. The timer's job_unresolved interruption already runs on its
blocking poll worker; its lost-task interruption remained synchronous. Source `a5f5662`: core
47431054321 (2156/2126/2051/2051) and apps 47431057044 passed. Not physical or stable acceptance.

## Time limit for the interpreter stop records: hosted verification passed

When an interpreter exchange fails, its stop intent and stop observation were already written
on a blocking worker, but the exchange waited for each without limit while the journal stayed
busy. Each record is now observed for at most ten seconds and neither write is cancelled. An
intent not observed in time is reported as unconfirmed, and a detached follow-up still sends
the stop (if one is needed) and saves the observation once the intent is saved. The follow-up
owns the exchange's continuation, so its provider capacity and workload registration stay held
until that late stop is sent, and late follow-ups stay within the workload lifetime capacity.
If coordinator shutdown starts first, the follow-up gives up the continuation and its journal
and gateway handles at once (shutdown waits for workload registrations and journal handles)
and sends nothing; the continuation's retirement may then be saved before the late intent. As
before when a caller goes away after its intent, the record then keeps the stop outcome
unknown and the journal marks the attempt interrupted when reopened. A stop observation not saved in
time is reported as sent but unconfirmed. The exchange's error keeps its original reason first
and adds the unconfirmed stop; after a failed result with an unknown receipt the unconfirmed
stop is only logged, and the record read then (still without a time limit while the journal
stays busy) may not yet show a late stop. A new single-threaded runtime test holds
the journal: the stop intent of a reservation waits while a timer keeps firing, ends at the
limit as unconfirmed, and once the journal is released the follow-up still marks the
never-sent reservation not sent. The delivered-record follow-up send has no dedicated test.
Source `e603479`: core 47430110499 (2154/2124/2049/2049) and apps 47430113161 passed. Not
physical or stable acceptance.

## Interpreter reservation off the async worker: hosted verification passed

The interpreter exchange's reservation was the last journal write of the exchange made
synchronously on the coordinator's async worker. It now runs on its own two native write
slots, separate from the delivery intent's. A busy journal or a full queue waits its turn,
retried until the coordinator stops (an attempt already submitted is awaited to its own
15-second bound), and no new reservation commits once it stops. An abandoned attempt runs no
scan once it holds the journal. The saved-settings generation is rechecked inside the write and
no settings fence is held across the journal wait, so any saved-settings write during that wait
refuses the reservation, as before. Retained-receipt reuse never enters the write. A refusal
before the write commits nothing. A reservation whose outcome was not observed is reported as
unconfirmed and nothing is sent. Its native job marks it not sent if it sees the caller gone after
saving; otherwise the exchange marks a reservation of exactly its task not sent on a blocking
worker, observed for at most five seconds. If both miss it (a failed cleanup, or the exchange
cancelled just as the reply arrives), the journal marks it not sent when it is next opened; until
then it holds its allowance slot and the same source is reported from history. Like the
synchronous call, the reservation has no overall time limit while the journal stays busy, and the
exchange keeps its claim and capacity while it waits. The other
exchange records were already off the async worker: the report checkpoint runs on the gateway's
blocking report workers, retirement on the bounded finalizer, and the continuation's own checks
are in memory. A new single-threaded runtime test holds the journal: the reservation waits while
a timer keeps firing, and a settings save made while a second reservation waits is not blocked
and refuses it, leaving no record. Source `befb170`: core 47403529501 (2153/2123/2048/2048,
second round after an unrelated Windows timing failure) and apps 47403532068 passed. Not
physical or stable acceptance.

## Staged update restart hints kept across feed checks: hosted verification passed

Combined candidate `90b3cba` (Codex's model capacity, restart status and native
update archive work, merged with the interpreter exchange tests). The live
restart-needed hints added for remote feed updates were erased by the next
periodic or owner feed check. Every apply path now records the staged version
and restart hint the same way; feed checks keep them until the restart and show
the staged version as installed, not available. The existing remote-apply status
test now also runs later feed checks, including a failed one, and requires the
hints to stay. Known limit: the hints come from the running node's own apply;
an offline rollback while the node runs is not reflected until its restart.
Core 47394182357 (2152/2122/2047/2047) and apps 47394183765 passed. Not physical
update, restart or stable acceptance.

## Interpreter exchange journal access off the async worker: source verification pending

During a network interpreter exchange, the continuation currency check, the delivery intent
and the stop record touched the journal synchronously on the coordinator's async worker. The
currency check now runs on the bounded native journal readers; its first attempt still
answers while the coordinator stops, a busy journal is retried but never past the original
interpreter deadline, and the saved-settings generation is checked there after the read, as
before: no settings fence is held across the journal wait. The delivery intent runs on its
own two native write slots; like the synchronous call it replaces, a busy journal or a full
queue waits its turn, retried until the coordinator stops or the original deadline is
reached, and every attempt is bounded by that deadline and awaited to its end. An abandoned
attempt rechecks once it holds the journal and runs no scan. The settings fence is rechecked
by generation inside that write, just before its commit, and no new delivery intent is
written once the coordinator stops. The participants' freshness is checked inside that
write, so an attempt that waited past it is refused. A refusal before the write sends
nothing. As before, an intent that was saved but not sent (a lost observation after the
write began, or a job Stop found after it) sends nothing and is retired as interrupted with
the continuation. The stop intent and the stop observation run on a blocking worker; the
intent is still saved before the one stop send and the observation after it. The ordering of
the journal and the settings fence is unchanged. Still synchronous on the async worker: the
exchange's reservation, its not-sent/report/retirement records and the continuation's own
checks. Two new single-threaded runtime tests hold the journal: the delivery intent and the
currency check each wait on their native worker while a timer keeps firing, and a settings
save made while the delivery intent waits is not blocked by the held journal and refuses
that intent, which then leaves the reservation unsent. The currency check now also rechecks
once it holds the journal, so an abandoned read runs no query; a store test covers that
recheck. Fresh full hosted verification is required.

## Automation policy command off the async worker: source verification pending

`eef automation-policies` read its receipt, the definition and Show or List views, and wrote
an approval or revocation, with synchronous journal calls on the coordinator's async worker.
The reads now run on the bounded native journal readers; a saved approval receipt or a Show
or List view is still read on the first attempt while the coordinator stops, and an
abandoned Show or List read rechecks once it holds the journal and runs no scan. Approve and
Revoke run on their own two native write slots. As before, a busy journal or a full write
queue waits its turn; an attempt not observed before its write began wrote nothing and is
retried with backoff until the coordinator stops. A new approval is refused once the
coordinator is stopping, like a new grant (checked just before its write, so an exact
receipt replay is still reused); a revocation's first attempt is still made. Every check
runs with the journal held before the single write, so a stale, conflicting or full-storage
refusal, or a failed statement, is reported as that refusal; an approval whose validity
window elapsed while the journal stayed busy says so. Only a lost observation after the
write began is reported as unconfirmed, with the instruction to inspect the exact receipt.
New tests hold the journal and show that a Show and a Revoke each wait on their native
worker while a single-threaded runtime stays responsive, and that the write is entered only
after every check and exactly once. Fresh full hosted verification is required.

## Interpreter usage busy report and expired journal reads: source verification pending

`eef interpreter-policies usage` waited on a busy journal for up to 15 seconds and then
failed with "run it again", but the command line mapped every coordinator refusal to
`automation_rejected` and printed the interpreter policy "outcome unconfirmed" text. The
coordinator now marks the usage report's own refusal when its journal read was never
observed with `error_code: journal_busy`; no other handler gets that code, because a
mutation's unobserved read may follow a saved write. The command line reports it as
`coordinator_busy` for read-only commands only and prints "Interpreter usage unavailable
while the journal stays busy; run it again. Nothing was changed." Each usage read attempt
now rechecks that its caller is still waiting once it holds the journal, so an abandoned
attempt never runs its queries. A queued journal read whose deadline passed before it
started now answers "unobserved" (and releases journal ownership first) instead of closing
its reply, which a still-waiting caller saw as "Journal read worker unavailable" rather than
as a retryable busy read. New tests cover the coordinator code and the command-line mapping.
Fresh full hosted verification is required.

## Automation occurrence command off the async worker: source verification pending

`eef automation-occurrences` (and the scheduled launch's reservation step) read the
reservation source and policy and wrote the reservation or archive with synchronous journal
calls on the coordinator's async worker. The reads (including Show, List and ArchiveShow)
now run on the bounded native journal readers; a saved reservation receipt or a Show, List
or ArchiveShow view is still read on the first attempt while the coordinator stops. Reserve
and Archive run on their own two native write slots, journal first: the stopping and
active-job checks run under the bounded admission lock while the journal is held, just
before the transaction. As before, a busy journal or a full write queue waits its turn; an
attempt not observed before its write began wrote nothing and is retried with backoff until
the coordinator stops. A check that fails inside the transaction is rolled back and reported
as that refusal. Only a lost observation after the transaction began is reported as
unconfirmed, with the instruction to inspect the exact receipt and never replace or retry it
automatically. A new test holds the journal and shows that a Show and an Archive each wait
on their native worker while a single-threaded runtime stays responsive. Fresh full hosted
verification is required.

## Scheduled trigger launch reads off the async worker: source verification pending

A scheduled trigger launch read its trigger, schedule, policy and definition with
synchronous journal queries on the coordinator's async worker, inside the timer's launch
timeout. Those reads now happen first, together on one bounded native journal reader, before
the launch timeout starts; the configured launch timeout now covers only the launch step.
Like the synchronous reads they replace, the first bounded attempt is not ended by shutdown,
and the read phase is bounded to 10 seconds. A read phase that cannot complete starts and
writes nothing: the schedule stays in flight with no job, and the timer's next poll
interrupts it as job_unresolved on its blocking worker (or shutdown interrupts it), with no
refusal claimed and nothing retried. Errors from the policy and definition reads themselves
still reach the launch step and are recorded as a refusal before launch, as before. The
launch report is read after the timeout, bounded to 10 seconds, so a slow report read can no
longer turn an already decided launch into a timed-out interruption; an unreadable report
says that the launch step already finished and nothing was retried. A new test holds the
journal and shows that the read phase waits on a native reader while a single-threaded
runtime stays responsive. The launch's begin, refusal and interruption checkpoints remain
synchronous writes; they are on the fix list. Fresh full hosted verification is required.

## Explicit node selection outside the origin's disclosure (gate 4): source verification pending

A new end-to-end test runs a real coordinator with three authenticated nodes: the origin,
a node the owner disclosed to it, and a connected node that was not disclosed. An explicit
`system_info` request from the origin naming the undisclosed node is refused with exactly
the same reason as a request naming a node that does not exist, so the refusal does not
reveal the hidden node. At most the reviewed source is retained (status review, no
planning, approval or execution), and no binding ever names the hidden node. The same
request naming the disclosed node compiles and binds there. Test coverage only; behaviour
is unchanged.

Small `eefn profile suggest` fixes from review: the approval digest now also covers which
API-key environment variable (if any) will be attached, and the review shows it, so an
approval cannot be reused to send a different credential; a fence written as three
backticks, a space and a tag is recognised. The silent-executor test can no longer hang if
the source is never dispatched. Fresh full hosted verification is required.

## Executor backend failure after acknowledgement (gate 4): source verification pending

A new in-process test has a peer executor acknowledge its reviewed grant and then report
a backend failure the way the eefn runtime does: an unknown-outcome receipt with an error
code and no success. The plan is never completed, no attempt has a successful final
report, the destination's failure report is durably saved on its attempt as evidence, and
a second driver run retries and reissues nothing. Test coverage only; behaviour is
unchanged.

The same increment fixes `eefn profile suggest` reply parsing: a one-line fenced reply such
as `sensor-node` wrapped in triple backticks, and a fenced JSON reply, now name the preset
again (8591fd5 had dropped the first). A connect-phase timeout is now reported as nothing
sent. Fresh full hosted verification is required.

## Silent executor after acknowledgement (gate 4 partition case): source verification pending

A new in-process test covers a network partition while connected. Both peer executors
authenticate, register and acknowledge their reviewed grants, then stay connected and
silent. The driver ends at the lease bound with an error, never reports completion,
records no completed attempt (each stays issued, accepted or unknown, with no successful
final report), and a second driver run issues no new or replayed grant. Small preset
suggestion fixes from review are included: a reply wrapped in a code fence is recognised
again, a timeout after connecting reports that the text may have been delivered, and every
*.localhost name gets the 127.0.0.1 hint.
This is test coverage only; behaviour is unchanged. Physical partition on two PCs
remains part of the two-PC gate. Fresh full hosted verification is required.

## Interpreter usage report off the async worker: source verification pending

The owner interpreter usage report (`eef interpreter-usage`, API
`/api/commands/interpreter-usage`) no longer reads the journal on its async
worker. Policies, attempt chain and account totals are still read together under
one journal lock, now on bounded native reads retried only while unobserved, so a
busy journal waits off the worker instead of failing at once. Coordinator shutdown
ends the wait, and the whole command is bounded at fifteen seconds ("unavailable
while the journal stays busy; run it again"). One test covers an identical report,
a free current-thread worker while the journal is held, and shutdown ending the
wait. The preset suggestion also now accepts a known preset written with emphasis,
other letter case or a trailing explanation, labels a suggested proposal as an
untrusted provider suggestion in plain text, reports whether the text was sent in
every provider failure (pre-send validation errors stay plain errors), and points `http://localhost` users to `http://127.0.0.1`. Fresh
full hosted verification is required.

## Optional OpenAI-compatible preset suggestion: source verification pending

`eefn profile suggest --text ... --base-url URL --model MODEL [--api-key-env NAME]`
asks an OpenAI-compatible chat endpoint named on that command (hosted, or local
llama.cpp, Ollama or LM Studio) to suggest one preset. Nothing is configured or
sent by default. The key comes only from the named environment variable and is
never reported; keys in URLs are refused; non-loopback endpoints must use https.
A non-loopback request is first shown with a digest and sent only with
`--approve-digest` for that exact request. HTTP 429/402, `insufficient_quota` and
`rate_limit_exceeded` end with "provider limit reached; use the manual preset
choice: `eefn profile list`...", with no retry; unreachable providers, unreadable
replies, HTTP errors and replies naming no known preset end the same way. Only
literal loopback addresses skip approval, and those requests never use a proxy.
Only an exact known preset id is accepted (after any reasoning preamble) and it is
returned as an unapplied proposal. Four tests use a loopback mock (accepted
suggestion with the key sent but not reported, a reasoning preamble, four limit
forms, unknown reply and server error) and one covers the hosted approval flow
(changed text needs a new approval; missing key stops before sending). Fresh full hosted verification is required.

## First-run profile presets: source verification pending

`eefn profile list` and `eefn profile propose PRESET` provide a small, versioned,
deterministic preset table (minimal, main-pc, share-compute, sensor-node,
remote-target). A proposal lists the exact existing `eefn permissions allow FEATURE`
commands and notes the choices that stay separate (listening consent, devices,
models); it runs nothing and changes nothing, and there is no apply command. No
model is involved, and neither command needs a running node. The assistant slot's
report and refusal now say that assistant registration is not available in this
release, and both command groups go through the normal update handoff instead of
the offline repair bypass.
Three unit tests cover unique presets naming only real features, exact commands
with nothing applied, and refusal of unknown or invalid preset names. Fresh full
hosted verification is required.

## Assistant slot: source verification pending

`eefn assistant show` reports a generic, display-only assistant slot: "eef = eve's
extensible framework; recommended: eef with eve", nothing bound and no automatic
installation; it makes no claim about whether eve is installed separately. `eefn assistant bind` is refused with nothing changed,
because no assistant provider registry exists yet. eve stays a separate optional
module; eef never downloads, installs or runs an assistant. Two unit tests cover
the report, plain-text rendering and refused binding. ROADMAP-CORE records the
owner's direction for presets, the optional OpenAI-compatible provider and the
model-fit report, and maps setup-based LLM installation to the v0.5 module system.
Fresh full hosted verification is required.

## Execution driver checkpoints on native slots: source verification pending

Both reviewed execution drivers (single-node and peer) now write their stop
settlement and their grant-issuance checkpoint on dedicated native journal slots
instead of synchronously on the async worker, and without holding active
admission across the journal wait. Each write is journal-first: every
precondition and the owner-policy fence are checked under the journal, then a
short admission section refuses new grants once shutdown has begun (stop
settlement grants no authority and is still allowed). An attempt unobserved
before write entry, or refused because the admission section was busy, saves
nothing and is retried with backoff from the async caller; each attempt is
awaited to its own five-second bound, never dropped once it may have entered,
and shutdown is checked between attempts. After entry, a lost observation is a
typed unconfirmed driver checkpoint, the driver stops, and nothing is dispatched
for an unconfirmed grant. A retried grant checkpoint refuses once the grant's
lease has ended, so an expired lease is never saved and dispatched. The peer driver's stop settlement now rechecks the stored
plan as the single-node driver does. Tests cover a free current-thread worker
under a held journal, shutdown ending the wait with nothing written, an injected
failure after entry, an immediate real refusal, and the peer recheck. Two
in-process paired-plan driver runs cover peer grant issuance and dispatch to
completion after one unobserved checkpoint attempt is retried, and a peer stop
before issuance settled through the native checkpoint (after one retry) with no
second write; a test seam injects the unobserved attempt. Attempt
receipts recorded by node replies are unchanged. Fresh full hosted verification
is required.

## Schedule enable and refusal resolution off the async worker: source verification pending

`eef automation-schedules enable` and `resolve-refusal` no longer touch the journal
on their async worker. Enable's receipt lookup, policy and definition reads are
one bounded native read (retried only while unobserved; shutdown ends it before
anything is written; the whole wait is bounded at ten seconds). The node and
provider checks stay async. The durable arm
or resolution then runs on the automation timer's new activation worker, with
the same five-second deadline and unconfirmed-after-entry rules as schedule Stop.
The report's job view is read inside that native operation as best effort, so a
failed job-view read never turns a committed write into an error. As for Stop, a
write observed only after the five-second deadline or after shutdown began is
reported as unconfirmed (inspect the original receipt). Concurrent
activations wait their turn (up to twenty seconds; the turn is held by the native
operation until it ends) instead of being refused, and a receipt armed while a
request waited is reported as a reuse before any limit or closing check. One test covers queued activations; the native
schedule suite covers end-to-end enable, concurrent enables and reuse. Fresh
full hosted verification is required.

## Interpreter exchange completion read: source verification pending

After a network interpreter exchange returns, the committed completion checkpoint
(`exchanged_record`, both for a completed result and after stopping an unknown
one) is now read off the async worker with a new committed-view read: a first
bounded native attempt that shutdown does not end, so a saved outcome is still
returned while the coordinator stops, then the shutdown-aware retry only if that
attempt was unobserved. A real read error or shutdown during a longer wait takes
the exchange's existing failure path (stop the exchange, report an error); the
checkpoint stays recoverable. The reviewed driver's stop settlement also treats a
stop that another writer already settled to Cancelled as done, without a write or
a false needs-inspection warning; a unit test covers that branch, the refusal of
an unresolved attempt, and normal settlement.
The driver's stop and grant writes remain synchronous. One test covers the
committed read during shutdown, a free worker while the journal is held, and the
shutdown-ended fallback. Fresh full hosted verification is required.

## Reviewed execution driver reads: source verification pending

The reviewed (non-peer) grant execution driver now reads its plan with the same
shutdown-aware bounded retry the peer driver already uses: each read is a bounded
native journal read, retried only while unobserved, and coordinator shutdown ends
the wait. The driver no longer waits for SQLite on its async worker for these
reads, and its first snapshot is reused rather than read twice. Because the stop
decision now comes from an earlier snapshot, the reviewed driver's stop
settlement rechecks the stored plan and refuses (leaving it for inspection) unless
an unissued stop can still be settled. An unobserved read keeps retrying until
shutdown, as for the peer driver. Interpreter recovery also drops a redundant
leading plan read; its single native snapshot checks the origin. Both drivers
still make their stop-settlement and grant-issuance
checkpoint writes synchronously on the async worker; moving those writes to
native slots with unconfirmed outcomes is a separate, larger increment. One test
covers a free current-thread worker while the journal is held, and an unchanged
non-running plan. Fresh full hosted verification is required.

## Interpreter recovery reads off the async worker: source verification pending

An origin's interpreter recovery command no longer reads the interpreter
allowance ledger or the job plan on its async worker. Both now come from the
existing lock-aware native source snapshot, so they share one journal state,
within a five-second observation. Eligibility is then checked against that
snapshot without touching the journal; admission is only tried, never awaited.
The recovery write itself was already a native fenced checkpoint. Reviewed
`recover-result` eligibility now also refuses (nothing saved) if runner or
shutdown state changes during its read, and validates the command before taking
a recovery slot. One entry-point test covers a free current-thread worker while
the journal is held, then a completed recovery. Fresh full hosted verification
is required.

## Reviewed recovery off the async worker: source verification pending

`requests recover-result` (owner API and origin `requests.recover_result`) no
longer reads or edits the journal while holding active admission on its async
caller. The eligibility read is a bounded native journal read followed by an
admission check with no journal held; brief admission sections are awaited with
backoff for up to 2 s, without blocking the worker. After the read-only remote
inspection, the reconciliation write runs on its own two native journal slots
(separate from abandonment, history controls and Stop) under the same
journal-first rules: the runner/shutdown check is repeated around
the write, a change or busy section saves nothing and retries, pre-entry loss
writes nothing, and post-entry loss is a typed unconfirmed recovery that keeps
the native error (origin nodes get no reply rather than a false refusal). Four
tests cover a free async worker while the journal waits, a pre-entry lost
observation, runner/shutdown/origin refusals of the native eligibility check,
and an injected write failure after entry that is unconfirmed and silent to the
origin. Existing recovery tests cover evidence, actor and reuse refusals through
the same fenced edit. Interpreter recovery still reads the journal directly on
its async caller (pre-existing; a later increment). Fresh full hosted
verification is required.

## Reviewed abandonment on a native slot: source verification pending

Explicit tracking abandonment (`eef requests abandon` through the owner API and
an origin node's `requests.abandon`) no longer runs its journal edit on the async
worker while holding active admission. The edit now runs on its own two native
journal slots (separate from history controls and Stop) with a five-second
observation. Under the journal, a short
admission section decides whether the job still has a runner or shutdown has
begun. The same check is repeated around the write; if it changed, or the
section is busy, nothing is saved and the attempt retries after releasing the
journal. If the observation is lost before write entry, nothing is written. If
it is lost after entry, the result is a typed unconfirmed abandonment that keeps
the native error, so the owner inspects the request first; an origin node gets no
reply rather than a false refusal (as for other unconfirmed native writes, now
including unconfirmed legacy admission). Recovery (`requests recover-result`) still
reads and edits under active admission on its async caller; that is the next
increment. Schedule stop still uses the legacy Stop path, which holds active
admission across its journal write on the automation timer worker. A reviewed
claim that collides with it is refused as busy and can be retried; this is
deferred as a low-priority known item. Two tests cover a free async worker while
the journal waits and a pre-entry lost observation that writes nothing; existing
abandonment tests cover runner, shutdown, origin and receipt refusals. Fresh full
hosted verification is required.

## Journal-first legacy admission: source verification pending

Starting a new legacy job, resuming a paused or interrupted one and admitting a
node-origin job no longer hold active admission while they wait for the journal.
The store checks every precondition under the journal first; a short admission
section around the durable write then refuses if shutdown has begun or the job
is already running, writes, and registers the runner. Shutdown, Stop and other
admission no longer wait behind these callers' journal waits; paths that still
take active before the journal can wait for the admission's journal section
(lookup, validation and write). A refusal before the write saves nothing; a
write that was entered but did not report success is a typed unconfirmed outcome
with no runner, so the owner inspects the job first. The admission section yields
for at most 5 ms to brief admission work. When it collides with a path that
still takes active before the journal (owner Stop, schedules, review
checkpoints), the attempt saves nothing, releases the journal so that path can
finish, and retries with backoff for up to 2 s instead of deadlocking. That
wait is on the caller's thread, which can be an async worker (API `jobs.create`
and `jobs.<action>` handlers, node submissions and `run_plan` call these
synchronously). In every non-test build, however, `TaskEngine::new(bus)` and
`TaskEngine::with_store` create reviewed-only engines: `admit_new`, `resume_job`,
`enqueue_request` and `job_request` refuse legacy execution with
`ExecutionGrantRequired` before any journal or admission work. Only the
`cfg(test)` legacy constructors reach this path, so shipping builds never take
this wait (or the unconfirmed/orphan cases below). A plan ID collision
with a retained job is reported as unconfirmed, not as a plain refusal. These callers are still
synchronous: the journal wait happens on the caller's thread, not on a native
slot. A committed but unconfirmed write can leave a pending job without a runner
until restart interrupts it, as before. Owner Stop and the runner's interrupted
checkpoint are later increments. Race tests cover shutdown during each entry
point's journal wait, duplicate and closed admission, a collision with an owner
that takes active and then needs the journal (retried, no deadlock), and a real
injected write failure through each entry point; fresh full hosted verification is required.

## Coordinator refusal reasons in origin planning reports: source CI passed at 9725a8a (not promoted)

When the coordinator definitively refuses an origin node's explicit request or its
compilation (for example a target node that is not disclosed to the origin), the
node's `requests submit`/`submit-process` and `requests compile`/`compile-saved`
reports now include the coordinator's own reason as `coordinator_error`, without
control characters and bounded to 1 KiB. Error codes and uncertainty are unchanged:
a mutating command still reports `outcome_unknown`, because a refusal can follow a
retained checkpoint, so the owner still inspects `jobs find`/`requests plan` before
retrying. Transport failures and unsent input carry no reason. Found in the
2026-12-02 two-PC test run, where an undisclosed target produced an unconfirmed
report with no reason. Hosted core 46711351827 and application run 46711400478
passed on 9725a8a (2083/2053/1981/1981, 42 ordered native suites, both fixtures).

## Bounded-retry driver reads: source CI passed at 570328d (not promoted)

The peer-job driver, the automation trigger's fresh-launch sequence and the start of
model verification still need to wait for the journal, but they no longer block an
async worker while they do. Each read is a bounded native read; only a read that was
not observed in time (deadline, capacity or late completion, now a distinct typed
outcome) is retried, with exponential backoff from 50 ms to 1 s. Real errors such as
a missing or invalid record return at once. Coordinator shutdown ends a pending retry
immediately, including an attempt that is still waiting. Behaviour is otherwise
unchanged: these paths still wait rather than fail on contention. Model verification's
receipt lookup, which lists every retained plan when it observes or starts a check,
uses the same bounded-retry listing. The interpreter exchange's attempt-history
scan, the method-compilation read during interpreter result preparation and the
origin preparation checkpoint's source read now use the same retry. A source scan of
async functions for direct plan/list/attempt-record reads finds no remaining
production site; this is a heuristic scan, not a proof of general responsiveness.

Hosted core 46700155519 and application run 46700153447 passed on 570328d
(2082/2052/1980/1980, 42 ordered native suites, both fixtures). This is source
verification on an unpromoted branch, not general runtime responsiveness,
physical or release acceptance.

## Interpreter checkpoints on native slots: source verification pending

Development moves the live interpreter result checkpoint and the explicit
retained-result recovery checkpoint onto a dedicated two-slot native journal
queue with one five-second observation bound. Both origin/provider (or origin)
registrations stay pinned while the async worker awaits that write, through a new
async variant of the existing session fence. Before write entry, abandonment or
the deadline refuses the write and the live completion is retired on the native
worker with no second model call. After entry a lost observation is reported as
unconfirmed. The settings, policy, admission and registration checks are unchanged
and run inside that write. Recovery's initial source read and the broker's
settled-outcome report reads now use the bounded journal reader.

Two regressions (current-thread responsiveness while the journal is held; caller
abandonment before write entry) require fresh full hosted verification. Recovery
still reads retained attempts synchronously. This is an implemented development
path, not accepted source, general runtime responsiveness, physical or release
acceptance.

## Full job journal: source verification pending

Two synthetic regressions drive the job journal into a real SQLite
`SQLITE_FULL` by capping its page count, the error a full disk produces. An
owner-approved finite claim is refused with the storage error, registers no
runner and leaves the request unchanged; once space returns, the same claim
succeeds with exactly one revision. When a runner's interrupted checkpoint cannot
be written, the runner is still unregistered so admission and shutdown are not
wedged, and reopening the journal interrupts the job instead of replaying it.

These require fresh full hosted verification. They are journal-level evidence
only, not real disk exhaustion of the operating system, other filesystems,
power-loss durability, settings or installer storage, or release acceptance.

## Finite execution claim: source verification pending

Development stops the owner-approved finite execution claim from holding active
admission while its execution receipt waits for the journal. The receipt write
and runner registration now share one journal-first checkpoint: after the
journal and the existing policy fence, closing, an existing runner and a pending
Stop are checked through a short non-blocking admission gate held only around
the write. A busy gate refuses without retry; a refused or failed write
registers no runner and leaves the request unchanged. Shutdown no longer waits
for a claim blocked on storage. Exact approval, revision, origin and receipt
reuse checks are unchanged and still precede the claim.

Both now also run on dedicated native journal slots. The claim has one
five-second observation bound: before write entry, abandonment or the deadline
prevents admission; after entry a lost observation is unconfirmed, the slot stays
owned until the native write ends, and any runner it registered is retired on
that worker and never driven. The reviewed-execution runner hands its guard to a
native retirement slot, so the interrupted checkpoint never blocks an async
worker; shutdown still waits until the runner is unregistered. Other ActiveJob
owners (legacy plans) keep the synchronous retirement fallback.

Two regressions (shutdown contention; native claim abandonment and retirement
on a current-thread runtime) require fresh full hosted verification. This is an
implemented development path, not accepted source, general runtime
responsiveness, physical or release acceptance.

## Finite runner retirement: source verification pending

Development stops a finite runner's retirement from holding active admission
while its interrupted checkpoint waits for the journal. Retirement marks the
runner under the admission gate, writes the checkpoint without it, then
unregisters. Until then the job still excludes new claims and keeps shutdown
waiting, while both Stop paths treat it as having no runner, so no stopping
intent is saved for a runner that is disappearing. Other admission proceeds
meanwhile. A first candidate (5ac1814) that refused Stop as busy failed the
existing retirement race regression and remains failed history.

One contention regression requires fresh full hosted verification. The finite
claim and native retirement of reviewed-execution runners are handled in the
entry above. This source also carries the bounded
initial reviewed-execution snapshot from 849314d. This is an
implemented development path, not accepted source, general runtime
responsiveness, physical or release acceptance.

## Interpreter result admission: source verification pending

Development also stops live interpreter result application and explicit
retained-result recovery from holding active admission across journal waits.
Each acquires the journal first; closing, the live registration, workload
reporting and active execution of the source are checked through a short
non-blocking admission gate held only around the write. Shutdown and stop no
longer wait for these checkpoints' storage. A busy gate refuses the write
instead of waiting: a refused live result is retired without a second model
call, and recovery receipt reuse still needs no gate.

One shutdown-contention regression requires fresh full hosted verification.
These checkpoints still run on the calling async task. This is an implemented
development path, not accepted source, general runtime responsiveness, physical
or release acceptance.

## Interpreter result settings fence: source verification pending

Development stops live interpreter result application and explicit
retained-result recovery from holding the configuration edit fence across
journal work. Each compares the issuer in saved authentication with its permit
or origin session under that fence and releases it. The source checkpoint, or a
new recovery receipt with its source mutation, is written only if no
saved-settings write began since; otherwise nothing is written. A refused live
result is retired through its existing drop path without a second model call.
Reusing an existing recovery receipt never reaches the write fence.

Three refusal, reuse and contention regressions require fresh full hosted
verification. Their active admission is handled in the entry above; both still
run their checkpoint on the calling async task. This is an implemented development path, not accepted
source, general runtime responsiveness, physical or release acceptance.

## Interpreter allowance settings fence: source verification pending

Development stops interpreter allowance reservation, delivery intent and
continuation currency, and the routing policy preview, from holding the
configuration edit fence across journal work. Each reads saved authentication
and its save generation under that fence and releases it. A new reservation or
delivery intent commits inside its existing journal transaction only if no
saved-settings write began since; otherwise the whole transaction rolls back.
Read-only continuation and routing observations become stale instead of holding
the fence. Retained-receipt reuse never reaches the commit fence. A concurrent
settings save can wait for one already journal-locked commit, not for journal
contention.

Three rollback, read-only reuse and contention regressions require fresh full
hosted verification. These phases still run their journal work on the calling
async task; offloading them needs broker-side uncertainty handling and is
separate. Interpreter result application and retained-result recovery are
handled in the pending entry above. This is an
implemented development path, not accepted source, general runtime
responsiveness, physical or release acceptance.

## Interpretation claim and promotion: source verification pending

Development moves origin interpretation claim and promotion off async workers
and out of active admission. Each transition runs on two dedicated native
journal slots with one five-second observation bound, acquires the journal
first, then rechecks caller currency, closing and active execution through a
short non-blocking gate before reading, after reuse and before writing. Exact
claim, revision, source, origin, runtime binding and disclosed capabilities are
validated against the current record. A possible late SQLite commit stays
unconfirmed and silent to the origin; no inference, grant, execution or replay
follows from a checkpoint.

Four contention, conflict, cancellation and late-write regressions require fresh
full hosted verification. Finite execution admission and other synchronous
issuance paths remain open. This is an implemented development path, not
accepted source, general runtime responsiveness, physical or release acceptance.
See [claim and promotion journal phases](INTERPRETATION.md#claim-and-promotion-journal-phases-development).

## Owner interpreter policy commands: source accepted at cd6243d

Development moves the owner policy API (Show, List, Approve with its initial
receipt lookup, receipt reuse and Revoke) off async workers to a dedicated
two-slot native journal queue with one five-second observation bound. Fresh
approval no longer holds the configuration edit fence across journal waits: it
reads saved authentication under that fence, releases it, and inserts only if no
saved-settings write began since. Read-only reuse, retained-record validation,
shared quota, generations and revocation reserves are unchanged. A possible late
SQLite commit stays unconfirmed, and committed changes still wake policy
observers after the requester leaves.

Five contention, settings-race, cancellation and late-write regressions pass in
the [cd6243d source matrix](https://github.com/eepyfishy/eef/actions/runs/46435952134),
with a matching [normal-application run](https://github.com/eepyfishy/eef/actions/runs/46435969139).
Allowance and routing settings callers are handled in the pending entry above.
This is accepted source, not general runtime responsiveness, physical or release
acceptance. See
[owner interpreter policy](INTERPRETER-POLICIES.md#owner-command-journal-phases).

## Concrete authoring journal phases: source accepted at cd6243d

Development moves initial retained lookups for ordinary and typed media requests,
fresh concrete review persistence and post-compilation snapshot reads to bounded
native journal work. Same-origin/operation observers share only an in-flight
historical lookup, with individual input validation and an immutable deadline.
All-observer abandonment is final for that flight. No completed cache, authority,
grant or execution is shared. Fresh writers reuse checked admission and the
atomic write-entry fence; a possible late SQLite commit stays unconfirmed.

Nine contention/lifetime regressions and unchanged native load gates pass in
the [9b8b56f source matrix](https://github.com/eepyfishy/eef/actions/runs/46382050951)
and again in the cd6243d matrix. The first c51d8ee run failed two fixture setups
and remains failed history. This is accepted source, not general runtime
responsiveness, physical or release acceptance.
See [the phase contract](CONCRETE-AUTHORING-JOURNAL.md).

## Saved finite results: source and matching application checkpoint

Source `41e7ddd` passes [all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46324774201):
2,042 Windows/headless Rust tests plus all 42 native suites, 2,012
Windows/dashboard, and 1,940 in each Linux mode, with 20 groups and three ignored
per mode. [Matching default-feature Windows apps](https://github.com/eepyfishy/eef/actions/runs/46327479237)
also build and pass normal local Defender scans and the exact model-free
public-command fixture on two independently paired logical nodes. One system.info
grant, offline executor saved-output retrieval, coordinator restart, independent
offline ledger comparison and no added attempt/reconciliation pass. Retained
evidence audit and owned-process exit checks pass. This is one-PC app evidence,
not physical two-PC, installer, model quality, signing or stable acceptance.
The original workload rejection's precise cause remains unproven; old failed
source runs remain failed. The authoring increment above needs separate acceptance.

## Workload rejection diagnostics: source verification pending

Stored-result candidate `c51ea93` has a completed
[failed full source run](https://github.com/eepyfishy/eef/actions/runs/46298438405):
Windows/headless fails the source-consumption checkpoint in the real workload
lifecycle fixture; later Rust groups do not run. All 42 independent native suites
and the three other configurations succeed. The exact rejection cause remains
unproven, so none of those successes accepts the candidate as a whole.

Development retains closed coordinator rejection categories and a typed local
capture-unavailable reason. Failure-only fixture observations are scoped to the
original grant, redact unknown fields, bound the retained-receipt read and avoid
waiting on local status locks. Two new privacy tests and strengthened existing
node tests accompany this diagnostic change. No success path, source permission,
lease, retry, quarantine rule, event assertion or original checkpoint is relaxed.
Fresh full hosted source verification is required. See
[the workload checkpoint](WORKLOAD-FULL-COMMAND-ACCEPTANCE.md#current-regression-source-consumption-observation).

## Saved finite result inspection: development verification pending

The exact `987d70a` parent passes [all four source jobs](https://github.com/eepyfishy/eef/actions/runs/46269501807),
including 2,035 Windows/headless Rust tests and 41 native suites. Its matching
Windows applications also build and pass local Defender scans. An actual
model-free command experiment on two independently paired logical nodes confirms
receipt reuse, separate approval, one system.info grant and retained state across
restart. Its offline-origin finite-result step fails: existing `requests result`
requires the executor online. Direct offline executor-ledger inspection succeeds.
This is qualified component evidence, not full workflow or physical acceptance.

Development now adds explicit `requests stored-result` commands for node and
owner. They inspect the original validated finite grant/report in the coordinator
journal, including with its executor offline. A distinct report identifies this
source and says the executor ledger was not independently verified. Scope,
original result bounds, null missing output and unsuccessful/unknown outcomes
remain; no receipt is invented. Existing executor inspection stays unchanged.
Snapshot, validation and output assembly use the same bounded native reader.

Five Rust regressions and an additional native public-command fixture cover
scope/refusals, malformed reports, no mutation or replay, native reader lifetime,
offline execution-node inspection, plain commands and coordinator restart.
Their hosted verification is pending; the new source has no matching application,
package, physical two-PC or stable-release acceptance yet. No installed profiles,
update feed, model, UI or public release changes. See [the read contract](RETAINED-RESULTS.md#saved-finite-results-on-the-coordinator-development-verification-pending).

## Retained concrete receipts: source verification pending

Frozen planning source `8042483` passes all Rust groups and three complete jobs,
but its [Windows/headless native run](https://github.com/eepyfishy/eef/actions/runs/46266387964)
fails the model-metadata test's eight concurrent duplicate creation receipts.
Individual failing responses were not logged, so the original cause is unproven.
That full source run remains failed; passing descendants alone do not erase it.

Already-compiled concrete receipts now build their planning and job views from
the same validated retained snapshot. Explicit origin, request/compilation
receipt, original source revision, input, absence of preparation and protocol
confirmation are required. Immutable source checks remain. This inspection does
not consume another planning read, recompile, grant authority or dispatch work.
Fresh/uncompiled requests retain the normal scoped compiler.

Two regressions cover eight exact receipts with all historical-reader slots
occupied while SQLite remains available, immutable origin areas, unchanged
journal bytes and no dispatch; conflicting/foreign source and independently
compiled receipts are refused. The native test retains its eight-way assertion,
deadlines and no-extra-inference checks, with failure-only redacted diagnostics.
Hosted verification is pending. The first retained lookup is still synchronous;
this does not establish general authoring responsiveness or the original native
failure's precise cause. See [receipt scope](COORDINATOR-JOURNAL-READS.md#retained-concrete-receipt-inspection-development-verification-pending).

## Owner session approval: source verification pending

The existing owner-only session approval API now reads through the historical
reader and checkpoints through the same bounded planning worker as finite
approval. One five-second observation includes its snapshot, fresh authenticated
before/source/after inspections and checkpoint. Exact retained receipts inspect
one validated historical snapshot offline; they do not refresh timestamps or
source pins. Concurrent exact approval reuse is reported as reuse.

The final checkpoint preserves source identity/context, revision, digest,
review, issuer, template and original approval times, and now refuses an original
validity window that elapsed before persistence. No approval becomes a grant or
dispatch. Five regressions cover native checkpoint/reuse/conflicts, cancellation
and retained capacity, final validity, offline cancelled receipts, and the owner
entrypoint under journal contention with early schema/runtime refusal. Hosted
verification is pending. No node-origin approval API, report-schema migration,
automatic retry, package or stable-release change occurs. See
[session approval scope](COORDINATOR-JOURNAL-READS.md#owner-session-approval-development-verification-pending).

## Timer shutdown observation: source verification pending

Runtime shutdown closes engine admission before its first await, then observes
one native timer drain for at most five seconds. The drain preserves the existing
clock join, actual callback ownership and durable schedule-interruption writes.
It retains the exact journal until completion after timeout, cancelled observers
or runtime drop. Later observers share its result; another journal is rejected,
and a cached error cannot silently launch replacement cleanup. Completed
observation retains only a weak journal identity, allowing actual retirement.

Six new regressions cover bounded observation and shared work, cancellation,
native ownership after runtime drop, retained failure, the real Runtime shutdown
entrypoint with immediate admission refusal, and an actual retained schedule
interrupted after journal contention without launch or receipt replay. Hosted
verification is pending. Existing timer callback implementation, other async
shutdown phases, physical Stop/resource release, package and stable-release gates
remain separate. See [timer shutdown scope](AUTOMATION-SCHEDULES.md#bounded-runtime-shutdown-observation-development).

## Planning checkpoints: source verification pending

Owner and origin planning snapshots, including saved-input compilation, now use
the existing bounded historical reader. One five-second observation includes
source resolution, live preparation and the final checkpoint. Finite and
continuous-source compilation and finite owner approval persist on a separate
two-slot native queue, retaining the original journal and leaving input, review,
history and reserved Stop admissions separate. The native final currency check
uses brief nonblocking engine admission; it holds no engine lock during disk I/O.

Exact source/context, revision, digest, preparation, receipt reuse and approval
expiry checks remain. No grant is issued or work dispatched. Abandoned queued
checkpoints cannot write; an entered SQLite write may still finish after the
caller stops observing, requiring original-receipt inspection without replay.
Six new regressions cover compile/approval receipts, contention and capacity,
closing, final currency, native journal lifetime, and actual owner/origin planning
entrypoints on a single-thread runtime. Hosted verification is pending; local
formatting/source checks do not establish native acceptance. Continuous-session
approval, interpreter transitions, other journal users and full runtime shutdown
(including synchronous timer checkpoints) retain separate work and evidence.
No package, profile, feed, physical-node or stable-release change occurs. See
[the planning contract](COORDINATOR-JOURNAL-READS.md#planning-snapshots-and-checkpoints-development-verification-pending).

## Raw-input uncertainty: source verification pending

Source review found that a native input INSERT can outlive its coordinator
observation deadline while the resulting generic negative reply tells the node
the save was definitely refused. Earlier passing matrices and the real workflow
do not cover this ordering. They remain evidence for their tested cases, not
proof that this failure path is safe.

The candidate now arbitrates observation closure and first-write entry under the
original journal with one atomic gate. Closure before entry prohibits a later
write. Failure after entry stays unconfirmed. A new persisted input whose report
cannot be constructed also stays unconfirmed. The coordinator sends no negative
reply in that case: legacy raw-input clients interpret every negative result as
a definite refusal. Their existing bounded observation therefore reports an
unknown result and receipt-inspection guidance without replay or a wire change.
Known pre-write refusals and timely complete saves keep their existing replies.

Four added regressions cover an actual blocked SQLite INSERT committing after
observation, closure despite a stale currency check, compatible reply semantics,
and the node's existing silent-reply timeout with no reconnect replay. Hosted
verification is pending. No installed profile, model workload, public package,
feed or stable-release status changes. See
[the uncertainty contract](COORDINATOR-JOURNAL-READS.md#raw-input-save-uncertainty-development-verification-pending).

## Combined review writes and provider startup: prior matrix passed

This candidate combines the independently audited `e3a356c` review writer with
`082be69`'s explicit-provider startup fix and current documentation history.
Only the node startup file changes beyond the review-writer application source;
it is byte-identical to the separate startup candidate. All other application
files match the reviewed writer source. A fresh four-configuration matrix is
required before this combination can replace accepted development.

The startup fix skips the unrelated Ollama inventory request for explicit
llama.cpp while preserving the bounded `auto`/Ollama probe. Its real loopback TCP
regression covers zero requests, both query modes and an unavailable response.
Frozen `d8d935f` passes [all four configurations](https://github.com/eepyfishy/eef/actions/runs/46237944675):
Windows/headless has 2,012 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,983 and each Linux job has 1,911, with three ignored
tests across 20 groups. Complete logs and retained extra gates are audited. The
separate startup source `082be69` also passes its full
[matrix](https://github.com/eepyfishy/eef/actions/runs/46236449745).
These results do not cover the newly identified raw-input failure ordering
above or its fix. No matching combined application, package, installed-profile,
physical-node or stable-release acceptance is claimed. The `daf5d8a` real
workflow below covers that earlier source only; no model workload is repeated
for this integration.

## Review writer: full source acceptance, integration pending

Frozen source `e3a356c` passes
[all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46234967581):
Windows/headless has 2,011 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,982 and both Linux jobs have 1,910. Each configuration
has three ignored tests across 20 Rust groups. Complete raw logs, exact native
suite dispatch and retained extra gates are independently audited.

Origin opening, answers, revisions and clarification resolution share a separate
two-slot native writer on the original journal. Caller currency and shutdown
checks occur under journal ownership and immediately before writing or returning
an unchanged receipt. Abandoned queued work cannot write; entered work retains
its actual capacity and can still finish after observation. The five regressions
cover the complete review flow, all four contended mutations, receipt/origin
rules, expiry/cancellation, responsive shutdown and the final zero-write fence.

This accepts that source component. Combining it with the separate explicit
provider startup fix requires a new full run; matching applications/packages,
physical behavior and the remaining stable gates are separate. No installed
profile or public package/feed change occurs. See
[the writer contract](COORDINATOR-JOURNAL-READS.md#origin-review-writes-development).

## Matching applications: real raw-input and draft-inspection workflow

Accepted source `daf5d8a` and [application build 46235468602](https://github.com/eepyfishy/eef/actions/runs/46235468602)
pass a two-logical-node command workflow on one PC. Normal Defender scans pass
with definitions `1.463.520.0`. A model-free origin saves raw input, reuses its
receipt, refuses conflicting text and inspects the unchanged record. Declarative
draft inspection preserves the origin and denies another authenticated node.
Review/owner approval remain separate from one actual cached-CPU inference on
the executor. Retained origin output and an offline executor result match;
execution receipt reuse leaves one unchanged attempt.

The independent audit verifies inventories and the owned model process's exit.
Its first directory check incorrectly rejected the normal empty
`.package-use.lock`; that failed auditor is retained, and its correction checks
only the exact known control file without weakening immutable-file checks or
repeating inference. Inventory-only probes use a fixture endpoint, isolating
the owner's shared Ollama from older startup behavior. No model/application
deployment copy, installed-profile update, public package or feed change occurs.
This is matching unpackaged-application evidence, not matching physical nodes,
semantic/default-model acceptance, the later review-writer/startup-fix candidates
or stable release acceptance. See
[full scope](COORDINATOR-JOURNAL-READS.md#matching-real-command-workflow-2026-11-29).

## Unreleased development: raw input and origin draft inspection

Frozen source `daf5d8a` passes
[all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46232875902):
Windows/headless has 2,006 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,977 and both Linux jobs have 1,905. Each configuration
has three ignored tests across 20 groups. Complete raw logs, exact native-suite
order and retained extra gates pass the independent audit. The preceding
`13d52ca` raw-input source also passes its
[separate full matrix](https://github.com/eepyfishy/eef/actions/runs/46231477069).

Authenticated raw-input persistence uses a separate two-slot native worker;
origin `requests.draft_get` shares the four-slot historical reader. Original
journal, origin/area snapshots, receipt deduplication and response schemas
remain. Currency, cancellation, queue capacity, shutdown and no-write checks
are covered. Neither operation interprets input, approves work or dispatches
execution. Late entered writes still require receipt inspection.

The earlier continuous-camera failure below remains unexplained; green
successors do not establish its cause. Matching applications/packages, physical
behavior, remaining synchronous journal users and stable release acceptance
remain separate gates. Published alpha.9 and installed profiles are unchanged.
See [raw-input scope](COORDINATOR-JOURNAL-READS.md#raw-input-persistence-development)
and [inspection scope](COORDINATOR-JOURNAL-READS.md#origin-draft-inspection-development).

## Raw-input first source: camera failure retained

Source `70b7531` moves authenticated raw-input persistence to a separate bounded
native journal worker. Four regressions cover receipt/origin preservation,
cancellation and expired queued work, capacity retention, shutdown during
contention, and the final pre-write fence. No interpretation or execution starts
at this stage. Formatting, naming and backend dependency checks pass locally
without Rust compilation.

[The full source run](https://github.com/eepyfishy/eef/actions/runs/46193030361)
fails Windows/headless in the existing native continuous-camera integration:
five events are retained before the coordinator becomes interrupted/unknown.
The cause is unproven. Both Linux configurations pass 1,902 tests and
Windows/dashboard passes 1,974, with three ignored tests in each. All four new
raw-input regressions pass; this does not override the failed full matrix.

Failure-only camera observations now cover interrupted outcomes as well as
timeouts, using the exact original receipt and fixture markers, and enable the
existing driver warning target. No deadline, event count, completion requirement
or no-retry rule is relaxed. The unused synchronous raw-input setup helpers are
restricted to test builds. Successor source acceptance is recorded above. Application
build `46194092737` succeeds for `70b7531`, but its artifact remains unexecuted
because full core acceptance failed. No installed profile, package or feed changes.
See [scope](COORDINATOR-JOURNAL-READS.md#raw-input-persistence-development).

## Unreleased development: execution refusals before storage

Shipping engines now return the existing `ExecutionGrantRequired` refusal for
legacy create/resume before consulting job history. Unknown operations also
fail before lookup. The actual owner-handler contention regression includes
existing/missing/empty IDs and the origin-scoped engine entrypoint, checks wall
time as well as worker admission, and retains zero-write assertions.

Frozen source `42e7c92` passes [all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46192061069).
Windows/headless has 1,999 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,970 and both Linux jobs have 1,898. Each configuration
has three ignored tests across 20 groups. Raw logs and native suite/gate markers
are audited. Newer raw-input application code needs its own acceptance; this
source result does not cover it. Matching packages, physical behavior and general
journal responsiveness remain open. See
[scope](COORDINATOR-JOURNAL-READS.md#execution-refusals-before-storage-development).

## Real model workflow: distinct model-free input and CPU executor

Frozen source `3877f46`, core run `46167808003`, and application build
`46171264084` pass an isolated real-generation workflow through two independently
enrolled logical nodes on one PC. Model-free input, directional discovery,
pinned TLS, concrete request review, separate owner approval, generation on the
selected executor and retained output retrieval all use commands without a UI.
The existing small GGUF/runtime are reused without downloads or model copies.

One grant completes. Exact execution receipt reuse leaves the plan, attempt and
last-workload observation unchanged. A separate offline executor read matches the
origin's retained report after shutdown. Independent evidence and integrity
checks pass, and no fixture application/model-server processes remain observed.
Earlier observer failures and the separate cold Ollama failure below remain
retained. See [test settings, timing and limits](MODEL-LIFECYCLE.md#distinct-input-node-real-cpu-workflow-2026-11-29).

This does not validate semantic interpretation, automatic model setup, physical
two-PC behavior or the newer job-ID correction. No installed profile, public
package, update feed or stable-release status changed.

## Real model workflow: cold finite-grant failure retained

Frozen source `3877f46` applications from build `46171264084` ran an isolated
two-logical-node text workflow with the existing local Ollama model. Independent
pinned connections, a model-free origin, explicit review and separate owner
approval reached one real inference. The cold call exceeded the finite grant's
30-second bound. The job was retained as interrupted with an unknown attempt,
no resume, and an independently readable `grant_deadline_exceeded` final report
with no result data. No retry or successful inference is claimed.

This exposes a remaining cold-start usability gap. Interpreter timing overrides
do not extend finite grants; the test changed no limits, installed profiles,
models, releases or update feeds. Fixture application processes were observed
gone, while the existing shared provider was left running. See
[evidence scope](INFERENCE-TIMING.md#real-finite-grant-observation-2026-11-29).

## Unreleased development: retained job-ID compatibility

Generic pause, Stop, its human-readable acknowledgement, and removal now reuse
the existing node command contract for 1-128 ASCII letters, digits, hyphens and
underscores. The stricter compact-UUID rules still apply to draft/review records,
grants and receipts. A regression exercises real retained non-draft jobs,
including a maximum-length ID, through encoding and the native controls.

Frozen source `a864a7e` passes [all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46172924563):
Windows/headless has 1,999 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,970 and both Linux jobs have 1,898. Each configuration
has three ignored tests across 20 groups. Raw logs and the exact native suite
list were audited. The earlier source's cancelled run is retained separately.

Matching application builds, packages and physical acceptance remain pending.
This correction adds no execution authority or stronger remote Stop guarantee
and is absent from the published alpha.9 installers. See
[scope](COORDINATOR-JOURNAL-READS.md#retained-job-identifiers-development).

## Unreleased development: bounded job pause and removal

Owner HTTP and authenticated origin-node pause/removal now share a separate
two-slot native history-control worker, preserving the existing journal, origin
matching, state/lineage checks, view redaction and response shapes. Origin and
caller currency are checked under journal ownership. Abandoned queued work is
discarded; actual native work keeps its slot after caller cancellation. Stop's
reserved admission and historical reader capacity stay independent. An entered
write can finish after observation ends, so callers must inspect before retrying.

Frozen source `3877f46` passes [all four CI configurations](https://github.com/eepyfishy/eef/actions/runs/46167808003):
Windows/headless has 1,998 passing Rust tests and all 41 native suites;
Windows/dashboard has 1,969 passing tests and both Linux jobs have 1,897. Each
has three ignored tests across 20 groups. Three new focused regressions and the
extended actual public-handler test cover contention, cancellation, queued
expiry, capacity, ownership/state rules and zero late writes. The first source
failed compilation in an existing ignored profiling fixture; its missing queue
initializer was corrected, and that failed run remains separate evidence.

This is source acceptance. Matching packages and physical acceptance remain
pending; published alpha.9 does not contain this increment. Creation, resume and
remaining synchronous callers still need separate integration. It adds no
execution, stronger remote Stop, principal verification or OS isolation guarantee.
See [scope](COORDINATOR-JOURNAL-READS.md#pause-and-removal-development).

## alpha.9 installation-lifetime packages

Published [v0.4.0a9](RELEASE-0.4.0a9.md) packages clean source `c179ce2` as
`0.4.0-alpha.9`. The source matrix and hosted release application build pass.
Both exact installers pass isolated fresh installation, real alpha.8 upgrades
with settings preserved, complete immutable inventories, six production
installation-lifetime cases with real versioned services, actual interruption
with startup refusal and normal retry recovery for both roles, and full native
wizard installation. A final independent audit verifies 102 retained evidence
files and four copied validators after the successful temporary payloads are
removed. Earlier same-version fixture refusal and collector failures remain
retained separately; they do not count as passes.

Runtime import probes and local Defender scans pass with definitions
`1.463.507.0`. GitHub reports exactly two uploaded installer assets with the
tested hashes. The release is an opt-in prerelease; both automatic feeds remain
paused and unchanged. The installers are unsigned, and second-PC Defender,
matching physical workloads and the remaining stable gates are unaccepted.
The installed apps and remote node were unchanged by this publication.

The newer bounded task-history increment below is verified on the development
branch and is not included in the frozen alpha.9 source. See the
[package acceptance scope](EXE-SETUP-ROLLBACK.md#alpha9-production-package-verification).

## Unreleased development: bounded legacy owner task history

The owner `GET /api/tasks` route now shares the existing four-slot historical
journal reader and five-second observation deadline. A blocked journal read
keeps its actual capacity and journal ownership after caller cancellation. The
existing complete `plans` response is preserved; this adds no origin-node
command, execution authority or new output disclosure path.

Frozen source `9604ced` passes [all four hosted configurations](https://github.com/eepyfishy/eef/actions/runs/46109575905).
Windows/headless has 1,995 passing Rust tests, three ignored and all 41 native
suites; Windows/dashboard has 1,966 passing tests and both Linux jobs have 1,894.
The extended public-handler regression checks task history together with job
get/list under an actually held journal, timer progress, shared capacity,
cancelled-reader ownership, unchanged responses and zero writes. Formatting,
naming and backend dependency checks also pass locally, without Rust compilation.

This change is not in the frozen alpha.9 installer candidate at `c179ce2`.
Matching packages, physical acceptance, mutating job controls and remaining
synchronous journal callers are still open. See [scope](COORDINATOR-JOURNAL-READS.md#legacy-owner-task-history-development).

## Unreleased development: shared installation use during service lifetime

Services now acquire shared installation access before handoff and retain it
outside the async runtime. Normal setup requires exclusive installation access
before recovery or payload changes, then releases it before application launch.
The per-configuration service locks and the separate update lock keep their
existing roles. Payload and journal paths reserve the new persistent control
filename. This guard applies to cooperating new builds, not published alpha.8.

The local installer crate passes 81 tests with one ignored. Frozen source
`e5be8b1` passes [all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/46018033863).
Windows/headless passes 1,995 Rust tests with three ignored and all 41 native
suites; Windows/dashboard passes 1,966 tests and both Linux jobs pass 1,894.
The new native fixture exercises two actual versioned services per role using
separate profiles, setup refusal until the last exits, and subsequent synthetic
setup. Existing startup, rollback, package inventory and staging gates also pass.
The first CI run failed because the fixture put its mock installer above its
installation directory; dedicated-directory validation correctly refused it.
The corrected fixture uses a separate sibling downloads directory.

Matching production packages and physical-node acceptance remain pending.
Existing installed apps, the remote node, published alpha.8 assets and update
feeds are unchanged by this increment.
See [scope](EXE-SETUP-ROLLBACK.md#unreleased-development-service-lifetime-and-setup-ownership).

## alpha.8 packages and physical older-node compatibility

Clean source `f74943bc77b58410779501354f2ae4baad4498d8` packages the accepted
schedule Stop and public job inspection increments as `0.4.0-alpha.8`, with
optional owned package staging on another drive. Its full local workspace run
passes 1,951 tests, with three ignored across 20 groups.
[All four hosted jobs pass](https://github.com/eepyfishy/eef/actions/runs/45926840326):
Windows/headless has 1,980 Rust tests, three ignored and all 40 native suites;
Windows/dashboard has 1,951 tests; both Linux jobs have 1,879. Raw logs retain the
extra native gates and the new 12-case staging check.

Both exact role installers pass fresh/alpha.6 upgrades, configuration
preservation, complete immutable inventories (54 coordinator files and 2,288
node files), actual packaged-process interruption, pending-setup startup refusal,
normal retry recovery and full native wizard installation. The wizard validators
were copied unchanged and hash-verified into temporary storage on another drive.
The first summary collector rejected the harness's product-prefixed version
strings; its failed summary remains retained. A corrected collector independently
reconciled the successful installer reports and ran the remaining cases. An
earlier build failure from a missing generated SQLite cache file also remains
retained; rebuilding that package's cache resolved it without source changes.
Local Defender definitions `1.463.488.0` pass both finished installers. This is
neither code signing nor second-PC Defender acceptance.

After a verified backup, the real local coordinator was updated normally to
alpha.8. Its source and 54 immutable files match the package; owner configuration
and database are preserved. With a separate fresh test database, the known
physical alpha.6 node completed accepted registration before and after a test
coordinator restart: each round has one connected node, one accepted registration,
zero pending registrations and three successful authenticated `system.ping`
samples. Both rounds also exercise the public job listing against the empty
fresh store. Coordinator runtime IDs differ across the restart. Existing firewall
rules and pairing were reused; no remote update, restart or permission change was
requested. Owned test coordinator processes were stopped afterward.

This accepts older-node compatibility only. Matching alpha.8 two-PC permissions,
retained jobs, real models/media, updater/firewall lifecycle, disk-full/power-loss
and remaining stable v0.4.0 requirements are open. Automatic update feeds remain
disabled and exclude prereleases. See [release scope](RELEASE-0.4.0a8.md) and
[physical acceptance](TWO_PC_TEST.md).

## In development: basic public job inspection

Owner HTTP job list/get and authenticated origin list/find/get/output now use
the existing four-slot native journal reader with its original-store ownership
and a five-second observation deadline. Origin filtering, explicit output
selection, validation and response JSON are unchanged. Mutating job operations
cannot enter this adapter; a busy reader has no synchronous fallback.

Three focused regressions pass: actual public handlers with a held journal,
cancelled-reader capacity retention, and matching owner/origin/output views with
control rejection and zero writes. Initial fixture setup failures exercised the
existing fresh-state and matching-origin rules; their logs remain failed evidence.
Frozen source `65cae5e` passes the full local workspace/all-target run: 1,951 tests
with three ignored across 20 groups. [All four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/45921897326)
also pass. Raw logs confirm 1,980 Windows/headless Rust tests with three ignored,
all 40 native suites and retained extra gates. Windows/dashboard passes 1,951;
both Linux jobs pass 1,879. Matching-package acceptance is pending. Installed
apps and the remote node are unchanged by this increment. This adds no principal
or information-flow enforcement and does not complete general shared-lock
responsiveness. See [read scope](COORDINATOR-JOURNAL-READS.md#basic-public-job-inspection-development).

## In development: owner schedule Stop persistence

Source `1f8226a` moves the complete owner schedule Stop operation, including its
linked-job stop and result readback, to one separately admitted blocking worker.
It preserves the existing journal, revision/receipt checks and no-replay rules.
An async caller deadline does not release the actual operation's capacity or
claim that a native write ended. Shutdown drains that ownership, and late results
cannot become current confirmations.

The focused automation suite passes 82 tests with one ignored opt-in profiler.
The frozen local workspace/all-target run passes 1,948 tests with three ignored
across 20 groups, including actual journal contention through the public command,
busy admission, exact receipt reuse, queued cancellation, timeout and shutdown
observations. [All four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/45919830204)
also pass. Raw logs confirm 1,977 Windows/headless Rust tests with three ignored,
all 40 native suites and retained extra gates. Windows/dashboard passes 1,948;
both Linux jobs pass 1,876. Matching packages and physical acceptance remain pending.
The installed local coordinator and older remote node were unchanged by this
increment. General shared-lock responsiveness and physical strong stop remain
separate work. See [exact scope](AUTOMATION-SCHEDULES.md#owner-schedule-stop-worker-development).

## Verified development checkpoint: setup packages and older-node connectivity

Clean source `4f97604` passes
[all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/45835216741).
Windows/headless passes 1,973 Rust tests with three ignored, all 40 native suites
and the retained extra gates. Windows/dashboard passes 1,944 tests; both Linux
jobs pass 1,872. The Windows packaging gate includes the 16 bundled-Python checks.
The subsequent verifier-only `c46274b` also passes
[the complete matrix](https://github.com/eepyfishy/eef/actions/runs/45841262150).
It fixes normal native stderr being treated as a validator failure, with explicit
success, nonzero-exit and timeout checks. Application and package bytes are unchanged.

Matching `4f97604` installers pass fresh installation, actual alpha.6 upgrades,
full immutable inventories, native wizard installation and interruption/recovery
for both roles. Actual interrupted executables refuse startup before reading
configuration; an ordinary installer rerun repairs setup and preserves owner
settings and unrelated data. The original failed Python destination and a deeper
destination pass normal installation, native imports and offline runtime probes.
See [package evidence and hashes](EXE-SETUP-ROLLBACK.md#matching-package-acceptance-for-4f97604).

The real local coordinator was upgraded from the verified installer, preserving
its configuration and backing up its database. Against the existing physical
alpha.6 node, it passes five authenticated probes and a subsequent coordinator
restart with accepted registration and three further probes. An initial route-map
check was too weak to prove accepted registration; the stricter observation checks
the gateway registration counters. Typed permission inspection remains unconfirmed;
published alpha.6 lacks its newer control contract. No remote permission, update,
restart or workload was sent. See [physical compatibility scope](TWO_PC_TEST.md#physical-older-node-compatibility-2026-11-27).

These are internal alpha.7 development packages. Matching-candidate two-PC,
real-model/media/resource/stop, default interpreter quality/bootstrap, MSI rollback,
signing/Defender reputation and remaining core-roadmap gates stay open. Stable
v0.4.0 is not accepted; no release or update feed changed.

## In development: deep bundled-Python imports

Matching `59a9f43` packages built successfully and passed local Defender scans
and shallow isolated startup/media probes. Full installer validation then failed
at a deeper node destination: `_cffi_backend` could not load. The actual installed
node's offline doctor also failed Pillow, sounddevice and soundfile imports.
That package run is not accepted; neither real installation nor the remote node
has been updated from it.

Development packaging now prefixes existing bundled import paths and provides
a bundle-local compatibility implementation of pywin32's two DLL-loader
functions. It keeps bounded complete loaded filenames instead of truncation,
with the existing search flags and image lifetime. Sixteen focused checks pass,
including a real Windows API observation. A deeper copied runtime preview passes
both import orders for eight modules and native kernel-event interoperability.
The donor's complete immutable inventory remains unchanged. These checks do not
replace a rebuilt package, the original failing destination or physical tests.
See [failure, implementation and remaining scope](EXE-SETUP-ROLLBACK.md#deep-bundled-python-imports-development-investigation).

## In development: read-only setup admission before startup

Both service entrypoints now inspect the shared version-1 setup journal before
selected-package handoff and startup writes. Uncommitted, invalid or wrongly
bound evidence refuses a new service. Validated committed cleanup remains
usable with a warning; the application preserves the journal and backups.
Help, version and offline package inspection remain available.

Local checks pass 73 installer tests with one explicit-input compatibility test
ignored in the ordinary run, including the existing 16 forced-termination cases.
The node library passes its five focused setup checks with the same fixture
test ignored in its ordinary run.
That ignored check passed separately against four persisted journals from the
previous `afc2f2f` writer, with recorded file hashes unchanged. Twenty native
cases pass against the rebuilt applications, including direct versioned launches.
The test reproduced the preceding coordinator build starting despite an
uncommitted journal. Checkpoint `2026e65` passes
[all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/45822626943).
Raw logs confirm 1,973 Windows/headless Rust tests with three ignored, all 40
native suites and the retained extra gates. Windows/dashboard passes 1,944 tests;
both Linux jobs pass 1,872. The newer Python packaging changes above require
their own validation.

This is a point-in-time startup check, not protection for already running or
older executables, a lifetime lock, power-loss durability or a security boundary.
Matching full-package, physical and stable-release acceptance remain open. See
[behavior and verification scope](EXE-SETUP-ROLLBACK.md#service-startup-during-pending-setup-development).

## In development: matching Windows packages and setup recovery

Source `afc2f2f` passes
[all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/45783765642).
Reconciled Windows/headless logs contain 1,964 passing Rust tests with one
ignored, all 39 native suites and the retained extra gates. The local default
workspace passed 1,935 tests with one ignored. Two added Windows regressions
reproduced and fixed staging/probe failures in deep directories.

Matching Windows application and installer packages passed fresh installation,
actual alpha.6 upgrades, complete immutable inventories, startup/configuration
preservation, native wizard flows and forced-termination recovery through an
ordinary rerun. The original failing node folder also passed without shortening
it or changing Windows policy. Installed binaries passed headless private
enrollment with two logical nodes, explicit restart consent and no replay after
a lost reply. See [exact installer evidence and artifact digests](EXE-SETUP-ROLLBACK.md#matching-package-acceptance-for-afc2f2f).

This is development acceptance on one Windows PC. The packages retain internal
version `0.4.0-alpha.7`; no release, feed or physical-node update is implied.
Startup with pending setup, physical two-PC/model/media/resource/stop checks,
default interpreter quality/bootstrap, power-loss/disk-full and other filesystems,
production MSI rollback, signing/Defender reputation and remaining core-roadmap
gates stay open. Stable v0.4.0 is not accepted.

## In development: model placement and workload authoring

Source `94847dd` passed all four jobs. Windows/headless passed 1,893 Rust
tests with one ignored across 18 groups and all 37 native suites. The command
fixtures confirm fresh cold-RAM hints, owned startup and vision decode
observations, and a read-only duration estimate. Full workload timing still
requires real models and physical nodes.
[Duration and placement evidence](https://github.com/eepyfishy/eef/actions/runs/44480368827)

Sources `2354103` and `21fc617` each passed the same four-job matrix with 1,894
Windows/headless Rust tests, one ignored, and all 37 then-required native suites.
This covers per-model idle policy in the workspace tests and the typed authoring
overlap regression. The separate lifecycle-policy command fixture was outside
those 37 suites and is now required by the hosted workflow. The intermediate
`aed8c1f` run failed one Windows workspace case after it retained interrupted
microphone work without a stop acknowledgement. Loaded continuous stop remains
open. [Idle policy workspace](https://github.com/eepyfishy/eef/actions/runs/44482371651)
· [Authoring workspace](https://github.com/eepyfishy/eef/actions/runs/44484142705)
· [Intermediate failure](https://github.com/eepyfishy/eef/actions/runs/44483282539)

## In development: final reports and owned-model startup observations

Source `ae3d324` passes all four jobs in
[run 44474685923](https://github.com/eepyfishy/eef/actions/runs/44474685923).
Windows/headless passed 1,889 Rust tests with one ignored across 18 groups and
all 37 native suites. The scoped changes move one-shot final persistence to a
bounded native worker and omit heartbeat collection time from placement scores.
The public camera and microphone stop cases still pass. See the
[final report contract](EXECUTION-GRANTS.md) and [heartbeat scope](HEARTBEAT-TELEMETRY.md).

Source `fe1565c` passes all four jobs in
[run 44475879319](https://github.com/eepyfishy/eef/actions/runs/44475879319).
Windows/headless passed 1,890 Rust tests with one ignored across 18 groups and
all 37 native suites. A public model inventory fixture confirms a bounded eager
startup sample and per-slot Windows job commit under a synthetic provider.
See the [startup observation contract](MODEL-METADATA.md#observed-owned-model-startup-development).

## In development: owned private camera vision transport

Source `1528fcf` passes all four hosted jobs in
[run 44438746327](https://github.com/eepyfishy/eef/actions/runs/44438746327).
Windows/headless passed 1,886 Rust tests across 18 groups with one ignored and
all 37 native suites. The raw log confirms the public camera and microphone
stop cases with real descendant process handles and synthetic capture providers.
Origin and owner status agree on the original grant and session. The executor
cannot read that status as another origin. The preceding driver `a60e934`
passes its own exact-source audit and all four jobs in
[run 44437458182](https://github.com/eepyfishy/eef/actions/runs/44437458182),
including the held root/descendant checks and reservation reuse. The original
v1 stop receipt still confirms intent only. See the [scoped stop evidence](PROCESS-STOP-OBSERVATION.md#one-shot-camera-and-microphone-capture-development).

Source `5976d3d` passes all four hosted jobs in
[run 44436626483](https://github.com/eepyfishy/eef/actions/runs/44436626483):
1,884 Windows/headless Rust tests across 18 groups with one ignored, all 37
native suites and retained additional gates. Exact-source and raw-log review
accepts the bounded initial journal read in `stop-status`. The original
snapshot and executor reads share its five-second observation budget.

Source `d0b379c` passes all four hosted jobs in
[run 44435420551](https://github.com/eepyfishy/eef/actions/runs/44435420551).
Windows/headless passed 1,883 Rust tests across 18 groups with one ignored, all
37 native suites and the retained additional gates. Exact-source and raw-log
review accepts the bounded native journal worker for public job stop intent.
Four regressions cover origin checks, original runner retirement, abandoned
waiters, capacity, and real SQLite contention. The public process and paired
audio checks still pass. This checkpoint covers the initial stop intent only.
Physical stop and stable release acceptance remain open. See the
[public stop intent contract](GRANT-STOP.md#public-stop-intent-persistence-development).

Source `117c750` passes all four hosted jobs in
[run 44318762717](https://github.com/eepyfishy/eef/actions/runs/44318762717):
1,879 Windows/headless Rust tests, one ignored across 18 groups, all 37 native
suites and retained extra gates. Scoped source/raw-log review accepts bounded
native one-shot stop reservations, receipt persistence and retained-intent reads.
Seven added regressions cover actual journal contention, cancellation, expiry,
capacity retention, runtime loss, exact immutable history and a latched first
attempt. Unrelated notifications cannot retry failed stop admission. The original
public process-stop and paired-audio commands, CPU and console gates remain
passing. This changes no grant/schema or physical-stop promise; initial public
cancellation and other synchronous journal callers remain separate work. See
[the delivery contract](GRANT-STOP.md#bounded-coordinator-delivery-persistence-development).

Preceding `ca02222` also passes its four-job
[run 44318078178](https://github.com/eepyfishy/eef/actions/runs/44318078178),
including 1,878 Windows/headless Rust tests and the native gates. Source review
identified that an unrelated stop notification could retry failed metadata
admission. That source was superseded before acceptance; `117c750` adds the
in-memory first-attempt latch and its seventh regression. Passing the earlier
tests alone did not establish this behavior.

Source `cfea8cc` passes all four hosted jobs in
[run 44311686952](https://github.com/eepyfishy/eef/actions/runs/44311686952):
1,872 Windows/headless Rust tests, one ignored across 18 groups, all 37 native
suites and retained extra gates. Scoped immutable-source/raw-log review accepts
optional hard CPU rate ceilings per owned Python job, set and read back before
spawn. Actual root and descendant interpreters report the selected rate; native
commands preserve other budgets, local consent, runtime/digest fences, uncertain
replies without retry, and separate restart application. Metadata inspection after
restart reports its applied cap. Defaults preserve legacy reports and digests.
This accepts bounded Windows mechanisms and synthetic command behavior, not
measured throughput, aggregate node allocation, GPU control, adaptive reclamation,
physical owner hardware or stable release. See
[scope and compatibility](PYTHON-BRIDGE.md#optional-cpu-rate-ceiling-development).

The preceding CPU source `71e43bc` fails all four jobs in
[run 44310982002](https://github.com/eepyfishy/eef/actions/runs/44310982002):
two native fixture initializers omitted the new optional limit field. The
corrected source preserves their previous unset CPU behavior with struct defaults.
The failed compiler evidence remains failed; it was not retried unchanged.

Source `50741ad` passes all four hosted jobs in
[run 44301576706](https://github.com/eepyfishy/eef/actions/runs/44301576706):
1,863 Windows/headless Rust tests, one ignored across 18 groups, all 37 native
suites and retained extra gates. Scoped immutable-source/raw-log review accepts
exclusive-console standard-handle clearing, failure restoration and preservation
of redirected command I/O. An actual owned-console helper verifies null slots
and an unchanged new-file sentinel after stdout/stderr writes. Both real service
executables pass live API/process/no-console checks with empty panic reports.
The shared interruption helper preserves explicit controls on a failed listener;
normal interruption retains existing cleanup. Opt-in panic reports pass a real
synthetic panic exit, bounded/redacted location and existing-file preservation.
All model/vision command and no-replay gates remain passing. This accepts Windows
mechanics and synthetic command composition, not physical media/model quality,
measured resource allocation, general strong stop or stable release. The earlier
code-101 exit still has no proven cause.

Source `214b6aa` passes all four hosted jobs in
[run 44235567267](https://github.com/eepyfishy/eef/actions/runs/44235567267):
1,856 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and retained extra gates. Scoped immutable-source/raw-log review accepts
separate node-local exchange-capacity hints, exclusion of full gates from new
model routes, restoration without reconnect, and preservation of admitted
interpreter authority. Same-session refreshes do not replay connection automation.
Read-only route reports distinguish matching full gates from no matching model,
respect existing filters and retain unknown legacy capacity. Held Ollama and
owned llama.cpp command checks retain context, controls, uncertainty and no replay.
These are synthetic exchange/command guarantees, not measured physical resources,
provider-side stop proof, real model/camera quality or stable release acceptance.
See [the registration contract](MODEL-METADATA.md#busy-placement-hints-unreleased).

Newer panic-observation source `14be628` fails the native shell gate in
[run 44237138554](https://github.com/eepyfishy/eef/actions/runs/44237138554):
the original quiet eef node is live, but its report file contains ordinary startup
logs instead of JSON. Interruption-handling source `601213f` has the same failed
gate for a live quiet coordinator in
[run 44238576539](https://github.com/eepyfishy/eef/actions/runs/44238576539).
Both workspace gates pass, including the controlled signal/record tests, and the
synthetic panic child passes; neither source has full native acceptance.

The accepted correction clears exclusively owned console standard-handle slots
before detachment, preserving inherited terminals and redirected streams. Checked
entrypoints propagate failure; no old console handle is manually closed. Three
fault/order tests and the native console/new-file sentinel case accompany the
original live/no-console and strict report checks at the `50741ad` checkpoint above.
See [handle contamination and evidence](SERVICE-STARTUP.md#standard-handle-detachment-correction-development).

Earlier busy-placement source `c9ac8f4` remains failed in
[run 44233145113](https://github.com/eepyfishy/eef/actions/runs/44233145113):
the original quiet node exits with code 101; its redirected diagnostic stays live
and does not explain that exit. The later observed log contamination is a real
separate defect, not proof of that earlier panic's exact cause. No unchanged run
was replayed. The separate console-listener correction preserves management on
setup failure and ordinary graceful interruption; its scoped full hosted
acceptance is recorded at `50741ad` above. See
[startup investigation](SERVICE-STARTUP.md#quiet-startup-investigation-development).

Read-only model admission source `7551fb0` passes all four hosted jobs in
[run 44227169903](https://github.com/eepyfishy/eef/actions/runs/44227169903):
1,852 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and retained extra gates. Scoped review accepts owner observations of
the applied limit and occupied/free exchange slots without acquiring capacity
or contacting a provider, consistency/runtime/policy checks, forgery rejection
and no invented zero use for a missing engine. Owned vision commands exercise
empty/full/released counters. This does not establish provider execution or
resource use, and it predates the separate placement-hint extension accepted above.

Source `9b6dfa5` passes all four hosted jobs in
[run 44157667334](https://github.com/eepyfishy/eef/actions/runs/44157667334):
1,852 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and retained extra gates. Scoped source review accepts the optional
owner-configured node-local ceiling shared by text/vision/preload exchanges,
immediate refusal without a provider call/load/pin while full, and capacity
release after completion, HTTP failure or cancellation. Owner commands retain
runtime/approval/revision fences and saved/applied separation; explicit restart
applies the ceiling. This is managed-exchange admission, not measured resource
allocation or proof that canceled provider-side work stopped. See
[the policy contract](MODEL-LIFECYCLE-POLICY.md#node-local-model-request-ceiling-unreleased).

Source `7f31139` passes all four hosted jobs in
[run 44148059639](https://github.com/eepyfishy/eef/actions/runs/44148059639):
1,849 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and the retained extra gates. Scoped review accepts the synthetic lost
model reply in both same-node and distinct-node layouts. The provider receives
one request, then closes the connection; results stay interrupted/unconfirmed
with one retained intent and no analysis text. Result/receipt reads repeat
neither inference nor capture, and node controls remain available. This does
not establish recovery from termination of a separate model process.

Owned llama.cpp command source `fbd45b8` passes all four jobs in
[run 44154062919](https://github.com/eepyfishy/eef/actions/runs/44154062919):
1,849 Windows/headless Rust tests, all 37 native suites and retained extra gates.
Scoped review accepts owner-selected synthetic GGUF/projector files, an owned
test-only process, exact alias/local image request, active pin/unload refusal,
durable text and receipt reuse without replay. Source `f9dc49a` also passes all
four jobs in [run 44155669902](https://github.com/eepyfishy/eef/actions/runs/44155669902)
with the same counts, accepting process exit during analysis: pending retained
intent, no fabricated result, released pin, observed model error and the original
connected node runtime without reconnect or implicit model/camera replay.
These are synthetic process/command checks, not real model/camera quality,
resource allocation, general physical stop or stable release acceptance.

Source `fe3a642` passes all four hosted jobs in
[run 44141704685](https://github.com/eepyfishy/eef/actions/runs/44141704685):
1,849 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and the retained extra gates. Scoped review accepts distinct-node vision
completion/stop/restart with a model-free, camera-denied input node, explicit
directional owner disclosure and original-context result ownership. The input
node and coordinator owner also receive validated readable results by default;
`--json` is unchanged. Interrupted results stay unconfirmed, and model text is
indented with terminal control/override characters escaped. Lost model replies,
capacity/resource policies, real models/devices and stable gates remain separate.

Source `a875b15` passes all four hosted jobs in
[run 44134810348](https://github.com/eepyfishy/eef/actions/runs/44134810348),
including 1,848 Windows/headless Rust tests, one ignored across 17 groups, all 37
native suites and the retained extra gates. Its shipping-command fixture verifies
restart/reconnect after durable analysis but before source completion: retained
text with an interrupted job, unknown node evidence, one camera opening and one
model call, and no replay or job rewrite on exact receipt reuse. This accepts
the synthetic same-node input/executor restart scope; distinct-node composition,
real devices/models, capacity and stable release gates remain separate.

Another fixture separates the authenticated input node from the camera/model
executor for completion, stop and restart. It requires original-context result
delivery from an input node without a local model or camera consent, and refuses
executor-origin result requests for that job. This synthetic test does not stand
in for physical two-PC or real-model acceptance.
The initial `9b2673b` run passed all workspace configurations but its native
command fixture was refused before review: it omitted the existing directional
source-disclosure grant. The backend correctly denied access. The corrected
fixture checks that refusal first, then applies an exact owner disclosure grant
and coordinator restart through public commands. No authorization rule is relaxed;
the corrected composition is verified above at `fe3a642`. The intermediate
`c6b3566` run also passed all workspace configurations and same-node readable
result commands, then failed at that same omitted fixture approval; it is not
an overall passing run.

Source `2f9ad02` passes all four hosted jobs in
[run 44098166237](https://github.com/eepyfishy/eef/actions/runs/44098166237),
including 1,848 Windows/headless Rust tests, one ignored across 17 groups, all 37
native suites and the retained extra gates. Scoped review accepts interrupted
result reads and the shipping-executable synthetic vision completion/pending-stop
workflow. It checks explicit model/policy/review/approval, bounded text delivery,
private-image exclusion and unchanged execution receipt reuse without replay.
Final result validation retains the caller's read deadline. This supersedes
the pending verification below. Full vision restart/reconnect command composition,
placement/capacity, real models/devices and stable release acceptance remain open.

Interrupted-result core source `b16e053` passes all four hosted jobs in
[run 44096657632](https://github.com/eepyfishy/eef/actions/runs/44096657632):
1,848 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and the retained extra gates. Scoped review accepts bounded historical
inspection, authenticated node reads, origin/grant checks and offline coordinator
metadata without completing or reconciling an interrupted job. Its assembly
deadline and positive executable follow-up are verified above at `2f9ad02`.
Older pending notes below retain their original checkpoint meaning.

Exact source `e2f269b` passes all four hosted configurations in
[run 44090075565](https://github.com/eepyfishy/eef/actions/runs/44090075565).
The complete Windows/headless log verifies 1,845 Rust tests, one ignored across
17 groups, all 37 native suites and the retained extra gates. Scoped source
review accepts typed vision authoring, separate protocol negotiation and the
synthetic command-service completion path, including offline checkpoint reads.
This supersedes the pending verification below. It does not establish real-model
quality, physical input, positive binary vision execution or stable readiness;
the earlier peer-driver timeout's cause remains unresolved.

A further candidate extends `requests result` to interrupted workloads. It reads
an authenticated bounded node analysis snapshot when available and returns the
coordinator's retained metadata when it is not. It explicitly reports unknown
completion, including when the node independently retained completed evidence.
Reads neither reconcile nor resume work, and recheck the stored origin/grant
after the remote wait. New tests cover cross-page ordering, empty/pending
evidence, reconnect reads and offline coordinator result delivery. This newer
candidate still needs hosted verification.

A further shipping-command fixture covers positive vision completion and owner
stop during a pending model request, with explicit owner model/policy selection,
origin review, approval, read-only output and execution receipt reuse. It is
synthetic and pending hosted verification. Result assembly also preserves the
original read deadline through final validation; expired reads cannot return
late success. No command, application or device was run locally for these checks.

A new Windows native command-service case joins review/approval, the real
coordinator issuer, pinned node execution and durable result delivery, including
lease renewal, originating-node output and checkpoint reads after the executor
disconnects. It also checks exact execution receipt reuse, result origin and
private-data exclusion. It uses synthetic camera/model dependencies and awaits
hosted verification; physical/model quality and stable acceptance remain open.

The next command candidate adds `eefn requests submit-vision`, with explicit
applied model/backend/digest, prompt and bounded source/image/text settings.
It uses existing origin-owned review/compilation without a JSON file or any
capture, inference, model loading, permission or execution effect. Defaults fit
fresh result policy; owner limits are never raised. A distinct review version
names the model capability while keeping older private vision records readable
and inspection-only for fresh work. Four common cases, one coordinator case,
one CLI case and native command/parser extensions await hosted verification.
The first authoring run exposed a node-side confirmation gap: workload views
still refused all model bindings and expected one-shot model parameter paths.
The validator now checks the exact nested vision model/backend while retaining
metadata and one-shot checks; substituted or missing bindings have regressions.
Both Linux jobs pass that correction at `5fb4712`. Windows/dashboard then exposed
a stack overflow in the shared source-admission fixture. The common concrete
command phase now has a heap-owned future, and the fixture bounds its nested
constructor. Ownership, cancellation, thread stack limits and command behavior
are unchanged. A 64 KiB future-size regression and the actual admission cases
must pass on the corrected hosted candidate before accepting this path.

Negotiation source `9e47e6f` passes both Linux jobs but is not accepted: Windows
dashboard hit an existing peer-driver test's eight-second observation deadline
in [run 44081245690](https://github.com/eepyfishy/eef/actions/runs/44081245690).
The timeout occurred after registration, during the transfer driver. Its cause
is unresolved. Failure-only bounded state diagnostics are added; original
driver, grant and test deadlines are unchanged. Windows/headless also failed to
compile the new vision fixture: the issuer needs a standard-library `Instant`,
while the inherited test import selected Tokio's type. The fixture now uses the
explicit standard-library clock; no production deadline changes. The new native
vision execution case remains unaccepted pending a corrected hosted run.

The next transport candidate separately negotiates vision definition/offer/report
versions, owner policy and current runtime, with required journal, stop and
retained-analysis read support. Current camera/model readiness updates the same
authenticated connection. Metadata wire shapes remain unchanged, and neither
offer version can substitute for the other. Five common cases and one Windows
native credential/TLS synthetic camera/model execution case await hosted tests.
JSON-free vision authoring, placement/capacity, interrupted outcomes and complete
public workflow acceptance remain open.

Exact source `9603e47` passes all four jobs and retained raw gates in
[run 44003140181](https://github.com/eepyfishy/eef/actions/runs/44003140181):
1,831 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and extra gates. This accepts historical result transport, coordinator
persistence and passive generic review under synthetic fixtures. It does not
accept real models, physical inputs or stable release readiness.

The next coordinator candidate preserves vision model/backend bindings and the
reviewed schema through issuance, reserves complete result storage before work,
and requires matching events and completed analysis history before checkpointing
success. Existing result commands read that checkpoint for the original origin,
including while the executing node is offline. Four coordinator cases and
legacy metadata-result checks await hosted verification. The result-read
fixture's stale runtime advertisement is corrected without relaxing its fence.
Generic source review now selects the authenticated vision snapshot while
retaining its execution refusal; payload-bound results require their metadata
summary. These extensions await hosted verification.
Compatible vision execution negotiation, placement, JSON-free authoring and
full public command/network acceptance remain open.

Exact source `943b67b` now passes all four jobs and scoped source/raw-log review in
[run 43991650485](https://github.com/eepyfishy/eef/actions/runs/43991650485):
1,821 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and retained extra gates. This accepts the private admitted runtime and
passive commands under synthetic devices/models. The earlier unexplained quiet
startup exit did not recur, but its cause remains unresolved.

The next result-delivery candidate adds bounded, separately negotiated historical
analysis reads and complete-history validation on the existing credential/control
transport. Six common cases cover paging, scope/checksum substitution, pending
history, cross-page validation and authenticated reads without restoring work.
The admitted native fixture also checks the resulting completed-history value.
These changes await hosted verification; public vision job commands and result
persistence still need integration. No real model, physical or release acceptance
is implied by these component checkpoints.

The next command candidate adds passive local/coordinator `vision-sources`
inspection, reporting camera/model bindings, explicit owner approval and pending
restart differences. Inspection neither probes the provider/device nor changes
permissions; configured readiness is separate from installed-model and physical
readiness. Six source and two CLI regressions plus extensions to existing
authentication/control/native tests await hosted verification. Automatic vision
source selection and network execution remain disabled.

The private admitted vision driver now joins camera ownership, consumed leases,
durable analysis intents/results and version-three completion evidence. A separate
owner opt-in is required and clearing workload sharing clears that approval.
Original policy/source epochs prevent revocation followed by configuration
restore from reviving old work. Quiet input makes no model request; incomplete
calls remain uncertain. Four policy and five native composition tests are added;
hosted verification is pending. Source/network negotiation, placement and public
job/result commands remain required. This is not stable-release acceptance.

The next vision workload candidate binds a distinct reviewed definition to
bounded model/image/call scope and adds analysis intent/result storage in the
existing grant journal. Intent acknowledgments follow durable commit; pending work
cannot be replayed, and retained counters/checksum prefixes detect missing or
changed rows. Aggregate metadata and encoded result reservations share owner
limits. Twelve definition/journal regressions are added. Corrected source
`ac1717c` passes all four hosted jobs in
[run 43906598633](https://github.com/eepyfishy/eef/actions/runs/43906598633), with
1,804 Windows/headless Rust tests, one ignored across 17 groups, and all retained
native/command gates. That result covers the scope/journal component, not the
later private runtime. Network execution remains disabled pending compatible
source/transport negotiation, placement and public command integration.

The [local event vision work](LOCAL-EVENT-VISION.md) now has a separate single-open
motion/image iterator and bounded private start/ack pipe. Image size/count/cadence
and output budgets are explicit; the old motion source and metadata host remain
unchanged. Eleven fake source tests and ten private protocol cases are wired into
the existing required native source suite. Exact source `cd7ec89` passes all four
jobs in [run 43259512674](https://github.com/eepyfishy/eef/actions/runs/43259512674),
including source/raw-log review, 1,771 Windows/headless Rust tests, one ignored
across 17 groups, all 37 native suites and the existing extra gates.

The next Rust candidate adds a private bounded image reader with start/ack pacing,
non-serializable images and exact completion, sharing the existing owned process
cleanup with metadata streams. Native tests cover held root/descendant processes,
consumer failure and original-deadline expiry. Hosted verification of that Rust
candidate passes exact-source/raw-log acceptance for `7f487b6` in
[run 43896291907](https://github.com/eepyfishy/eef/actions/runs/43896291907):
all four jobs, 1,781 Windows/headless Rust tests, one ignored across 17 groups,
all 37 native suites and the retained extra gates. The later composed
capture/model test fails the Windows workspace gate for `91951ba` and `3b6b4e2`;
those runs are not accepted. Its newline/diagnostic correction passes in `ac1717c`.
No public vision source registration or startup capture is enabled. The private
admitted runtime still needs hosted verification, and public negotiation,
placement and command integration remain required to complete the feature.

## Accepted development checkpoint: bounded interpreter command history admission

The broker's initial source/receipt lookup now uses the existing four-slot native
journal reader instead of synchronously waiting for SQLite on an async thread.
Source and history are read under one lock, with full account/policy/attempt
validation retained. This lookup includes the origin's other jobs so operation
reuse across sources remains a conflict. Ordinary source inspection stays limited
to its own job. A five-second read-phase deadline covers origin lookup, storage
and the final session/runtime fence. No source claim or model capacity is held
while this phase waits; busy or expired reads request no replacement work.

Five added regressions cover actual contention with continuing timers, deadline
and retained native capacity, origin loss during a retained read, cross-job
operation conflicts and an unrelated corrupt account. Existing queue tests also
require this reader to share capacity and refuse expired admission. Exact source
`8e36ff5` passes all four jobs in
[run 43247674035](https://github.com/eepyfishy/eef/actions/runs/43247674035),
with source/raw-log review: 1,771 Windows/headless Rust tests, one ignored across
17 groups, all 37 native suites and the existing extra gates. The coordinator
group includes all five added tests. Later exchange reads, journal mutations,
real-model/physical tests and stable-release requirements remain separate.

## Accepted development checkpoint: cooperative interpreter test checkpoint waits

The interpreter tests now wait asynchronously for native journal finalization.
The three-second bound, actual-write counter and historical assertions remain;
synchronous tests keep their existing wait. The held-journal regression requires
an async task on the same current-thread runtime to release SQLite while the
wait is pending. An additional test covers multiple writes and waiters.
Everything added to the wait machinery is test-only. Exact source/raw-log review
of `5d90895` in
[run 43240147529](https://github.com/eepyfishy/eef/actions/runs/43240147529)
confirms all four jobs pass: 1,766 Windows/headless Rust tests, one ignored across
17 groups, all 37 native suites and the existing extra gates. This does not
establish the cause of the earlier intermittent timeout.

Corrected candidate `4361a7f` passes both Linux jobs, Windows/dashboard and its
505-test Windows/headless coordinator group in
[run 43233858899](https://github.com/eepyfishy/eef/actions/runs/43233858899).
The complete run fails an existing generated-camera decoder case at 512 MiB;
all five reads and release appear in its trace, but stream completion is refused.
Its native command suites subsequently pass, including the public network flow.
This is a failed run, not acceptance of this increment. Earlier candidate
`c8d93c9` had a test-helper type error; its Linux failures and cancelled Windows
jobs remain retained. The corrected helper and camera fixture follow-up pass the
complete later run above; neither failed run is relabeled successful.

## Accepted development checkpoint: generated-camera acquisition pacing

The encoded-video fixture now waits for each preceding durable callback and then
its generated five-fps frame period before the next read. File decoding can
otherwise buffer transitions which arrive too close together after slow storage;
the existing event-rate gate correctly refuses that burst. The earlier failure's
cause is not proven. Original memory, deadlines, rate limits, complete/truncated
cases and exact completion/privacy/release assertions remain. Numeric delivered
positions are included on failure. This changes test acquisition only. Source
`5d90895` passes the complete run above, including all 1,160 Windows/headless node
tests with native fixtures enabled and none ignored or filtered out. Source and
raw-log review confirm the unchanged 512 MiB complete/truncated and default
128 MiB / 640 x 480 cases, plus the new acknowledgement-count assertion.
Production streaming/backpressure and physical acceptance remain separate.

## Accepted development checkpoint: camera decoder at command defaults

A separate native camera fixture now parses the public camera submission
defaults and attempts five generated 640 x 480 frames under the actual 128 MiB
owned-process limit. It retains the existing 512 MiB complete/truncated cases and
their durable-event, completion, privacy and single-release assertions. Exact
source/raw-log review of `bff39d3` and
[run 42944983996](https://github.com/eepyfishy/eef/actions/runs/42944983996)
confirms all four jobs pass: 1,765 Windows/headless Rust tests, one ignored across
17 groups, all 37 native suites and existing extra gates. No production limit
changes or physical/default-camera acceptance are claimed. See
[scope](CAMERA-MOTION.md).

## Verified existing checkpoint: generated camera codec

Review of source `7f1d052` and its accepted
[run 42935544215](https://github.com/eepyfishy/eef/actions/runs/42935544215)
confirms that the Windows/headless all-target test group includes the actual
OpenCV/NumPy generated-video camera fixture. All 1,159 node tests pass with none
ignored or filtered out. It verifies five decoded frames and durable motion,
three-frame truncation remaining unknown, single open/release and no image
reporting under an explicit 512 MiB test grant. No test was rerun or changed for
this review. [Camera documentation](CAMERA-MOTION.md) now records that scope;
physical capture, RTSP, default memory and VLM-trigger acceptance remain open.

## Accepted development checkpoint: complete native network input command path

The [public workflow check](NETWORK-INPUT-WORKFLOW.md#native-command-path-follow-up)
connects a model-free input node to a separately authorized interpreter node,
review/compiler, explicit owner approval, remote system-information execution
and retained result reads through the origin. It uses actual Windows commands
and pinned-TLS logical nodes with fake inference. The original native request
suite retains all cases and requires this added workflow before success.
The first candidate `f635355` failed native method preparation because its fake
model supplied a forbidden routing ID. The fixture now suggests the configured
node name; compiler and exact executor-ID assertions remain unchanged. Its Rust
jobs passed, but that failed run is not accepted. Corrected source `0871daf`
passed the Windows/headless command path in
[run 42944697616](https://github.com/eepyfishy/eef/actions/runs/42944697616),
but its Windows/dashboard interpreter-recovery test timed out waiting for a
journal checkpoint; that complete run remains failed. Source `bff39d3` then
passes all four jobs and the complete native command gates in
[run 42944983996](https://github.com/eepyfishy/eef/actions/runs/42944983996),
with exact source/raw-log review. The later pass does not explain that timeout.
These checks use fake inference on one runner; real-model quality, physical
two-PC and stable-release acceptance remain open.

## Accepted development checkpoint: nonblocking interpreter retirement

The [retirement follow-up](INTERPRETER-RETIREMENT.md) uses the existing in-memory
workload registration and admission-reserved journal finalizer. Continuation drop
revokes registration before queuing its exact historical checkpoint, with no
SQLite access in either drop guard. Reporting capacity stays with actual storage;
inference charges remain unchanged. Application rechecks the original registration
under the stop gate, including after failed stop persistence. Source `7f1d052`
passes all four jobs in
[run 42935544215](https://github.com/eepyfishy/eef/actions/runs/42935544215),
with exact source/raw-log review: 1,764 Windows/headless Rust tests, one ignored
across 17 groups, all 37 native suites and existing extra gates. This includes
the real-journal regressions and the one-model-slot normal workflow.
This does not close other blocking paths, physical tests or stable-release gates.

## Accepted development checkpoint: bounded interpreter history reads

Source `474500b` passes all four jobs in
[run 42933959948](https://github.com/eepyfishy/eef/actions/runs/42933959948):
1,760 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and existing extra gates. Exact source/raw-log review confirms reuse of
the existing four-slot native journal reader, one inspection deadline through
origin lookup and final session fencing, and a post-lock waiter/deadline check.
Actual contention/cancellation cases preserve capacity until storage finishes;
foreign origins and damaged history remain refused. Recovery mutations retain
their original path and limits. The later nonblocking-retirement follow-up has
its own complete acceptance above; physical and stable-release gates remain open.

## Accepted development checkpoint: consistent interpreter inspection snapshots

Source `6569938` passes all four jobs in
[run 42932791140](https://github.com/eepyfishy/eef/actions/runs/42932791140):
1,758 Windows/headless Rust tests, one ignored across 17 groups, all 37 native
suites and existing extra gates. Exact source and raw-log review confirm the
source revision and origin-owned attempt history share one journal lock.
Coverage includes a later owner answer/revision, inspection of both recovered
stages after compilation, unchanged charges, foreign origins and damaged history.
Recovery mutation, execution authority and previous assertions are unchanged.
The later bounded-reader and nonblocking retirement have their own acceptance
above. Physical and stable-release acceptance remain separate.

## Accepted development checkpoint: readable recovery history during inference

Source `bee2806` passes all four jobs in
[run 42862031369](https://github.com/eepyfishy/eef/actions/runs/42862031369)
and an independent source/log audit: 1,757 Windows/headless Rust tests,
one ignored across 17 groups, all 37 native suites and existing extra gates.
An authenticated node-pair regression holds a model call open, inspects its
durable accepted attempt, refuses concurrent recovery mutation as busy, and
observes exactly one model call through completion. The existing bounded
submission path serves inspection without taking input mutation admission.

The preceding output follow-up `33c9037` separately passes
[run 42859748569](https://github.com/eepyfishy/eef/actions/runs/42859748569)
and its source/log audit: all four jobs, 1,755 Windows/headless Rust tests,
one ignored across 17 groups, 37 native suites and existing extra gates.
It explains refusals, distinguishes stored decisions and empty history, and
offers only read-only inspection after uncertainty. The later journal snapshot
has its own acceptance above; physical and stable-release gates remain open.

## Accepted development checkpoint: retained interpreter recovery and restart

Integrated source `f3f9ffb` passes all four jobs in
[run 42857675899](https://github.com/eepyfishy/eef/actions/runs/42857675899)
and an independent source/log audit: 1,755 Windows/headless Rust tests,
one ignored across 17 groups, all 37 native suites and existing extra gates.
This covers retained-result recovery core and commands, the real temporary-journal
restart with authenticated origin reconnect and an offline provider, renewal
retirement coordination, and the partitioned request parser. The original native
help zero-exit and privacy assertions pass without larger thread stacks.

The later plain-output and active-inference inspection follow-ups have their
own acceptance above. Earlier failed candidates remain failed; the
recorded camera failure's cause remains unproven. Physical two-PC/media tests,
real-model/onboarding, installer/security and stable-release gates remain open.

## Integrated parser follow-up

The [request parser follow-up](NODE-REQUEST-PARSER-GROUPS.md) partitions the
32 request variants into four flattened parser groups while preserving public
commands/arguments and handlers. Candidate `3c83c1c` passed its 1,751 Windows/
headless Rust tests but the actual native `eefn --help` process overflowed its
stack in run `42852782316`. The zero-exit/configuration/privacy assertions remain,
with bounded failure-phase diagnostics added. The integrated checkpoint above
passes those unchanged assertions; no stack budget, dependency, grant or runtime
behavior is widened.

## Integrated renewal retirement and historical completion

An additional [interpreter recovery restart regression](INTERPRETER-RESULT-RECOVERY.md)
reopens the actual temporary coordinator journal and reconnects the model-free
origin using credentials/TLS. It requires preserved source/receipt/allowance
history, refusal of the old runtime, fresh explicit recovery and read-only prior
decisions with no provider reconnection or repeated inference. The integrated
checkpoint above passes this regression; physical deployment remains separate.

The [renewal retirement follow-up](WORKLOAD-RENEWAL-RETIREMENT.md) stops the pump
when its exact source receiver closes, then awaits the same bounded final-save
future. Closure is a private lifetime observation, not a completion or new lease.
Live expiry still cancels work. Three coordination regressions cover an in-flight
challenge, late reply, pending-save success/failure and active-source expiry.
The integrated checkpoint above passes these cases. The earlier camera failure remains retained and
its cause unproven; this does not establish physical or stable-release acceptance.

## In development: explicit retained interpreter result recovery

The bounded-reader follow-up moves interpreter inspection onto the existing
four-slot native journal reader and checks its original five-second deadline
through the final session fence. Real journal contention tests cover async timer
progress, retained read capacity after cancellation, shared saturation, expired
queue entries, foreign origins and preserved damaged history. Recovery mutation,
permissions and execution authority are unchanged; full hosted acceptance is
recorded above.

Interpreter inspection now reads its source revision and origin-owned attempt
history under the same existing journal lock. Store and authenticated command
cases cover later source revisions, multiple recovered stages, unchanged charges,
foreign origins and damaged history. This snapshot follow-up passes complete
hosted acceptance as recorded above. It changes no recovery or execution authority.

Read-only interpreter inspection now uses the existing bounded submission/reply
path independently of input mutation admission. Recovery commands still require
that slot and the unchanged coordinator source checks. New node-service and
authenticated node-pair cases inspect a held in-flight inference, require a busy
refusal for concurrent recovery, preserve source/allowance history and require
exactly one model call. Its complete hosted acceptance is recorded above.

The plain-output follow-up explains existing busy/runtime/transport refusal
codes, points uncertain callers only to read-only inspection, identifies empty
history, and distinguishes a repeated stored decision. Existing node-pair and
runtime regressions retain their assertions and add wording checks. It changes
no DTO, command submission, permission or source mutation. Its complete hosted
acceptance is recorded above.

The [recovery core and commands](INTERPRETER-RESULT-RECOVERY.md) apply retained semantic data
only through a fresh authenticated origin decision. Source and bounded receipt
share one journal update; the original inference ledger remains unchanged. New
regressions cover all interpretation stages, offline providers, replay, stale or
active sources, quota exhaustion, write failure and receipt tampering. The
development `requests interpreter-results` and `requests recover-interpretation`
adapters add origin-scoped inspection and explicit recovery through the running
node. Command tests cover private node-pair exchanges, reference-only schemas,
runtime retirement and model-free CLI/API refusal paths. The integrated
checkpoint above passes this coverage. Candidate `990847c` passed the new recovery tests and
three jobs, but Windows/headless failed an existing native camera completion
case in run `42816124759`; its cause remains unproven. This does not complete
recovery usability or any physical, model, installer or stable-release gate.

## Accepted development checkpoint: interpreter command guidance

The [plain-output follow-up](INTERPRETER-COMMAND-GUIDANCE.md) shows the interpreter
node, actual unanswered saved question and revision, and a read-only plan command
when a plan awaits approval. Uncertain attempts get inspection/stop guidance
without a continuation suggestion. Source formatting and backend ownership
checks and independent source/log acceptance pass for `cd0fb65` in
[run 42809416963](https://github.com/eepyfishy/eef/actions/runs/42809416963):
all four jobs, 1,734 Windows/headless Rust tests, one ignored across 17 groups,
37 native suites and existing extra gates. It changes no execution authority
and does not complete historical-result recovery or stable-release acceptance.

## Accepted development checkpoint: normal input through a network interpreter

The [normal network workflow](NETWORK-INPUT-WORKFLOW.md) adds an explicit applied
origin preference and source-bound remote receipts for initial input,
clarification and method preparation. Model-free input nodes reuse the private
broker, caller ceilings, journal and shared input admission. Existing settings
remain local, and no failure retries a model or chooses a replacement provider.
Source `3997e34` and runtime-fence follow-up `34d7993` pass their complete hosted
runs [42806728479](https://github.com/eepyfishy/eef/actions/runs/42806728479) and
[42807522415](https://github.com/eepyfishy/eef/actions/runs/42807522415), with
independent source/log acceptance. The latter passes all four jobs, 1,734
Windows/headless Rust tests, one ignored across 17 groups, 37 native suites and
existing extra gates. This does not complete
retained-result recovery, real-model/onboarding, physical, installer or stable
release gates.

## Accepted development checkpoint: shared admission for interpreter commands

The [network command follow-up](NETWORK-INTERPRETER-COMMANDS.md) lets a normal
input workflow borrow its already-owned input slot through the same correlated
command implementation. Public commands still acquire capacity and competing
commands remain busy. Three new regressions cover stage forwarding, validation
and runtime retirement without replay. Source `eeb6aed` passed both Linux jobs
and Windows dashboard; Windows headless failed an older cancelled-event test.
The [cancellation-ordering follow-up](WORKLOAD-CANCELLATION-ORDERING.md) adds
test-only worker-entry observations and separate queued-cancellation coverage.
Source `e07a023` passes all four jobs in its
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42804854074) and an
independent source/log audit: 1,728 Windows/headless Rust tests, one ignored
across 17 groups, all 37 native suites and existing extra gates. Earlier failed
source remains failed. Normal-input acceptance is recorded separately above;
the remaining stable-release gates stay open.

## Accepted development checkpoint: caller ceilings for network interpretation

The [caller timing follow-up](INTERPRETER-CALLER-CEILING.md) restricts the existing
service grant by the requesting operation's time budget, records the issued
duration in the receipt, and refuses historical replay under a conflicting
shorter ceiling. It adds no queue, permission, lease renewal or model dependency.
Source `006e996` passes all four jobs in its
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42731997375) and an
independent source/log audit: 1,724 Windows/headless Rust tests, one ignored
across 17 groups, all 37 native suites and existing extra gates. It does not
connect automatic input or complete recovery, physical operation or
stable-release acceptance.

## Accepted development checkpoint: explicit network interpreter command path

The [reference-only node command](NETWORK-INTERPRETER-COMMANDS.md) connects all
three stages to the private exchange and source handoff through the running
node. It adds CLI/API parity, immutable origin/source binding, explicit selection
preferences and read-only historical replies without provider availability.
Source `19cc599` passes all four jobs in its
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42731181964) and an
independent source/log audit: 1,722 Windows/headless Rust tests, one ignored
across 17 groups, all 37 native suites and existing extra gates. Earlier fixture
compilation, history-view, invalid test identity and storage-observation failures
remain retained. Automatic normal-input delegation and uncertain-result
reconciliation remain open, alongside physical and full stable-release acceptance.

## Accepted development checkpoint: applying live interpreter results

The [source application increment](INTERPRETER-APPLICATION.md) consumes the
internal exchange's live completion through initial review, clarification,
method-question and deterministic method-compilation checkpoints. Current
registrations, authentication, policy, source and original deadline remain
fenced through the final journal write. Source `d43f5b9` passes all four jobs in
the [hosted run](https://github.com/eepyfishy/eef/actions/runs/42722639395) and an
independent source/log audit: 1,716 Windows/headless Rust tests, one ignored
across 17 unfiltered groups, all 37 native suites and existing extra gates. This
checkpoint contains no public command or automatic normal-input wiring. The
explicit command follow-up above awaits its own validation; uncertain-result
recovery, physical tests and the full stable-release gates remain open.

## Accepted development checkpoint: core interpreter service exchange

The [exchange driver](INTERPRETER-EXCHANGE.md) joins durable reservations to the
existing private grant transport, observed journal checkpoints, scheduler and
active-job lifecycle. Source, policy, configuration and gateway changes wake
state rechecks without an idle poller. Source `97fa922` passes all four jobs in
the [hosted run](https://github.com/eepyfishy/eef/actions/runs/42637734975) and an
independent source/log audit: 1,711 Windows/headless Rust tests, one ignored
across 17 unfiltered groups, all 37 native suites and the existing extra gates. Its
synthetic two-node tests do not complete source promotion, public input wiring,
explicit recovery, physical operation or stable-release acceptance.
The initial hosted source failed compilation because the ignored journal timing
fixture lacked the new notification field. The next revision compiled but
Windows exposed a durable-failure/RPC-reply race. Both failures remain retained.
The accepted revision observes its own saved failure without restoring source
ownership or execution authority, while preserving the policy/session/source
fences. Source promotion and normal input integration remain required.

## Accepted development checkpoint: interpreter cancellation and stop checkpoints

The [lifecycle increment](INTERPRETER-LIFECYCLE.md) adds exact durable stop send
intents, immutable observations and late-observation storage headroom. It also
allows active review-only input to be cancelled without entering an invalid
execution state. Source `b1b1c70` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42630292907) and an
independent source/log audit: 1,703 Windows/headless Rust tests, one ignored
across 17 unfiltered groups, all 37 native suites and the existing extra gates.
These are
internal prerequisites; no broker invocation, public inference command or
physical-stop proof is added.

## Accepted development checkpoint: durable interpreter allowances and usage commands

The [allowance ledger](INTERPRETER-ALLOWANCES.md) adds atomic source claims and
bounded service reservations in the existing job journal, conservative retained
usage, exact pre-delivery rechecks and restart uncertainty without replay.
Owner commands inspect bounded summaries without raw prompts or executable
grants. Source `af4ba6c` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42627311859) and an
independent source/log audit: 1,699 Windows/headless Rust tests, one ignored
across 17 unfiltered groups, all 37 native suites and the existing extra gates.
Grants are capped by policy expiry; unknown outcomes retain concurrency and
checkpoint space. Initial reservations and source claims are atomic. Earlier
green revisions are retained as superseded evidence, not this exact source's
acceptance. It adds no worker or dependency and does
not connect ordinary input to automatic delegation. Three-stage broker delivery,
promotion, cancellation/recovery and the remaining stable acceptance gates stay
open.

## Accepted development checkpoint: private routing and received interpreter results

Source `5b9ef3a` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42582257784) and independent
source/log audit: 1,683 Windows/headless Rust tests, one ignored across 17
unfiltered groups, all 37 native suites and the existing additional gates.
The receiver rebuilds and validates completed interpreter candidates against
the exact granted source, stage, capabilities, model and permission revision.
Forged flags/evidence and extra peer claims cannot become accepted output.
Existing admission, leases, deadlines, stop and journal behavior remain unchanged.

Its routing parent `0aeb23a` separately passes its
[four-job run](https://github.com/eepyfishy/eef/actions/runs/42581232439) and source
audit with 1,680 Rust tests and all 37 native suites. The owner can inspect a
fresh independently authenticated candidate using existing model ranking,
explicit preferences, service policy and directional disclosure. Three logical
nodes verify a model-free origin, an eligible provider and a hidden higher-ranked
provider without any inference or journal mutation from routing. Earlier failed
fixtures and the omitted-registration-field failure remain retained.

These are synthetic development checkpoints. The later allowance ledger is
accepted above; integration of the three-stage broker is still required before
ordinary input can delegate automatically. Physical/model quality, setup,
continuous work, installer/security and stable-release acceptance remain open.

## In development: independent interpreter result validation

The [receiving-result increment](INTERPRETER-RESULTS.md) makes the existing grant
confirmation path regenerate each completed interpreter candidate through the
current validators and exact granted source before accepting the complete
result. It rejects changed source/model/stage/revision, forged flags/evidence,
extra peer claims and undisclosed capabilities. The producer uses the same
result formatter; the wire shape is unchanged. Three added tests cover all
stages, result bounds and unknown/error behavior. Existing private transport
tests also exercise this path. Hosted verification is pending. No inference,
grant, permission, deadline, dependency or broker behavior is added.

## In development: fresh policy-scoped interpreter routing

The new [routing command](INTERPRETER-ROUTING.md) reuses existing model ranking,
directional disclosure and durable interpreter policy. A single fresh private
gateway snapshot binds each node's runtime, session, issuer, advertised grant
limits and optional serving permission revision. Provider selection checks the
exact current model/role, explicit preferences and policy scope, then rechecks
the selected connection and policy without substituting another provider.
Legacy/missing/stale service metadata cannot imply opt-in. The node's actual
grant checks remain mandatory; routing observations create no authority.

Six new tests cover strict reports/preferences, real private TCP/TLS registration
of three logical nodes with a model-free origin and no inference, hidden higher
ranked providers, stale-registry model substitution, saved authentication changes,
policy revocation, gateway metadata/freshness and CLI parsing. Native command
coverage adds model-free and revoked-policy routing. Hosted compilation/runtime
verification is pending. This adds no dependency or background loop and does not
implement the allowance ledger, automatic broker or physical/model acceptance.
The first candidate compiled but its Linux integration fixture lost a node before
registration. The fixture supplied a registration runtime without the matching
live runtime status required by the existing receipt fence. The successor binds
both to the same service runtime and reports an ended task's error. Production
registration/runtime validation remains unchanged; the failed logs are retained.
The next fixture reached selection and exposed a production omission: the gateway
discarded the new serving advertisement from its retained registration fields.
The successor validates and retains that field. Clients advertise it only with
private grant support and a runtime registration offer, preserving older library
connections without an offer. Selection still requires opt-in metadata; it does
not infer permission from a model role or weaken the positive assertion.
That successor reached the later credential-edit check, where saving the
fixture's ephemeral port zero was correctly refused by the production validator.
The fixture now persists its actually assigned port before testing saved
credential changes. Port validation and routing assertions remain unchanged;
this is not yet full hosted acceptance.

## Accepted development checkpoint: interpreter policy and private transport

Source `50174aa` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42552611503) and the
independent source/log audit: 1,674 Windows/headless Rust tests, one ignored across
17 unfiltered groups, all 37 native suites and the existing additional gates.
The [owner policy commands](INTERPRETER-POLICIES.md) retain explicit node scopes,
finite limits and approval/revocation receipts under shared journal quotas.
New approval requires the complete saved and applied authentication policies to
match, including credentials and legacy settings. Retained inspection, revocation
and receipt reuse do not renew authority.

The shipping node client and private gateway exercise all three interpreter
stages over pinned TCP/TLS and production fresh-lease admission, including
source-bound complete output, duplicate refusal, final-response revocation and
retained results after a new connection session. The model, issuer and observer
are synthetic fixtures. This accepts node transport mechanics and policy
persistence; the coordinator allowance/attempt ledger, fresh provider resolution
and automatic broker are still missing. No model download, dependency or new
background loop is added. Physical two-PC/model-quality, setup, continuous work,
installer/security and stable-release requirements remain open.

The earlier camera-fixture successor `ac0f039` and policy source `96cffc8` also
pass their exact four-job runs and separate audits. The first policy audit
mistakenly assigned the added CLI test to the node executable's quiet group;
correcting that mapping reconciles the unchanged 1,672 total. Its failed audit
log is retained. The earlier camera runtime failure remains failed; the accepted
fixture correction does not prove its exact original failure cause.

## In development: interpreter service production-transport coverage

A source review also found that comparing only the coordinator certificate
missed pending credential-only or legacy-authentication changes. New approval
now requires equality of the complete saved and applied authentication policy
under the existing configuration fence. One added regression covers credential
rotation, revocation, addition/removal and legacy changes with an unchanged
certificate. Existing policy inspection/revocation and receipt reuse stay
read-only; this does not apply saved settings or restart any service.

A new test connects the shipping node client to a private, certificate-pinned
gateway over TCP/TLS, using production fresh-lease admission for initial,
clarification and method tasks. A synthetic model and issuer exercise source-bound
results, accepted/final report observation, retained receipt/result inspection,
duplicate refusal, final-response permission revocation and session replacement.
Hosted verification is pending. This adds no production behavior or dependency;
the issuer/observer are test fixtures, not an implemented coordinator broker or
durable allowance ledger. Physical devices and real-model quality remain untested.

## In development: durable owner interpreter service policies

The new [policy commands](INTERPRETER-POLICIES.md) record explicit input/serving
nodes, finite limits, immutable approval receipts, superseding generations and
revocation in the existing job journal. New approvals require matching saved
and applied private coordinator identity. Shared storage accounting includes
the records and their reserved revocation space; reads and revocation remain
available under lowered quotas. The API uses the existing local-owner guard,
strict request schema, runtime fence and bounded body. No dashboard is required.
Hosted compilation/runtime verification is pending. This increment performs no
inference or grant issuance and supplies no allowance-consumption ledger,
provider resolver or automatic network broker.

## In development: opt-in granted interpreter serving on a node

New source reuses the existing permission commands and accepted-grant driver for
exact interpreter tasks, with complete provider output validation. Sharing is off
by default, and permission revisions prevent off/on saves from reviving old work.
Tests cover all three stages using a synthetic Ollama provider, strict bindings,
replay refusal, invalid/incomplete output, and revocation during the final response.
The CLI preference change has native command coverage. Hosted compilation/runtime
verification is pending; the production interpreter lease exchange, coordinator
policy/allowance ledger, provider resolution, broker and physical checks remain open.
The first serving candidate compiled but failed new tests: the handler read the
workflow wrapper's `output` field instead of normalized backend `content`, and
the fixture omitted a valid node name required for configuration saves. Both are
corrected in the successor; validation and permission checks remain unchanged.
The next candidate passed all four hosted jobs, but the model-selection revision
follow-up failed an existing Windows/headless camera completion fixture. That
fixture waits through renewal and each durable event acknowledgement inside a
10-second source bound; only three frames were retained before uncertainty.
The successor gives this synthetic handshake a reviewed 30-second source bound
within the unchanged 60-second session and 10-second renewable lease. Production
source deadlines, permission checks and uncertainty assertions are unchanged.
The failed run and full log remain retained; full successor acceptance is pending.

## Accepted development checkpoint: data-only interpreter task contract

Source `4bbe879` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42541147479) and independent
source/log audit: 1,651 Windows/headless Rust tests, one ignored across 17 groups,
all 37 native suites and existing additional gates. Six new tests bind retained
source and deterministic prompt/schema/token definitions for all three stages,
with strict decoding, bounded history and untrusted candidates. This adds no
dependency or inference service and does not implement automatic delegation.
The predecessor's Windows-dashboard setup fixture timed out waiting for HTTP
activity; it now uses an explicit notification with a bounded startup allowance.
Production setup timeouts and consent are unchanged; the failed logs remain retained.

## Accepted development checkpoint: shared approval/setup-check storage limits

Reusable automation-policy admission previously omitted the existing reserved
space for setup-model checks, even though journal usage and other admissions
counted it. The correction includes those reservations before saving a policy.
Source `7944701` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42542043064) and the
independent source/log audit: 1,653 Windows/headless Rust tests, one ignored across
17 groups, all 37 native suites and the existing additional gates.
Regression coverage checks both creation orders at an exact one-byte boundary,
unchanged history on refusal, and revocation/cancellation under lowered quotas.
No new policy, model
call, dependency, service or permission is enabled by this correction.

## Accepted development checkpoint: normal input saves before inference

Source `2b650d6` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42515083456) and an
independent source/log audit: 1,645 Windows/headless Rust tests, one ignored across
17 unfiltered groups, all 37 native suites and the existing additional gates.
The shipping commands verify raw-save-before-inference, retained input without
models, read-only receipt reuse, source/context identity, same-request promotion,
uncertain-outcome handling and persistence across restart. Ordinary coordinator
startup also passes without a model or `--no-brain`. Plain `requests input` and
`--ask` use the backend text formatter; detailed JSON remains explicitly available.
This is synthetic development acceptance, not physical model quality, two-PC,
installer or stable-release acceptance. Automatic network interpretation is open.

## Earlier raw-first validation attempts

Normal `requests input` now reuses the raw-input journal and saved-interpretation
runner before optional method preparation. Before the accepted checkpoint above,
hosted compile and command verification remained pending. The same admission slot
covers saving and interpretation. Missing models and failed initial inference
retain the request; repeating its receipt reads history without continuing it.
Journal revisions include raw save and claim, so clients must use returned
revisions for later answer/preparation commands. No approval or execution is
added. Automatic remote interpretation still requires the delegation work below.

The first raw-first run at `4b40e72` passed all 1,645 Rust tests but failed its
native cross-origin fixture: that fixture incorrectly expected operation IDs to
conflict globally. Existing admission scopes receipts to authenticated origins.
The corrected fixture requires separate retained IDs, the peer's own context,
refusal to read the first node's job, and an unchanged original plan. This is a
test correction, not a change to server authorization. Full acceptance remains
pending; the failure and complete logs are retained.

The next native run at `49f0d59` passed the separate-origin assertions, then
failed a fixture comparison of a planning reply across coordinator restart.
The reported difference was its live `runtime_id`, which correctly changes;
the fixture now checks that identity against the current coordinator and compares
all remaining persisted plan fields separately. Within one runtime it still
requires exact full-reply equality after peer actions. Full verification remains
pending, with the failed source and logs preserved.

Run `f900aa6` passed the complete input-workflow suite and reached native suite
35 of 37, then failed a new startup-fixture assertion: `brain_alive` belongs to
`/api/status`, not `/api/diagnostics`. The fixture now reads the correct status
endpoint, requires matching initialized runtime identity and an empty model list,
and retains the existing diagnostic checks. Its full verification was pending.

The subsequent `daa3fcb` run passed default startup but exposed a CLI privacy
bug: normal input and `--ask` printed detailed JSON in plain mode. The accepted
`2b650d6` correction connects both adapters to the existing backend text formatter,
with native checks for history, partial failure and `--ask`. The failed run and
its complete logs remain retained alongside the earlier fixture failures.

## Accepted development checkpoint: explicit saved-input interpretation

Source `2a49073` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42488480969):
1,641 Windows/headless Rust tests, one ignored across 17 unfiltered groups,
all 37 native suites and prior additional gates. Shipping no-UI commands use a
synthetic provider to verify source-bound claims, same-request promotion,
clarification, cancellation, incomplete output, read-only reuse and retained
history after model-role withdrawal and restart. This accepts the explicit
local command, not physical model quality, two-PC or stable release behavior.
No new model, worker or dependency is required for model-free core services.

## Accepted development checkpoint: saved-input interpretation journal

Source `23d7309` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42484866675), including
1,630 Windows/headless Rust tests plus one ignored test across 17 unfiltered
groups and all 37 native command suites with the existing additional gates.
Internal ownership checkpoints retain raw input, context, source revision/digest
and attempt identity. Promotion preserves the same request and creates ordinary
review without tool execution; restart retires unfinished ownership to unknown.
Quota and cancellation checks preserve recovery under lowered storage limits.

The next explicit local `requests interpret-saved` command is in development
and awaiting hosted verification. It uses these checkpoints and the existing
selected interpreter, with retained-history inspection instead of replay. Its
synthetic command tests are not physical model or two-PC acceptance. Normal input
is not yet durable-first and automatic remote interpretation remains planned.
These changes improve existing v0.4 request reliability; the lightweight,
eve-independent purpose and parked v0.5 modular-engine design remain in force.

## Accepted development checkpoint: durable model-free input

Source `4ef0935` passes all four jobs in the
[hosted run](https://github.com/eepyfishy/eef/actions/runs/42482928815), including
1,624 Windows/headless Rust tests plus one ignored test in 17 unfiltered groups,
all 37 native command suites and the existing additional gates. Shipping apps
with browser pages disabled and no model configured save raw input, inspect and
reuse exact receipts, refuse changed text, survive a fixture coordinator restart
and retain cancellation. They create no semantic proposal or executable task.
The two earlier failed runs remain retained; an earlier media-lifecycle timeout
has no proven cause and is not rewritten as a success.

The `bec16819` ancestor also passes the
[four-job camera run](https://github.com/eepyfishy/eef/actions/runs/42478256708).
It verifies local/pinned remote camera dependency commands and a generated-video
decoder fixture, preserving historical adapter source pins. This is not physical
camera/RTSP or two-PC acceptance.

Current follow-up source adds internal durable interpretation ownership and
same-request review promotion; its hosted verification is pending. It exposes
no interpretation command or new inference permission. Normal `requests input`
is not yet raw-first, and automatic remote interpretation, physical acceptance
and the full remaining stable-release requirements remain open. See
[the delegation plan](NETWORK-INTERPRETER.md).

## Accepted development checkpoint: command-owned media workloads

Product and test source `cf07f93` passes the complete
[four-job hosted run](https://github.com/eepyfishy/eef/actions/runs/42456081625).
Independent reconciliation verifies 1,605 Windows/headless Rust tests plus one
pre-existing ignored test across 17 unfiltered groups, all 36 native command
suites, the additional connection-close case, 63 firewall mock cases, listening
and managed first-run checks.

The shipping camera commands pass source setup, passive inspection, separate
owner approval, origin execution, five durable events with an independently
reconstructed payload checksum, lease renewal, owned exit and read-only receipt
inspection. Stop/restart preserve uncertainty, exact execution reuse cannot replay
capture, and a separately approved request proves source reuse. The Rust camera
and microphone coordinator lifecycle fixtures also pass. Actual parsed command
defaults consume within fresh node journal limits without widening owner policy.
Command startup retains its original one-MiB thread and private help values remain
hidden; answer restart keeps confirmed checkpoints and uncertainty.

This accepts the exact automated development code with simulated device
dependencies. The earlier microphone authoring failure and five-event camera
rejection remain retained with unproven causes. Real OpenCV, physical media/two-PC,
model quality/onboarding, VLM triggers, relays/aggregate quotas, general continuous
work/strong stop, mesh/optimization/cluster, installer recovery/security and stable
release acceptance remain open. Later documentation-only updates do not establish
additional runtime behavior.

## Camera dependency check in development

The next backend increment adds `eefn camera check` and
`eef node camera --node NODE_ID check`. They use the applied Python selection,
including before capture permission, with a short deadline, bounded pipes,
Windows owned-job memory limits and the camera ownership pool. A fixed payload
imports OpenCV/NumPy and checks tiny in-memory transforms without opening a
source. Remote checks require current owner management approval and a pinned
credential/session/runtime. Runtime retirement fences results and owned-process
cleanup retains source ownership until observed exit.

Dependency-check source `d7a7f1e` passed the complete
[four-job run](https://github.com/eepyfishy/eef/actions/runs/42460360166), independently
reconciled as 1,611 Windows/headless Rust tests plus one ignored test, 17 unfiltered
groups, all 37 native command suites and the existing extra gates. Actual shipping
CLI/API checks pass with the hashed OpenCV/NumPy Windows lock and with a separate
empty interpreter for missing dependencies. The 128 MiB default passed the small
in-memory image check; an explicit 512 MiB check and tighter owner limits also pass.
No camera workload memory default changes. This accepts dependency operations,
not physical media, streaming decode, an installer or stable release acceptance.

The following command-coverage increment also exercises the actual eef CLI over
a privately paired TLS node connection with real camera dependencies and browser
pages disabled. It requires a successful typed result and readable plain output,
refuses the legacy connection and absent/revoked owner approval, and verifies
that capture permission stays disabled and checks do not rewrite node settings.
Its actual native command suite passed at `6faacac`, including JSON/plain output
and current owner approval/revocation. That complete run failed the separate new
real-decoder Rust test, so aggregate source acceptance is not established there.
A backend adapter test alone does not establish the successful public coordinator
command path, and a passing native suite does not override that decoder failure.

The decoder failures at `3ead6df` and `6faacac` stop after encoding generated input
and before opening the source. Review of the pinned OpenCV FFmpeg implementation
found an unsupported `CAP_PROP_AUDIO_STREAM` open option in the producer. The
compatibility fix removes that option while preserving video-only behavior and
open/read timeouts; the fixture reproduces the rejected old options as a control.
Historical source pins stay unchanged and cannot execute substituted code.
Full hosted verification of this fix remains pending; see [camera details](CAMERA-MOTION.md).

## Native camera command lifecycle observed; full acceptance still failed

At `98b9576`, run `42429344635` passed all 36 Windows command suites, the additional
connection-close case, listening and firewall mock gates. The shipping-command
camera fixture passed owner approval, origin execution, five durable events with
an independently reconstructed payload checksum, stop/restart uncertainty and
separately approved source reuse without replay. It used a simulated device.

The full run failed a separate Windows/headless Rust microphone integration test
before execution: origin authoring returned an unconfirmed result. The other three
jobs passed. That failure is retained, and this is not complete development-source,
physical-media or stable-release acceptance. The preceding byte-limit-only source
also failed before camera consumption, at the node's consumption stage.

The shared library fixture now adds failure-only, read-only diagnostics for source
kind and lifecycle phase, elapsed time, input-channel/session snapshots and matching
retained review/compilation/execution checkpoint flags. It reports no private
source binding, credential, model output, raw error or request text. Every original
submission/approval/execution/receipt assertion and deadline remains required;
no submission is retried. The underlying microphone failure remains unproven.
The development camera walkthrough is now included with this source.

## In development: admit command defaults within journal reservations

While the 64-KiB payload-default correction is under hosted verification, a source
audit found that the remaining 1,000-event default reserves more than the fresh
node's eight-MiB journal ceiling. Accounting includes conservative SQLite row,
index and page overhead as well as payload bytes. Matching the per-receipt byte
limit alone is insufficient.

The shared camera/microphone default now allows 100 events, enough for the default
30 camera observations or 100 microphone blocks. Explicit larger event limits
remain configurable. Journal formulas, owner limits, admission checks, stored
definitions and old receipts are unchanged. A new integration regression builds
both actual command defaults and consumes them through the real SQLite/native
admission path with a fresh node policy, then retires them without opening a
source. Local diagnostics retain the closed receipt-quota code without private
context. This correction still needs fresh hosted verification; it does not
establish camera completion or physical acceptance.

## In development: source request defaults fit node receipt limits

Run `42426249194` passed all four workspace configurations and the native
answer-restart checks, camera setup and passive camera readiness. Its first
approved camera execution became interrupted before a consumed acknowledgment.
That run did not report the underlying refusal code; it remains failed evidence.

Source inspection found a definite default mismatch: microphone and camera
authoring reserved 256 KiB of events while a fresh node allowed 64 KiB per receipt.
Their shared command default now requests 64 KiB. Explicit larger budgets remain
configurable and subject to owner policy; no owner limit or saved request is
changed. Parser regressions cover both defaults and explicit larger values. A
journal admission regression requires an oversized reservation to refuse before
native saving and an exact-limit independently admitted request to consume.

Local workload status now retains the closed owner-limit refusal code without
private error context. The executable camera test reports bounded admission-stage
observations if acknowledgment fails again. This is not proof of the previous
run's unreported cause or full camera completion. Fresh hosted acceptance is
required; physical media, broader roadmap and stable release remain open.

## In development: preserve answer uncertainty during restart

Run `42424184808` passed the four workspace test configurations, but its
Windows/headless native suite stopped in the answer-workflow restart check,
before the new camera lifecycle fixture. The answer was confirmed; the expected
uncertainty flag was false. Source inspection found that the outer answer
workflow lacked the input workflow's final-poll runtime fence: a nested stage can
observe retirement and return an error during the same poll as restart, bypassing
the outer biased watch branch.

Answer handling now shares the existing tested runtime fence. Retired work keeps
its confirmed earlier checkpoints and reports uncertainty without continuing,
retrying, approving or executing anything. The native check retains its original
requirements and additionally requires the runtime-change code, with bounded
stage diagnostics on failure. Fresh hosted acceptance remains required for this
correction and the executable camera lifecycle; no physical acceptance is claimed.

## In development: initialize Python for an explicit camera source

The executable lifecycle candidate `9e7f0c4`/run `42422028965` passed all Rust
tests and the other three jobs, but its headless command suite stopped at source
readiness before capture. Source inspection found that interpreter startup was
requested only by optional one-shot plugins or custom plugins. The one-shot
camera plugin depends on local webcam inventory, so a configured RTSP source on
a node without a discovered webcam could leave Python uninitialized.

Startup now also recognizes a valid, available camera resource when the camera
feature is allowed. The existing bounded interpreter check runs independently of
one-shot camera discovery. It does not open the source, load a model, enable a
permission or grant authority. Existing listening, workload policy, source pins,
approval, lease and owned-exit gates remain unchanged. A deterministic regression
covers source intent with zero requested plugins, denied/unavailable/invalid
bindings, and preservation of ordinary plugin startup. The executable test also
reports bounded prerequisite flags and typed Python startup observations if
readiness fails again. Fresh hosted acceptance is required.

## In development: camera lifecycle through shipping command executables

The fixture's independent event validator follows the source's actual `0..255`
camera level range. Its post-capture isolation check reads each earlier job by
exact ID, so adding new camera jobs cannot hide earlier rows behind a bounded
job-list page. These test corrections retain all original success requirements.

The existing input-command native suite now adds a separately approved camera
fixture after all review-only input checks. Actual `eef` and `eefn` commands
configure the camera, enable feature/listening/workload consent, restart the node,
submit and inspect a camera request, approve its exact plan, execute it and stop
it or restart the node during a blocked read. Only the simulated `cv2` dependency
is installed out of band in a disposable stdlib venv; shipping host/source bytes
and production discovery remain unchanged.

Completion requires all five durable events, a read-only real node receipt,
matching independently reconstructed payload prefix/bytes, lease renewal and
owned-process exit. Stop and restart must retain uncertainty; reusing the same
execution receipt cannot replay capture. A new independently approved job proves
source reuse. Earlier input jobs must remain review-only, and no interpreter call
is permitted. No original test or deadline is relaxed. This additional executable
coverage requires hosted verification; physical media and stable release remain
unaccepted.

## Accepted development checkpoint: command startup and camera workflows

Source `1943155` passes the complete [four-job hosted run](https://github.com/eepyfishy/eef/actions/runs/42391526288).
The preceding construction change `166a888` also passes its
[four-job run](https://github.com/eepyfishy/eef/actions/runs/42391002877).
The final Windows/headless raw output reconciles 1,600 Rust tests plus one
pre-existing ignored test across 17 groups, all 36 native suites, the extra
connection-close case, listening, managed first-run and 63 firewall mock cases.

The unchanged one-MiB parser thread completes all 11 valid cases and six
help/version/error cases through both parsers. Actual service startup, stable
identity/hostname, initial registration, explicit private enrollment and restart
checks pass. Separate service-option construction resolves the reproduced
command-tree startup overflow in these runs; earlier boxing and in-place-parser
candidates remain failed evidence. Executable help also passes the private
environment-value check without creating node settings.

Camera authoring, passive inspection, local setup and approved remote setup
commands pass. The full camera coordinator lifecycle test passes completion,
explicit stop, disconnect/reconnect and separately approved reuse through the
shipping source adapter with a simulated device dependency. Exact durable event
prefixes, node receipts, lease renewal, owned exit and no replay remain required.
This accepts the exact automated development source, not physical media or PCs.
The earlier five-event camera completion rejection is retained; its underlying
cause is not proven by subsequent passing runs.

Model quality/default selection and complete onboarding, VLM triggers, relays and
aggregate quotas, general continuous/sensor work and strong stop, mesh,
optimization/cluster, physical acceptance, installer recovery/signing/Defender/
firewall lifecycle and stable-release acceptance remain open. No main promotion,
release, update feed or installed node was changed for this checkpoint.

## In development: keep private environment values out of node help

The pairing-key and Ollama-URL options now hide their environment values in
Clap help while retaining the variable names. The existing managed first-run
suite checks real executable `--help` with disposable private test values before
starting the node: help must exit successfully, omit those values and leave node
settings uncreated. Environment overrides are confined to that one child process.
Normal flag parsing, node setup and the original first-run assertions and budgets
remain required. Hosted executable verification is pending.

## In development: separate service-option and command-tree construction

The in-place parser candidate `255d2c2`/run `42389243153` passed both Linux jobs
but failed both Windows jobs. The expanded parser test overflowed on its original
one-MiB thread, and executable first-run again exited with `0xC00000FD`. Its last
phase was `parse_build`: the derived command tree did not finish construction.
Avoiding by-value parser forwarding did not resolve the startup failure.

Root service options now form a separate flattened Clap argument group. This
moves their derive temporaries out of the command-tree builder's caller frame.
Original flags, defaults, subcommands and decoder are retained; field forwarding
keeps runtime dispatch unchanged. Stack sizes, help/error checks, first-run and
all other native acceptance assertions remain required. This is a construction-
stack candidate, not an accepted fix; fresh full hosted verification is pending.

## In development: private workload failure categories

The full camera coordinator lifecycle test in `b3885b7`/run `42388092617` passed
its completion, explicit-stop and reconnect cases. The overall run still failed:
the separate node-native camera network test received all five events, then
reported `source_unconfirmed` instead of a confirmed completion. Its underlying
failure remains unproved; the earlier one-event pacing diagnosis does not explain
this result. The parser candidate also needs further Windows verification.

At `255d2c2`/run `42389243153`, the Windows/dashboard libraries passed but the
expanded one-MiB parser test overflowed. That candidate is not accepted. Fixed
case markers now bypass test-thread output capture so a process abort can still
identify baseline versus in-place parsing and valid versus error cases without
printing arguments. All cases and the original stack bound remain required.

Local live workload status now retains a fixed `reason_code` for typed Python
bridge failures, or `workload_unconfirmed` for unclassified failures. Error text,
private source bindings, paths and interpreter output stay omitted. The wire
rejection schema and original failure code are unchanged. The existing camera
test's rejection diagnostic additionally observes owned exit, camera release,
elapsed time and the last probe sequence; all completion, lease, source and stop
assertions and deadlines remain required. These are observations rather than a
camera completion fix. Fresh hosted verification is pending.

## In development: parse the node command tree in place

The phase diagnostic `f6505fd`/run `42387553819` passed all Rust tests, both
Linux jobs and Windows/dashboard. Windows/headless still failed first-run with
`0xC00000FD`; the last observed phase was `parse`, before runtime construction.
The isolated one-MiB parser cases do not reproduce the full executable's stack
use. Earlier application-future boxing is not a proven fix for this failure.

The executable now builds one Clap command tree and calls its mutable parser
directly, avoiding the convenience methods' by-value command forwarding. The
same derived command definitions and argument decoder remain. Additional fixed
markers distinguish tree construction, matching and decoding without logging
arguments. The existing one-MiB test retains all original parser calls, also
exercises the executable's parser and compares help/version/error behavior.
Thread/OS stack sizes, test deadlines, update handoff and command authority are unchanged.
This is a candidate correction; fresh first-run, repair and complete hosted
acceptance remain required before calling startup fixed.

## In development: full camera command and source lifecycle coverage

The opt-in Windows coordinator lifecycle fixture now also runs with a simulated
camera dependency installed in its own disposable stdlib venv. A separate camera
test follows typed origin submission, backend resource selection, owner approval,
origin execution, the coordinator driver and the shipping camera source over
credential-authenticated TLS. Completion requires all five durable observations,
matching node receipt and payload prefix, lease renewal and owned-process exit.
Explicit stop and disconnect/reconnect retain uncertainty without replay; a new
separately approved job must prove source reuse. The microphone's original three
scenarios and four-event assertions remain required. No shipping test hook,
hardware access, dependency download or deadline extension was added. This new
coverage still requires hosted execution; it does not establish physical camera
or full stable-release acceptance.

## In development: narrow Windows startup overflow observations

The boxed-entrypoint candidate `5b3e3bc`/run `42385273148` passed both Linux jobs
and Windows/dashboard, including the extended 64 KiB future-size check. Its
headless Windows job still failed the fresh-node fixture with the same startup
stack-overflow observation. Boxing is not a proven fix for that failure.

The existing one-MiB parser test now also parses the service-start and repair-
approval argument shapes. Fixed-name startup phase markers use the separate
`eefn::startup` debug target; the isolated first-run fixture enables only that
additional target and reports the last phase on its unchanged timeout. No raw
configuration, arguments, paths or credentials enter these markers. Thread/OS
stack sizes, test assertions and deadlines remain unchanged. The next hosted
result must locate the failing stage before any further causal fix is claimed.

## In development: bounded node application entrypoint

The frame-pacing candidate `63aff0c`/run `42383334177` passed the complete Rust
test step: 1,595 passing cases and one ignored case across 17 groups, including
the original native camera event/stop assertions. Full hosted acceptance still
failed: the fresh-node fixture reports Windows exit `0xC00000FD`, a stack-overflow
message, no observed node API runtime and a still-running coordinator.

The node now creates the same Tokio runtime explicitly and polls a boxed
application future. Command dispatch and the supervised node runtime also use
boxed child futures so their storage does not enlarge the application poll state.
The existing 64 KiB future-size test now includes the application itself. The
one-MiB parser test, real first-run flow, original timeouts and all lifecycle/
shutdown assertions remain. No thread/OS stack limit was increased. Fresh hosted
verification must establish whether this fixes startup; the earlier repair
approval timeout remains separately unproven.

## In development: node-owned camera configuration from eef

The coordinator owner API and `eef node camera --node NODE_ID show/configure` now
delegate to the node's existing typed backend. Camera settings use a pinned
credential/TLS session and runtime, checked again while selecting the exact route
before sending private bindings. The node checks current management approval and
the inspected metadata digest before saving. Reports hash the request without
echoing private arguments; inspection grants no approval, and uncertainty causes
no retry, fallback, restart or execution.

Two authenticated backend cases, a CLI parser case, expanded legacy-session
refusals and actual executable coordinator/node checks require hosted verification.
The separate camera-frame pacing candidate is still being verified; fresh-node
registration and earlier repair-wait failures remain unresolved release gates.

## In development: simulated camera frame pacing

Run `42381756425` at `53f4c0b` passed both Linux jobs and Windows/dashboard, but
Windows/headless failed. Its camera diagnostic confirms admission, source opening
and one durable delivered event before `source_unconfirmed`. The first-read test
barrier can delay the producer past its next sampling time; the fake device then
returns a catch-up frame immediately. The event filter correctly stops at its rate
boundary rather than silently dropping a required transition. The synthetic
camera now paces completed frames at its reviewed 200 ms
cadence. All five events, durable-before-delivery assertions and original source,
lease, session, stop and process-exit limits remain required. Production source
and filter behavior are unchanged; fresh hosted verification must confirm the fix.

That run separately timed out waiting for a fresh node to register, before reaching
later native suites. It does not resolve the earlier repair-approval timeout.
The unchanged sixty-second registration wait now adds bounded process-exit,
runtime-seen, connection-state and stack-overflow observations on failure. It does
not print credentials, paths, endpoints or raw process logs, and does not restart
or retry setup. These diagnostics are not a first-run fix or acceptance claim.

## In development: camera-intent helper fixture correction

The authoring candidate `515d520`/run `42381353099` failed Linux test compilation:
three existing direct helper calls omitted the newly explicit camera-intent
expectation. They now pass `None`, retaining the original positive and conflict
assertions. No production behavior or test expectation changed. The candidate and
its failure evidence remain retained; complete hosted acceptance is still required.

## In development: camera rejection and repair-wait diagnostics

The isolated stop-fixture correction `77d5225` compiled, but its native camera route
received `workload_rejected`; its headless Windows job also repeated the separate
repair-hints implicit-approval connection timeout. Run `42360167494` remains failed.
The camera assertion now includes the closed rejection code and source/ACK phase
flags. The unchanged twelve-second repair wait reports only connection count,
process exit and a validated error-code field on failure. No guard, expected
outcome, deadline, stack limit or test is removed or relaxed. These observations
are diagnostic evidence; neither failure cause nor a production fix is proven.

## In development: immutable camera intent and command-based request authoring

`eefn requests submit-camera` now resolves a disclosed, independently authenticated
camera source and prepares a durable review without JSON or inference. The journal
retains a distinct optional camera intent and concrete source pins; existing review
wire shapes omit the new field when unused. Origin, intent and bindings remain
immutable. Exact receipt reuse is read-only, including after provider disconnect
or shutdown; an incomplete review requires explicit saved compilation.

Six source/receipt tests, three credential/TLS origin-coordinator cases, one CLI
parser case and native old/forged/lost-response checks require hosted verification.
The one-MiB parser test includes camera flags. This increment starts no capture,
permission, consent, model, approval, execution or automatic retry. Full camera
command lifecycle and physical/stable-release acceptance remain open.

Both earlier candidates `a29936b`/run `42358859871` and `5a18341`/run `42359571446`
finished with three passing jobs and a failed headless Windows job. Their native
test compilation used the wrong stop-report method. The isolated correction
`77d5225`/run `42360167494` requires its own complete acceptance. The setup run also
timed out in the separate repair-hints fixture while waiting for an implicit
approval metadata connection; its cause is unproven and the original bound remains.

## In development: native camera stop fixture correction

The camera network and setup candidates `a29936b` and `5a18341` did not pass full
hosted acceptance. Their Windows native test compilation calls a nonexistent
`validate` method on the existing stop report. The fixture now uses that report's
existing `confirms_scope` check against the exact reviewed workload scope, retaining
all cancellation, receipt, process-exit and no-replay assertions. Production source
and stop behavior are unchanged. Runs `42358859871` and `42359571446` remain
retained; a changed-source candidate requires complete fresh hosted verification.

## In development: camera resource setup without JSON

The running node now exposes `eefn camera show/configure` through its backend owner
API, including with browser pages disabled. Webcam and private RTSP bindings use
exact runtime/configuration preconditions; ambiguous or incompatible resources and
uncertain replies fail without automatic retry. Reports expose saved/applied
binding digests and pending restart without echoing private URLs or granting
permission, consent, policy, capture or work. Eight backend cases, one parser case
and real command/API old/forged/lost-response checks require hosted verification.
Camera request authoring, the full coordinator command lifecycle and physical
camera/two-PC acceptance remain incomplete. See [setup commands](COMMANDS.md#continuous-source-inspection-in-development).

## In development: source-specific camera network admission

The coordinator's compiler, conditional approval and explicit driver now select
the reviewed camera or microphone snapshot. Camera-capable nodes advertise an
explicit version-three source list; microphone-only registration retains its old
version-two serialization. The coalesced readiness observer checks both independent
consent gates, and the node selects its source factory only after the existing
policy permit. Camera readiness is configuration evidence, never device health or
a grant. Local consent enabling checks the fresh camera epoch too, preventing a
stale decision from clearing denial after a failed permission save.

New source-negotiation, readiness, consent and policy tests accompany a native
credential/pinned-TLS camera workload case with actual compiled source bytes,
durable metadata, observed process exit, scoped stop and live readiness refresh.
Fresh complete hosted acceptance is required. Camera resource setup/authoring
without JSON, full coordinator command lifecycle acceptance, VLM triggers, relays,
aggregate quotas and physical two-PC acceptance remain open.

The preceding passive-inspection source `a500c0a` and private-runner source
`9871f37` passed all four jobs in runs
[42339783078](https://github.com/eepyfishy/eef/actions/runs/42339783078) and
[42340544812](https://github.com/eepyfishy/eef/actions/runs/42340544812).
Their retained headless records contain 1558/1567 passing Rust cases plus one
ignored case across 17 groups, all 36 native suites, completed pre-registration
close coverage, firewall mocks, listening and first-run gates. The failed initial
inspection run `42339206757` remains retained; its two incorrect new fixture
assertions were corrected in `a500c0a`. These records accept their exact synthetic
scope, not the network changes above, physical capture or stable release.

## In development: prepared camera source and owned workload runner

Private camera preparation now binds the exact applied camera resource, compiled
motion adapter bytes, camera permission/consent epoch and shared camera reservation.
It intersects local/reviewed memory and frame bounds without opening a source.
The admitted runner shares the existing microphone grant/lease/event lifecycle:
exact consumption match, fresh source snapshot, original deadlines, one awaited
durable event callback, source/filter seal and observed owned-process exit before
completion. Camera consent uses its own gate; old prepared epochs cannot revive.

Six Windows unit cases, three opt-in Windows native cases and one unsupported-
platform case require hosted verification. Native cases inject the existing fake
camera API into the actual pinned motion source through the test-only prelude;
real root/descendant processes prove exclusion, normal exit, revocation/scoped stop
and whole-future cancellation. Events must be camera metadata persisted before
callbacks; replay history carries no authority. Existing microphone tests and
limits remain. Public camera workload negotiation, readiness and driver/authoring
are still unwired; the camera inspection protocol continues to refuse execution
claims. No feature permission, camera, model, update or installed node was started.

The consent/ownership/preflight sources `5a66ba8`, `57036bf` and `6bef4d1` passed
all four jobs in runs [42337185615](https://github.com/eepyfishy/eef/actions/runs/42337185615),
[42337635066](https://github.com/eepyfishy/eef/actions/runs/42337635066) and
[42337963600](https://github.com/eepyfishy/eef/actions/runs/42337963600). Retained
headless records contain Rust1540/1545/1548+1ignored across 17 groups and all native
gates. The private named-case checkers' quiet-output mismatch remains recorded;
independent exact-source test/module and unfiltered-count reconciliation confirms
the six/five/three added cases without rerunning or changing tests. This accepts
those synthetic increments, not subsequent camera inspection/runner source,
physical operation or stable release.

## In development: distinguish pending settings from a requested restart

The inspection source `1d6e982` failed two new Linux fixture assertions after
saving configuration. Both incorrectly expected `pending_restart=false`; the
existing `save_configuration` contract deliberately marks saved settings as needing
a restart. The fixtures now require that pending flag and independently poll the
restart notification to prove no restart was requested. Both saved/applied camera
and readiness assertions remain, with the same test count and original deadlines.
The failed run is retained; this changed fixture source requires full hosted
verification. Production save, inspection, permission and restart code is unchanged.

## In development: camera source inspection through node and coordinator commands

`eefn workloads camera-sources` and `eef node camera-workload-sources --node NODE_ID`
read the same passive node-owned camera snapshot through backend APIs. The closed
camera report uses its own permission fields, resource digests and consent epoch;
private webcam/RTSP parameters stay local, pending edits cannot substitute applied
bindings, and inspection grants or opens nothing. Camera permission/epoch changes
invalidate readiness; initial denial wakes its observer to preserve microphone
refresh. Remote reads require fresh independently authenticated pinned sessions
and exact runtime/session correlation. Legacy transport, older APIs and substituted
reports have no fallback. Camera execution claims remain unavailable in this
protocol. Ten added Rust cases and mandatory executable command checks require
hosted verification. See [camera inspection boundaries](CAMERA-MOTION.md).

The preceding definition/filter/history source `f2df98e` passed all four jobs in
[run 42336088398](https://github.com/eepyfishy/eef/actions/runs/42336088398), with
Rust1534+1ignored/17groups, all 36 native suites, camera19+3 and the complete
prefix/firewall/listening/first-run gates. That accepts only the exact synthetic
development increment; later source changes, physical capture and release remain
separate requirements.

The independent camera-consent source `5a66ba8` passed all four jobs in
[run 42337185615](https://github.com/eepyfishy/eef/actions/runs/42337185615), with
Rust1540+1ignored/17groups and all native gates. Its additional private named-case
log checker assumed verbose test output and failed against the workflow's quiet
output; that checker failure is retained separately from the successful full run.

## In development: source-specific coordinator route checks

Coordinator workload preflight and direct route preparation now require the
reviewed source kind to match the peer's validated execution advertisement.
Generic `workload.session` and one-shot `camera.capture` capabilities cannot imply
camera workload support. The current version-two advertisement remains exactly
microphone-only; changing its source string cannot mint a compatible camera
protocol. Unsupported camera requests fail before route capacity or any offer is
created. Three added regressions cover serialized kind agreement, authenticated
registration preflight and both direct prepare/open paths, including subsequent
microphone route availability. Hosted verification is required. Compatible camera
negotiation and a complete camera runner remain future integration work.

## In development: shared Windows camera source ownership

One-shot camera dispatch now reserves a separate node-owned camera pool through
the existing owned-process bridge. Engines attached to the same node service share
that pool, while microphone and camera capacity remain independent. A successful
reserved bridge result already requires exact owned-job exit; failed or abandoned
observation retains the existing quarantine. Preparation can obtain the configured
camera runtime only with the exact service pool and resource owner. No source or
feature permission is created by that lookup. The pool conservatively allows one
camera source per node, including aliases; it does not lock other applications.

Five new cases require hosted verification: pool separation, exact owner/service
binding, service replacement, actual busy-camera dispatch refusal, and an opt-in
synthetic Python camera bridge held open behind a fixture barrier. The latter
checks exclusion during execution and reuse after observed exit twice, within each
original six-second parent deadline, without a camera, OpenCV or model. Existing
microphone tests and process-exit witnesses remain. Camera workload preparation,
runner/readiness, peer negotiation and command authoring still need integration.

## In development: independent camera ambient consent lifetime

Camera ambient supervision now checks saved and applied camera permission without
requiring microphone permission. It has its own revocation epoch: microphone-off
leaves camera consent intact, camera-off does not revoke microphone consent, and
local listening-off retires both. Denial precedes config storage, including failed
saves. Generic permission restoration cannot clear the denial; explicit local
enable permits only a fresh epoch. Runtime replacement and guard retirement bind
both input lifetimes, including a reused runtime ID. Six synthetic regressions
exercise those boundaries without a device, process, model or admitted workload.
Hosted verification is required. This consent wrapper grants no workload authority;
camera readiness, resource ownership and execution remain unavailable.

The camera producer/archive-order source `1c7016e` passed all four jobs in
[run 42334853657](https://github.com/eepyfishy/eef/actions/runs/42334853657).
The retained complete headless record contains Rust1524+1ignored across 17 groups,
all 36 native suites, camera fake-device19+pinned-transport3 and the full
prefix/firewall/listening/first-run gates. This accepts that exact synthetic
development increment, without erasing the earlier archive fixture failure or
claiming physical capture, camera admission or the later definition/consent source.

## In development: camera definitions and durable event semantics

The existing workload source definition now binds exact camera motion parameters,
resource and adapter digests. Camera event filtering, prefix validation, journal
history and completion metadata use a one-image observation stride and motion
levels `0..255`, with their own event kind. Private endpoints remain node-local;
microphone serialization/meaning and existing bounds remain. Ten new regressions
cover private binding and limits, camera transitions/uncertainty, payload/persisted
history, no replay and explicit refusal from microphone-only paths. Old microphone
fixtures now assert their source variant without changing their assertions.
Full hosted verification is required. Camera execution remains unavailable until
permission/listening/resource ownership/readiness/peer compatibility and its owned
runner are integrated, followed by command authoring and VLM/relay workflows.
See [camera integration boundaries](CAMERA-MOTION.md).

## In development: archive fixture ordering under the original short policy

Camera source run `42242697692` failed two existing occurrence-archive tests in
reservation setup: their ten-second policy preceded a later real-clock job
compilation, leaving less than the required execution allowance. Both failures
occurred before archive assertions at the same save helper. Production correctly
refused the insufficient remaining time. The archive-only fixtures now prepare
their independent job before creating the original ten-second policy, without
changing policy validity, reservations, clocks, quota/corruption assertions or
production code. A regression explicitly refuses insufficient remaining time,
pre-approval time and expiry without mutation, then admits the valid original
allowance. Full changed-source verification is required; the prior failure stays.

Independently, that failed run completed all 36 native suites and the full native
gates, including all 19 camera fake-device and three pinned-source transport cases.
It is component evidence, not acceptance of the full camera source revision or
physical devices. Saved compilation `a4977ab` passed all four jobs in run
`42239571549`, with Rust1523+1ignored and the full native gates; that separate
acceptance does not erase the later camera-run failure.

## In development: bounded camera motion producer and owned transport checks

A lazy single-open webcam/RTSP motion producer samples tiny grayscale images and
emits bounded metadata only. It validates actual geometry/types/bytes, limits
sampling and local duration, resets uncertainty on resolution change and fails
read loss without reopening. OpenCV transforms use one source-process thread;
decoder/driver resources remain separate. Nineteen fake-device cases and three
pinned-source cases through the existing owned streaming bridge are added to the
required native source suite, with prior microphone cases unchanged. No local
Python/media runtime testing or package installation is used. Full hosted
verification is pending. This is a producer increment; camera admission, leases,
resource ownership/revocation, command authoring, VLM triggers, relays and physical
acceptance remain open. See [camera motion](CAMERA-MOTION.md).

The ACK correction `dfbdfd6` and microphone executable acceptance `6a1c83d` passed
all four jobs in runs `42236696813` and `42237532926`, respectively. Each retained
raw Windows record contains Rust1518+1ignored across 17 groups, all 36 native
suites and completed prefix/firewall/listening/first-run gates. This verifies
those exact increments, including actual command/refusal/receipt behavior. It
does not accept the later saved-compilation or camera source changes, physical
devices, final main or the stable release.

## In development: explicit compilation of retained concrete input

`eefn requests compile-saved JOB_ID --revision REVISION` asks the coordinator to
compile the exact saved concrete review without recreating JSON. It resolves
input on the coordinator and reuses the original deterministic compilation
receipt, then delegates to the existing origin-scoped compiler. Current provider,
revision and immutable binding checks still apply. A matching compiled receipt
returns history before provider lookup; ordinary microphone receipt reuse remains
inspection-only. Semantic reviews without original concrete intent are refused.
The existing typed planning API and running-node service expose the same operation;
no dashboard controller, approval, execution or new persistence format is added.
Two shared contract/view cases, one CLI case, two actual credential/TLS partial-save
cases and the extended native executable fixture require hosted verification.

The ACK isolation source `dfbdfd6` passed Windows/dashboard in run `42236696813`:
raw output records Rust1510+1ignored across 17 groups, including all 34 CLI cases
at that checkpoint. Both Linux jobs passed; Windows/headless
remains in progress. This is partial evidence only, not full source acceptance.

The earlier outcome run `42234328855` is terminal failure because of its dashboard
ACK test precondition. Independently, its headless job passed Rust1517+1ignored,
all 36 native suites, the completed pre-registration-close case, firewall mocks,
listening and first-run gates. The failed overall result remains retained; later
sources still require their own full verification.

## In development: executable microphone command acceptance

The existing native input suite now additionally drives `eefn requests
submit-microphone` through its actual executable and running node API, with
credential/TLS coordinator pairing and no dashboard pages. Passive synthetic
resources exercise preparation without an LM or device permission, exact retained
receipts, conflicts/refusals, human output/nonzero exits, dropped/substituted local
replies and older API behavior. The proxy counts actual sends to reject retries;
receipt inspection and reuse must retain job state after restart and interpreter
withdrawal. Stopped-node preparation cannot launch a runtime or edit configuration.
No source device is opened, and physical acceptance remains open. These added
checks require fresh full hosted verification; syntax/source checks alone do not
establish runtime behavior. The shipping backend and existing native gates are
unchanged by this acceptance increment.

## In development: isolate ACK expiry from journal admission

Run `42234328855` passed both Linux jobs. Windows/dashboard failed before the
CLI tests: a one-second lease in the ACK inspection fixture expired during
real journal admission, at `workload_ack_reads_tests.rs:108`. The headless Rust
step passed; its native regressions are still running. These separate results
do not establish a full Windows pass or final acceptance of the parser change.

The ACK fixture now completes ordinary real admission and acquires its real
journal blocker before imposing a shorter test-only lease or session deadline
on that same proof. The helper only removes time and is absent from shipping
builds; a regression checks that it cannot restore time or change identity.
The 985-ms conservative lease window, 500-ms caller window and two-second
observation budget remain. The fixture requires the specific deadline error,
retained worker ownership, retirement to unknown and refusal to replay. It
also covers session expiry separately. Real short-proof admission and lease
challenge/expiry tests remain unchanged. This corrects a test precondition;
production deadlines, storage and authority checks are unchanged. Full hosted
verification of this follow-up is required, and earlier failures remain failed.

## In development: explicit microphone preparation outcomes

Confirmed refusals before this attempt's review checkpoint now carry bounded,
identity-checked reason codes and actionable source/resource guidance. Storage,
reply or compilation failure after entering authoring remains unconfirmed; a
refusal never claims that earlier/concurrent jobs or effects are absent. Exact
reuse of a retained uncompiled typed review now inspects its incomplete status
without retrying compilation or requiring a live source. Three shared report/
compatibility/rendering tests and one actual journal/credential-TLS partial-save
case await hosted verification. See [outcome semantics](MICROPHONE-AUTHORING.md).

Authoring source `b05e5a2` passed Linux but failed both Windows jobs in run
`42228933980`: the dashboard parser overflowed the existing one-MiB stack guard,
the headless source test exceeded its original 30-second disposable venv setup
budget, and the first native registration script timed out. The new microphone
parser now uses boxed flattened argument groups and a boxed variant; flags/defaults
are preserved and the same stack guard additionally parses the new command. The
venv fixture records bounded numeric setup/cleanup observations while retaining its
original deadline and failed outcome. The venv timeout's cause remains unproven.
Full changed-source Windows/native verification is still required.

## In development: typed microphone request authoring without JSON

The running node now has `requests submit-microphone` and a matching API adapter.
The coordinator selects a fresh disclosed source, retains immutable typed intent
and resolved bindings in the existing journal, and compiles without approving or
executing. Exact receipt reuse checks retained choices before provider lookup.
Historical records omit the new optional field; typed history is frozen across
edits and cannot be relabeled as a different source. Shared, CLI and actual origin
tests and the extended Windows source test await hosted verification. See
[microphone authoring](MICROPHONE-AUTHORING.md).

## In development: complete capability vocabulary for continuous source review

The origin-admission run `42224709777` failed its positive mailbox case. Correlated
diagnostic `e86ec21` in run `42227421006` identified the strict capability rejection:
the retained template describes both the session wrapper and microphone operation,
but admission added only the wrapper. After the existing authenticated binding and
disclosure checks, admission now adds that exact template's complete review set.
The validator, global node/plugin vocabulary, permissions and execution gates remain
unchanged. Existing positive and refusal assertions and the mailbox diagnostic await
fresh full hosted verification. See [diagnosis](WORKLOAD-ADMISSION-DIAGNOSTIC.md).

The corrected admission source `855d131` passed all four jobs in run `42228100201`,
including Rust1504+1ignored across 17 Windows groups and every native suite/gate in
the raw record. This accepts the exact source-scoped capability correction and
running-origin synthetic source workflow, not later microphone authoring, physical
devices, final main or stable release acceptance.

## In development: origin admission independent of the one-shot media plugin

New continuous-source reviews now bind a fresh authenticated disclosed node source
snapshot instead of requiring the separate one-shot audio plugin. Resource/adapter
digests and disclosure are checked before saving review; execution permissions and
owner approval remain separate. Exact retained receipts avoid current provider
lookup. Two shared credential/TLS origin-mailbox tests and the extended Windows
combined source test await changed-source hosted verification. See
[origin admission](WORKLOAD-ORIGIN-ADMISSION.md).

## In development: combined owner/origin command and real node source acceptance

A new opt-in Windows adapter test joins actual owner HTTP planning/approval,
running-origin execution, the coordinator driver and a real node source over
credential/TLS. A disposable no-pip venv supplies the synthetic microphone dependency;
shipping source and host bytes are unchanged. Completion must match both journals'
event evidence; stop/disconnect retain uncertainty, and a new explicit approved job
proves reuse without replaying or rewriting old history. Existing CI gates remain
and explicitly add the parent native-test feature. Full verification is pending.
See [combined acceptance](WORKLOAD-FULL-COMMAND-ACCEPTANCE.md).

Candidate `480e4ad` passed all four hosted jobs in run `42184728406`.
The raw Windows record contains Rust1501+1ignored across 17 groups, all 36 native
suites and the completed pre-registration-close, firewall63, listening and first-run
gates. This verifies the distinct payload checksum and that checkpoint's synthetic
device command/source workflow. It does not establish the later origin-admission
change, physical devices, final main or stable release acceptance.

Readiness source `82aeabe` passed both Linux jobs and Windows/dashboard in run
`42179897667`, but Windows/headless Rust failed the new credential/TLS source
lifecycle assertion. All 36 subsequent native scripts passed. The failure exposed
a real completion mismatch: node journal prefixes include lease/time metadata,
while coordinator prefixes contain event payloads only. The verified `480e4ad`
follow-up preserves the journal checksum and adds a separately audited payload
checksum with capability negotiation. Physical testing, final main and stable
release gates remain open.

## In development: node readiness and registration without reconnect

The node now derives source readiness from current applied resource/permission,
local listening, configured Python, workload policy and runtime state. A bounded
passive worker coalesces metadata updates without holding the live binding across
storage. Configuration and gate changes invalidate cached readiness before I/O;
the existing connection updates its registration in place. Three shared cases
and one new opt-in Windows credential/TLS running-node source case await hosted
verification. See [node readiness](WORKLOAD-NODE-READINESS.md).

Command-driver source `392a53d` passed all four jobs in run `42176299981`, with
Rust1494+1ignored and complete native Windows gates checked in the raw record.
That confirms its synthetic peer command scope, not combined real-node source,
physical two-PC, final main or stable release acceptance. Those gates remain open.

## In development: reviewed workload execution through owner commands

The existing execute backend now branches to an engine-owned workload driver.
It checks fresh credential/TLS source/runtime/policy readiness, serializes offer
and lease enqueue with stop, and retains the original issuer through bounded
authenticated frames. Events save through the existing journal writer while
control remains serviceable; completion checks the durable definition-bound
prefix. Per-job cancellation interrupts the driver, which retires authority
before the exact one-attempt stop path. Eight new journal/transport/owner-HTTP
cases await hosted verification. See [command driver](WORKLOAD-COMMAND-DRIVER.md).

The stop candidate `c61d7cc` passed both Linux jobs and Windows/dashboard in run
`42173890650`; Windows/headless native checks remain pending. Production node
execution advertising, full credential/TLS NodeClient source acceptance, the
existing main capture failure, physical testing and stable release remain open.

## In development: exact durable workload stop delivery

Issued workloads can now retain the existing jobs-stop intent and retire to
unknown without losing their definition or consumed ACK. A typed driver operation
reserves one stop send before one original-session network attempt. Its bounded
native metadata checkpoint retains actual capacity/storage ownership after caller
cancellation. Retained timestamps and confirmed intent-only receipts are immutable;
old history without the optional stop field retains its existing schema. Job
commands expose workload stop evidence and unknown effects. Eight new regressions
await hosted verification. See [stop delivery](WORKLOAD-STOP-DELIVERY.md).

Engine ownership source `9b1f880` passed all four jobs in run `42142179193`, with
Rust1478+1ignored and the full native Windows gates checked in the raw record.
Public owner start/stop integration, execution advertising, credential/TLS source
acceptance, the existing main capture failure and stable release gates stay open.

## In development: coordinator ownership during asynchronous workload issuance

Product issuance now reserves an engine-owned workload lifetime before awaiting
storage. Duplicate starts and ordinary runners cannot share that job identity.
Stop and shutdown revoke its in-memory control gate before journal work; control
enqueue shares that gate, so it cannot race past revocation. The original issuer
keeps the lifetime through ACK/lease/completion. Dropping registration does not
wait on SQLite; original reserved finalization still retains the journal and
uncertainty. Pending pre-issuance stop can cancel a plan without inventing an
execution. Existing low-level journal tests retain a test-only unowned constructor;
there is no shipping unowned constructor. Nine new lifecycle regressions await
hosted verification. See [engine ownership](WORKLOAD-ENGINE-OWNERSHIP.md).

Execution source `3cd98c6` passed all four jobs in run `42137156813`, including
Rust1465+1ignored and the complete native Windows gates. The coordinator policy
candidate `f6edf0f` also passed all four GitHub jobs in run `42138453629`, with
Rust1469+1ignored and the complete native Windows gates checked in the raw record. These source
passes do not resolve the earlier main capture deadline failure or establish
physical two-PC/stable release acceptance. Owner start/stop integration and public
execution advertising remain open.

## In development: coordinator commands for node workload policy

`eef node workload-policy --node NODE_ID show|enable|disable` now uses the same
typed node backend as local commands. The coordinator adapter requires an actual
credential/TLS grant session; writes also require the node owner's existing remote
management consent. The CLI inspects limits/runtime/revision/epoch before one
conditional mutation and never retries an uncertain reply. Permission, listening,
source startup and restart are unchanged. The owner API adapter is
`/api/commands/node/workload-policy`.

Four new cases cover request/receipt scope, CLI parsing and genuine pinned-TLS
node policy control with local/remote state equality, stale-revision refusal and
management revocation. This network case configures preferences only; it does
not prove authenticated source execution. Hosted validation is pending. Both
Linux jobs passed the preceding corrected execution source `3cd98c6` in run
`42137156813`; the complete Windows/native and four-job result remains pending.
Public execution advertising, owner start/stop integration and stable release
acceptance remain open.

## In development: node workload delivery and owner policy commands

The node connection now dispatches exact schema-two offers and correlates leases
only within its original authenticated session. It prepares the pinned source,
awaits durable consumption, flushes the consumed ACK, and then owns one source
and renewal loop together. Events follow durable appends; terminal completion
requires the existing observed-source receipt. Stop/failure rejection bypasses
queued observations and prevents further lease delivery. No public execution
advertisement is enabled yet: the coordinator owner start/stop route and complete
credential/TLS execution acceptance remain open.

`eefn workload-policy show|enable|disable` configures the backend policy without
JSON or a browser. It defaults off; limits, revision/runtime checks and a sticky
revocation epoch apply. Permission and local listening consent remain independent.
Remote policy adapters require node-owner management consent; policy revocation
uses reserved control capacity. New policy, dispatch and opt-in Windows source
tests await full changed-source hosted verification. See
[node execution and remaining acceptance](WORKLOAD-NODE-EXECUTION.md).

Initial node execution run `42136710696` failed compilation because the historical
fixture referenced `AttemptState` from the node crate instead of the coordinator
crate. The correction changes only that fixture path and this status note;
production code, assertions and all new tests are unchanged. The failed run is
retained, and fresh full changed-source verification remains required.

Admission v2 run `42133115874` passed both Linux jobs but failed an unrelated
Windows historical-receipt fixture while its two-second live issuance setup
expired. That fixture now stages explicit historical metadata in the real job
journal without creating live issuance authority. Its command, origin isolation,
read-only history and no-execution assertions remain. Runtime deadlines are
unchanged. Old negative runs remain retained; no main or release is accepted.

## In development: bounded asynchronous node consumption admission

Node consumption now awaits its existing bounded journal worker with an explicit
caller deadline clamped to the original initial lease. The original proof stays
on the caller. Native persistence owns metadata and the original final reporting
reservation; an abandoned committed reply retires to `unknown`. Cancellation,
storage contention, stop intent and late observation cannot refresh authority or
start a source. The caller then awaits the existing exact saved-ACK inspection.
Eight real-journal regressions cover admission loss, deadlines, teardown, rollback
and damaged evidence; existing admission/source fixtures await the same API.
Changed-source hosted verification is pending. See
[node admission](WORKLOAD-NODE-ADMISSION.md).

Initial admission run `42132439721` exposed an old lock-wait fixture assumption:
it required a full second on the calling thread, whereas the async waiter now
ends at its original conservative proof deadline. The fixture now captures and
asserts that exact original deadline, then drains native rollback before checking
the unchanged schema/no-consumption assertions. Production code, proof margins,
busy timeout and all eight new regressions are unchanged. The failed run is
retained; corrected-source full verification is required.

The preceding transport candidate `2dbb451` passed run `42095342427` across all
four hosted jobs, including Rust1440+1ignored and the complete native Windows
gates. That source pass does not resolve the existing main capture deadline
failure. The actual node dispatcher and owner start/stop command path remain
unfinished; execution support is not newly advertised and main is not promoted.

## In development: authenticated workload transport integration

The coordinator now has a typed session/runtime-bound workload offer and framed
lease/ACK/event/completion route. Control bypasses bounded events; active frames
retain byte/count ownership, terminal delivery drains prior events, and stale
session/caller cleanup cannot affect a replacement link. Ten regressions include
a real pinned-TLS credential-authenticated loopback challenge with simulated peer
receipts. Source execution and owner start/stop remain unavailable until the node
admission/dispatcher and runtime/CLI path are connected; no new execution support
is advertised. Full hosted and final main acceptance are required. See
[network transport](WORKLOAD-NETWORK-TRANSPORT.md).

Initial transport run `42093987281` failed compilation on two old size-counter
fixture initializers and a simulated receipt's byte-count type. Both original
counter bounds and every assertion are retained in the correction; shipping code
is unchanged. The failure is retained and corrected-source full validation is
required.

The preceding node ACK-read candidate `9b8af0e` passed source run `42087047588`
across all four jobs, Rust1430+1ignored and the complete native Windows gates.
The existing main capture deadline failure remains unresolved; this source pass
does not establish its cause or fix it. Main promotion remains held.

## In development: reserved one-shot capture failure observation

Main run `42084214870` failed an existing Windows synthetic reserved one-shot WAV
case because the Python bridge exceeded its original execution deadline. Other
node cases and the independent native gates completed; the main run remains
failed. The case now captures the existing numeric bridge timing event through a
future-local test subscriber and reports iteration/elapsed time on failure. Its
six-second deadline, two iterations, exact WAV/owned-exit assertions and shipping
code are unchanged. Cause remains unproven; this is not a claimed fix, retry or
accepted release. See [capture observation](RESERVED-CAPTURE-OBSERVATION.md).

## In development: bounded node ACK inspection before source execution

The prepared microphone runner and consumed-source supervisor now await saved ACK
inspection through the existing bounded node journal worker. Original consumption
and lease proof remain on the caller. Cancellation/failure closes that proof;
source destruction still precedes uncertainty submission using the original final
reservation. A post-read stop, original deadline, damaged ACK or lost waiter cannot
start/restart a source. Actual reads retain capacity/journal through runtime loss.
The event writer reuses checked metadata; durable event authority is unchanged.
Six real-journal regressions are added. Full hosted/native and final main acceptance
are still required. Native consumption and public execution/stop integration remain
unfinished; execution support is not newly advertised. See
[node ACK reads](WORKLOAD-NODE-ACK-READS.md).

## In development: asynchronous workload issuance

Internal issuance now uses bounded native reads/writes with an explicit original
caller deadline. Its original monotonic issuer window remains caller-owned; the
native worker receives metadata only. Issuance shares the existing ACK write
budget, while the original reporting reservation survives cancellation, a lost
committed reply and post-commit inspection. Unclaimed successful saves retire to
`Unknown`; uncertain unreadable writes deny new authority without evidence repair
or automatic retry. Eight real-SQLite coordinator regressions cover these
boundaries, including runtime destruction and actual journal ownership. Existing
issuance callers await the same internal API; public continuous execution remains
unavailable. Changed-source hosted acceptance and final main-ref acceptance are
still required. See [issuance persistence](WORKLOAD-ISSUANCE-PERSISTENCE.md).

Initial hosted compilation `42082338014` caught one remaining migrated issuance
call outside an async block in the existing manual-runtime completion case. That
call now uses the case's existing observer runtime. No shipping code or test
assertions changed in this correction; the failed run is retained and fresh full
hosted validation is required.

The issuance handoff also releases the native writer's own store reference before
waking its waiter. A successful historical packet retains its separate exact
store/reporting ownership; a lost packet still queues uncertainty before the
actual issuance drain completes. This prevents an unnecessary journal ownership
race at caller teardown. The eight added cases and production bounds are unchanged.

## In development: historical completion fixture staging

Diagnostic run `42046011083` failed a separate completion test before it reached
historical persistence: its synthetic source lease expired during journal-backed
fixture setup. That case now finishes under the existing completion-fixture
contract, then explicitly waits for its original sealed lease deadline to expire
before blocking the historical save. The read-only deadline accessor is test-only;
production lease limits and final-save waits are unchanged. All existing assertions
and live-expiry refusals remain. See [the separate failure and validation boundary](MODEL-SETUP-WAIT-OBSERVATION.md#independent-historical-completion-fixture-failure).
Fresh hosted acceptance is required; the model-setup wait cause remains open.

## In development: model setup fixture wait observations

Main run `42039659527` failed three model-setup activity waits under their original
three-second bound. The full passing `9b637b06` source does not prove a causal fix.
The shared test helper now reports bounded phase/counter/worker observations only
after the same wait fails, preserving its timeout, polling, worker and assertions.
See [failed-run evidence and diagnostic limits](MODEL-SETUP-WAIT-OBSERVATION.md).
No production behavior changes; the failure cause and release gate remain open.

## In development: asynchronous workload completion persistence

Normal completion now uses the existing native journal queue and reporting slot
reserved before issuance. The original window closes before submission; actual
historical persistence retains its slot/store after timeout or cancellation.
Failure attempts one uncertainty checkpoint on the same worker, with reporting
denial if that also fails. Identical terminal history stays read-only without
reconstructing the old issuer. Four shared real-SQLite regressions and migrated
existing cases require fresh hosted acceptance. See [completion persistence](WORKLOAD-COMPLETION-PERSISTENCE.md).
Initial issuance and other legacy writes, public continuous admission, physical
two-PC validation and stable release acceptance remain incomplete.

## In development: asynchronous workload consumption checkpoints

The first candidate `79a505d0` failed hosted test compilation: the new SQLite
contention fixture declared `TaskEngine` while its existing constructor returns
`Arc<TaskEngine>`. The fixture now declares that existing ownership type. Its
assertions and production code are unchanged; failed run `42041575687` remains
retained, and the corrected source requires fresh complete hosted acceptance.

The original issuer now awaits its durable consumption ACK through a bounded
native queue on the existing journal. Actual writes keep their slots and store
after caller cancellation; only the original live caller can mark its window
consumed after persistence. A polled cancelled operation retires the kept token,
and a late historical write cannot restore renewal authority. Four real-SQLite
contention/failure/shutdown regressions and migrated existing ACK cases require
fresh hosted acceptance. See [ACK persistence and remaining work](WORKLOAD-ACK-PERSISTENCE.md).
Initial issuance/normal completion writes, public continuous admission and physical
two-PC/stable-release acceptance remain incomplete.

## In development: asynchronous workload lease inspection

The existing issuer now awaits its bounded journal reader under the original probe
and issuer deadlines. Cancelling a polled probe retires the original token even
when its caller retains it; a native read owns no lease or issuer window. Remaining
reply budgets are computed after the read, preserving sequence and durable-ACK
requirements. Four new shared real-journal regressions and migrated existing cases
require fresh hosted acceptance. See [lease reads and remaining integration](WORKLOAD-LEASE-READS.md).
Issuance, ACK/normal completion writes, public continuous admission and physical
two-PC/stable-release acceptance remain incomplete.

## In development: nonblocking workload issuer retirement

Internal workload issuance now reserves one reporting slot before journal mutation.
Retirement closes the original issuer window immediately and queues one bounded
uncertainty checkpoint on the same journal's native worker. The actual save owns
its slot/store after caller cancellation or runtime shutdown; an unavailable
checkpoint denies new workload authority on that handle. Success releases the
slot after completion, and no retired token can renew or retry its checkpoint.

Five new real-journal regressions and adapted durable-inspection waits require
fresh hosted acceptance. See [retirement ordering, failure semantics and remaining
write integration](WORKLOAD-RETIREMENT.md). Issuance/ACK/normal completion still
need broader asynchronous integration, and public continuous execution remains
unavailable. No source, model, permission, lease or storage budget is widened.

A follow-up removes the internal one-slot floor when the owner's byte quota
cannot fit completion headroom. A sixth real-journal test holds an undersized
journal and requires immediate quota refusal before any read or issuance.
Reporting remains healthy after that refusal. The corrected source requires its
own hosted acceptance; the first retirement candidate remains separately recorded.

## In development: bounded coordinator evidence reads

The first hosted candidate `51ef0a86` failed test compilation because an existing
ignored schedule benchmark constructed `JobStore` directly without the new read
queue. That fixture now initializes the same default queue. Its benchmark,
ignore marker and production behavior are unchanged; failed run `41841502803`
remains retained and the corrected source requires a fresh hosted run.

The existing receipt, result and stop-receipt commands now use a bounded native
worker to read the same coordinator journal. Four admitted reads, including
blocked/queued operations, retain their slots until the actual work ends even
after caller cancellation. The original command deadline also bounds the
subsequent executor read. No source, lease or mutator enters this worker.
Four new real-journal regressions cover history/corruption, timer responsiveness,
capacity after cancellation, expiry and shutdown/retirement ownership; another
guards the original executor-inspection deadline before and after polling. See the
[read contract and remaining write integration](COORDINATOR-JOURNAL-READS.md).
Fresh hosted acceptance is required; public continuous launch remains incomplete.

## In development: proxy fixture process identities

The [live observation follow-up](OWNED-SOURCE-OBSERVATION.md#identity-based-proxy-fixture-follow-up)
corrects the new regression's assumption that its owned job contains exactly two
processes. Diagnostic `41199617600` retained three before the fixture's original
deadline expired, so its equality gate never released the intended helper. The
test now checks both held kernel identities instead, including a negative check
before polling the observer. Strict production all-lifetime coverage and
signalled-handle completion remain mandatory, with no new time or authority.

The unchanged reserved one-shot component passed diagnostic `41198928428`.
Full `41198879726` passed both Linux jobs, all 36 native suites and the separate
pre-registration-close regression, including finite audio and listening controls.
Its Windows Rust suites failed the proxy fixture and remain failed. The fixture
correction needs fresh complete validation; public continuous execution,
physical two-PC operation and stable release acceptance remain incomplete.

## In development: live capture-job member observation

Isolated hosted runs `41197726372` and `41198310676` confirmed the one-shot
capture failure: two lifetime processes, only one retained handle, and no active
members when cleanup inspected the job. The [observation correction](OWNED-SOURCE-OBSERVATION.md)
retains members during reserved capture's original bounded root wait, before a
helper can disappear from the final member list. The strict all-lifetime/unique
handle/signalled-exit criterion and 128-handle limit are unchanged. Missed members
still refuse completion; no timeout, coverage fallback or permission is widened.

Three new regressions cover a live native proxy/helper exit, expired root wait
and the existing bridge deadline category. The unchanged opt-in reserved one-shot
and finite audio cases require fresh hosted validation. The preceding full
`3d208117` run failed the new one-shot case and native audio; its failures remain
retained. Stable, physical and public continuous-execution acceptance remain open.

## In development: reserved one-shot capture component acceptance

An opt-in Windows regression exercises the shipping one-shot Python host with a
synthetic WAV producer, the actual owned job and microphone reservation. It repeats
the bounded exchange and requires immediate reservation reuse only after observed
owned-job exit, exact WAV length/headers and exclusion of competing sources. Its
bridge limits and six-second parent bound match the finite audio fixture; it opens
no sound driver, peer socket or dashboard. This isolates reserved capture from the
larger relay test without claiming its interruption is fixed. Hosted execution is
required; ordinary builds gain no fixture hook or additional source authority.

## In development: retained finite peer failure categories

Finite peer operations now attach [fixed failure context](PEER-FAILURE-CODES.md)
to the existing consumed report, identifying listener/connection/readiness,
authenticated channel, bounded payload, capture and playback failures. Nested
Python codes and existing stop/deadline/policy outcomes keep priority. Unknown
state, no-replay fencing, frame/schema compatibility and production budgets are
unchanged. Three new native/duplex regressions cover occupied listeners, failed
readiness with private errors/Python categories and invalid handshakes; existing
substituted-payload checks retain their assertions and add exact failure codes.

Run `41194413553` passed all 1,385 Windows headless Rust cases plus the existing
ignored test and the other three jobs, including workload receipt/reconnect
tests. Its native finite audio completion gate still failed. The combined command
candidate passed both Linux jobs; full Windows and corrected diagnostic runs
remain pending. Neither failure categories nor focused Rust acceptance establish
stable release or physical media acceptance.

## In development: lease-correct journal quota verification

Run `41193793243` passed native background-service startup, bundled inspection,
request commands and process lifetime checks, then failed finite audio completion.
It also failed the event quota regression when its single unrenewed lease expired
during real disk checkpoints. The quota case now requests sequential proofs from
one original issuer, acknowledges consumption before renewal, and waits for the
supervisor to apply each proof before writing. The original session horizon,
lease limits and quota assertions remain unchanged; a post-write live-check also
prevents a lease failure from passing as a quota refusal. Shipping runtime code
and the dedicated expiration/blocked-storage tests are unchanged.

The finite audio diagnostic had read `report.error` instead of `report.error_code`.
It now reads the actual field through a closed code list and records bounded
synthetic capture/playback call counts. Its completion/evidence assertions and
execution budgets remain unchanged. The interruption's cause is still unproven;
the failed run is retained and fresh hosted verification is required.

## In development: combined workload receipt command acceptance

A new combined integration regression exercises the real loopback owner HTTP
endpoint and two authenticated running origin nodes against a synthetic executor
receipt responder. It requires identical owner/rightful-origin history, rejection
of the other origin before executor access, and an unchanged issued coordinator
job and revision. This verifies existing command and submission wiring without
starting a source, model or dashboard; node journal reads remain separately tested.
Hosted acceptance is pending, and physical two-PC/source acceptance remains open.

## In development: workload history through existing receipt commands

The existing owner and origin-node `requests receipt` services now select a typed
workload read when the saved job contains a version-two workload. The
[inspection contract](WORKLOAD-INSPECTION.md) requires the current pinned TLS and
node credential, separate read-only support, exact original scope/definition and
the existing bounded controls. Historical sessions can be inspected after reconnect
without restoring an issuer, source or lease. Ordinary schema-one reports remain
unchanged; workload reports use a strict schema-two envelope. Reads never reconcile
jobs or claim physical termination.

Five new regressions include real loopback TLS and journal reads with synthetic
consumption, disabled/legacy refusal, reconnect, unchanged coordinator revisions,
origin fencing and strict typed confirmation. Hosted verification is pending.
Authenticated source admission/execution, long sessions, physical two-PC testing,
installer acceptance and the remaining stable roadmap are still incomplete.

## In development: native background-startup investigation

Run `41192772099` passed all 1,380 Windows headless Rust cases plus the existing
ignored case, and both Linux and Windows dashboard jobs. Its native command gate
stopped at the quiet eef startup check, before the later source/audio suites ran.
The earlier stack-overflow and audio failures remain retained; passing the Rust
source regressions does not establish complete native command acceptance.

The shell fixture now replaces coordinator ports by YAML section, avoiding chained
replacement collisions, and assigns distinct API and gateway ports. Twenty-two
pure cases cover swapped/overlapping values, line endings and malformed inputs.
Its hidden-launch observer retains the actual process handle and reports whether
the service exited or remained live, without redirecting console handles, extending
startup limits or weakening the live-service/no-console assertions. The exact cause
of the previous timeout remains unproven. Fresh hosted acceptance is required;
main, installed apps, physical nodes and release feeds are unchanged.

## In development: coordinator completion and bounded prepared runner frames

The [coordinator completion draft](WORKLOAD-JOB-COMPLETION.md) saves a compact
validated node receipt in the existing job, closes its original issuer before
storage, and preserves terminal state without reviving unknown work. Issuance
reserves completion space within the existing quota. Six new coordinator journal
tests cover ACK/sequence/session fences, duplicate/immutable completion, failed
writes, reopening and corruption. Public authenticated dispatch remains absent.

The preceding `271f45c` passed both Linux jobs and Windows dashboard tests, but
Windows headless failed a prepared-source stack overflow and a separate finite
audio pipeline result. The candidate boxes production future composition and
adds a Windows future-frame/unused-drop regression; native assertions, thread
stacks and production budgets remain unchanged. Startup observation now follows
the existing supervised session horizon while still racing source failure/expiry.
The earlier failures and the unexplained native audio interruption remain retained;
fresh full hosted validation is required before promotion.

## In development: durable prepared-source completion

The first completion candidate `0d9b083` failed compilation in run `41145734973`
because the coordinator's synthetic acknowledgement fixture omitted the new
optional `completion` field. The follow-up explicitly sets it to `None`, keeping
that fixture an accepted-only acknowledgement. The failed run remains retained.

The owned-exit correction `8ae92f6` passed all Rust cases, including the held-handle
and missed-descendant tests, but its native bundled-plugin startup gate failed
with a retained `other` failure; the exact cause is unproven. Review also found
that strict source witnesses were being required for ordinary Python calls without
a microphone reservation. The follow-up keeps strict proof on reserved sources and
restores the previous cleanup boundary for ordinary transport summaries. An added
native bundle case requires successful metadata inspection after a short-lived
owned child has already exited. Original startup assertions stay intact; fresh
full validation is required.

The [completion draft](WORKLOAD-COMPLETION.md) requires the exact prepared owned
source outcome, final filter seal and supervisor's validated finish boundary.
The bounded final worker audits the durable prefix and stores historical completion
in the existing journal with an atomic version-five marker and existing report
headroom. Reopen validates the record without restoring execution. Generic results,
failed sources and unsealed cancellations still retain uncertainty. Twelve added
shared Rust regressions and the updated combined native source test require hosted
validation. Public admission, long sessions, physical and stable acceptance remain
open; the preceding Windows exit-accounting failure remains retained.

## Accepted development checkpoint: responsive final workload reporting

Run `41142764069` passed all four hosted jobs, 1,358 Windows headless Rust tests
plus one existing ignored test, and all 36 native suites with the extra listener
close case. The final-reporting stack is on main at `20c74e8`. The first run's
immediate-read failure is retained; it was corrected by waiting for the actual
durable result through both raced handles, with production behavior and one-winner,
one-row and uncertain-state assertions preserved. This acceptance does not include
the later owned-exit or completion changes.

## In development: typed owned-source exit evidence

The private prepared source now returns opaque local process-exit evidence with
its stream summary and exact adapter digest. Its job witness can only be created
after observing that exact owned Windows job empty within the existing deadline.
Reservation release verifies job identity and refuses repeated release. Public
transport summary types and budgets remain unchanged. Two actual Windows
root/descendant regressions and one unsupported-platform pre-start regression
are added; the combined native source test checks the opaque result. Hosted
validation is pending. The journal still records uncertainty: durable completion,
authenticated public execution and physical acceptance remain incomplete.

The first typed-exit candidate's two new Windows held-handle assertions failed in
run `41143002837`. Zero active job accounting was insufficient. The follow-up
retains the exact root before resume, captures job members before termination,
requires unique held identities to cover the entire lifetime count, and waits for
all their handles to be signalled. Original assertions stay intact; a third actual
process test requires quarantine when a transient descendant's handle was missed.
This correction and its bounded 128-handle tracking need fresh hosted validation.

## In development: responsive final workload reporting

Final uncertainty persistence now uses the bounded native journal worker after
source and reporting retirement. Normal return awaits it for at most three seconds;
cancellation delegates it without blocking, even outside a Tokio runtime. One
admission-reserved final slot stays charged until the actual save ends. Failed
saves deny new workloads on the same handle, retain consumed uncertainty and never
retry or claim completion. Six new real-journal tests and strengthened cancellation
tests require responsive shutdown while storage is blocked. Hosted validation of
this change is pending; durable completion, authenticated public admission,
long-session transport and physical acceptance remain open.

The first asynchronous-finalization run `41142312081` exposed an immediate-read
assumption in the independent-handle race regression: consumption was fenced to
one winner, but its dropped token's queued final save had not finished at the
`unknown` assertion. The follow-up awaits the same durable result through both
handles. The one-winner, one-row and uncertain-state assertions remain. This is
a test synchronization correction; the original run is retained as failed and
the unchanged source requires a new hosted validation with that correction.

## Accepted development checkpoint: bounded durable source events

The [event journal draft](WORKLOAD-EVENTS.md) adds bounded event state/rows inside
the existing grant database, atomic version-four migration, shared row/page
reservations and strict read-only prefix inspection. Prepared sources save events
before invoking observers under captured lease windows; cancelled writes retain
their bounded worker slot until the worker exits. Eleven new actual-journal
regressions cover replay/conflicts, quotas, corruption/migration and real lock
contention. All four hosted jobs passed in run `41139146907`: Windows headless ran
1,352 Rust tests plus one existing ignored test and all 36 native suites with the
extra listener-close case. This checkpoint is on main. Asynchronous final
reporting above requires separate validation; durable completion, public admission
and physical acceptance remain required.

The preceding combined source checkpoint passed all four jobs in hosted run
`41135667950`: Windows headless ran 1,341 Rust tests plus one existing ignored test
and all 36 native suites with the extra listener-close case. The three opt-in
source tests used pinned Python, simulated microphone input and actual held
Windows root/descendant handles. This proves synthetic combined-path behavior,
not physical microphone or authenticated two-PC session acceptance.

## In development: combined prepared source native regressions

Three opt-in Windows unit tests now cover the combined consumed/prepared source
with pinned real Python, exact compiled adapter bytes, simulated device input,
filtered activity events and actual owned root/descendant processes. Consent
revocation and whole-future cancellation must stop a blocked read before resource
reuse. The private prelude exists only in explicit Windows test builds; shipping
builds retain the unchanged host without a selector. CI enables it only in the
Windows headless job with the existing pinned interpreter; other jobs and all
native command gates remain. Hosted validation is pending. This does not implement
durable event/completion reporting, physical device or public-session acceptance.

## In development: consumed reporting lifetime and bounded callbacks

The [reporting lifetime draft](WORKLOAD-LEASES.md#reporting-lifetime-draft) binds
read-only checkpoints to one exact consumed runner. Only validated supervisor
windows activate/update them; failed binding, return and cancellation retire them.
Each prepared source event callback now has a captured conservative window with
pre/post checks, so renewals cannot extend a stalled callback indefinitely. Eight
new tests include actual journal-mutex contention during whole-task cancellation,
plus expiry, scope and final-poll fences. Local formatting/source checks precede
hosted validation; no heavy local runtime test or capture was run. Durable event
storage/completion, authenticated public launch and physical acceptance remain open.

## In development: deterministic native readiness expiry checks

The retirement-fence candidate passed its Linux jobs, Windows dashboard job and
all Windows native command suites, but the Windows headless Rust job failed an
existing socket-readiness flag. The original cause is not proven; no main
promotion or overall acceptance follows from partial success. The fixture now
uses the existing test-only execution clock with real owned TCP sockets, keeping
required readiness and exact original deadline retirement assertions. Added
expired-before-bind and blocked-readiness tests require unknown outcomes and
resource release; a third regression checks that the system-clock wrapper does
not duplicate a large async frame. Real-clock short-lease tests and production
limits/clock selection remain unchanged. Hosted verification is pending.

## In development: bounded microphone activity events

The internal [prepared source](PREPARED-MICROPHONE.md#activity-event-filtering-draft)
filters repeated state while retaining initial state, transitions and explicit
gaps as typed metadata. It checks exact source positions and reviewed monotonic
rate, event count and encoded byte budgets before delivery. Overflow stops instead
of losing a required transition; unknown never becomes fabricated inactivity.
The existing awaited callback bounds pending events to one under lease/consent
supervision. Eight added regressions cover the filter; hosted checks are pending.
This does not add durable event/completion receipts, public launch or long-session
transport, and does not change ordinary Python limits or enable capture at startup.

## In development: source retirement before configuration waits

Runtime retirement now latches listening denial before waiting on the binding
lock used by source preparation. A separate generation token prevents a late old
guard from retiring/unbinding its replacement, including a reused UUID. Rebinding
preserves local user denial, and source completion checks the latest epoch after
its final poll. Two actual blocked-mutex regressions and one final-poll test cover
the gap identified after the first prepared-source draft. Hosted validation is
pending; public continuous launch and release acceptance remain incomplete.

The previous Windows dashboard run observed `completion_after_deadline` after
6,558 ms with a 5,000 ms pipeline grant; returning uncertainty was correct. The
positive dataflow fixture now mints an explicit existing-limit 30-second grant
after journal setup. A separate controlled-clock regression keeps the five-second
boundary and requires a late completed result to remain private, durably unknown
and non-replayable. Production budgets/expiry handling and native assertions are
unchanged. CI already runs Rust tests serially; no concurrency setting was changed.

## In development: prepared microphone source and shared owned reservation

[Prepared microphone sources](PREPARED-MICROPHONE.md) bind compiled bytes and local
private resources to the exact consumed definition. The source runs under existing
lease/stop and listening-epoch supervision. Windows finite capture shares the same
node reservation; process cancellation retains it until owned job exit is observed,
with quarantine on failed cleanup. Runtime retirement invalidates old listening
epochs without granting new consent. Fourteen new regressions cover preparation,
handoff and ownership, including held Windows root/child handles. Hosted checks are
pending. Public session launch, long-session transport, durable events/completion
and physical resource acceptance remain incomplete.

The Windows main-ref request-input regression exposed a completion-poll race:
runtime retirement could occur after the cancellation watch was polled but before
a preparation result returned. Input now fences that result against both the
generation value and unseen retirement notifications. Two controlled async tests
reproduce the unfenced ordering and require cancellation to retain priority.
Original native assertions remain; failures now include bounded status diagnostics
without request text, node identity or model output. Hosted verification is pending.

## In development: consumed source lifetime and receipt ordering

The internal consumed-workload runner drives one prepared future under the exact
initial proof, existing short renewals and stop watch. It rechecks durable evidence
before the first poll and drops the source future before final journal writes,
including whole-task cancellation. Five new actual SQLite regressions exercise
those paths and prevent treating a source return as durable completion. Hosted
validation is pending. This is not product admission: compiled source binding,
ongoing listening/runtime permission, shared resource ownership, durable events,
authenticated launch and observed process/device termination remain required.

## In development: execute reviewed streaming source bytes

The trusted Python stream bridge gains an immutable source object and a pinned
execution path. Rust and Python validate its digest before module effects; encoded
source bytes consume the existing request budget. Existing path-based extensions,
timeouts, output limits and owned Windows job handling are retained. Two new Rust
regressions and expanded native fake-device tests cover byte ownership, changed or
missing files, invalid digests/schema and request limits. Hosted checks are pending.
This closes a source substitution gap in the library; admitted continuous work,
renewal, resource accounting and durable event transport remain incomplete.

## In development: owner approval for reviewed continuous sessions

`eef requests approve-session` and its version-two owner API retain exact
source/session approval in the existing job journal. Fresh source pins and pinned
authentication are checked before saving; the engine shutdown gate excludes new
checkpoints. Exact retries inspect the original receipt without renewal. Legacy
operation approval still refuses continuous plans. Approval does not enable local
listening or start capture. Hosted validation is pending; admitted source execution,
renewable leases, durable events and observed termination remain incomplete.

## In development: authenticated continuous source planning

[Source inspection](WORKLOAD-SOURCES.md) adds local/owner CLI and API operations
that expose exact source/private-binding digests without returning private device
settings. The existing request compiler checks live pinned sessions, runtime,
origin disclosure and current source bindings before retaining a continuous
plan through the engine shutdown gate. Inspection and compilation start no
capture, approval or lease. Current changes are undergoing focused and command
regressions; authenticated execution and bounded event delivery remain open.

## In development: reviewed continuous coordinator issuance

The [coordinator issuance draft](WORKLOAD-ISSUANCE.md) extends the existing
review/job/attempt records with an exact continuous template, separate session
approval and durable issuance before an offer. V1 grant paths refuse the new
approval. ACKs precede renewal authority; interruption, immutable session identity
and restart-to-uncertain tracking prevent automatic replay. Seven focused tests
cover real temporary job databases and synthetic peer ACKs, including permanent
issuer retirement after an observed local clock failure. Both original full
local modes pass 1,283 tests plus one existing ignored test each; four affected
command suites pass. Later test-only outcome diagnostics are checked separately
from that full baseline. The retirement fix requires a new full validation;
product/authenticated runtime integration remains open.

The earlier node receipt revision `512846f` passed both local full modes and four
affected command suites, plus all 36 hosted native suites. Its Windows headless
Rust run failed the existing pipeline buffer-budget case with an unknown outcome
instead of completion. The original failed assertion omitted its error/phase and
elapsed time. A diagnostic-only follow-up preserves the original budget and
deadline while reporting those details. That follow-up's Windows dashboard run
failed a different existing positive pipeline case, also without the report in
its failing assertion. Test-only diagnostics now retain bounded error codes,
elapsed time and checkpoint counters for every uncertain pipeline outcome,
without parameters, paths or model output. Both failures remain retained and
their cause is still unproven; no unchanged run was retried or failure ignored.
The generic diagnostic revision passed Rust in all four hosted jobs, then failed
the first native fixture's temporary executable cleanup with `EBUSY` after its
process-close waits. Cleanup now permits a bounded five seconds of `EBUSY`-only
unlink observations, without replaying setup or enrollment, and records success
only after cleanup. Local first-run validation passes; hosted acceptance remains
pending. That failed run did not complete the 36 native suites.

## In development: durable workload consumption

The [node consumption journal draft](WORKLOAD-RECEIPTS.md) extends the existing
grant table with exact workload definitions and shared attempt/quota/stop
fencing. Its schema upgrade and consumption are atomic, and journal waits spend
the original lease. Dropped tokens retain uncertainty without replay or success
claims. Legacy results remain readable; operation-output readers refuse workload
rows. No command or network path invokes this internal persistence boundary.
Coordinator issuance, permissions/resource ownership, authenticated routing,
source execution and event delivery remain open; this is not product admission.

## In development: reviewed continuous session contracts

[Renewable session mechanics](WORKLOAD-LEASES.md) separate a bounded session
lifetime from its short authority windows while preserving existing v1 limits.
An exact definition binds origin, plan, source/resource/adapter, normalized
microphone parameters and memory/frame/event budgets into the lease identity.
Renewals supervise one future and cannot widen its original session end. Issuer
renewals require exact scope and an independently validated consumed-grant ACK.
The policy defaults disabled and has no exposed setting or authenticated route.
Durable issuance/consumption, ongoing local permission/resource checks, event
transport, product capture and physical acceptance remain required. This is a
backend library increment, not completed continuous workload support.

## Local development acceptance: listening consent and revocation

[Listening controls](LISTENING-CONTROL.md) add backend-owned local consent,
revision/epoch checks and a deadline-bound trusted-library revocation wrapper.
CLI and local API operations do not start capture, grant microphone permission or
authorize work. Generic restores and remote management cannot re-enable a local
denial. Both local build modes pass 1,249 tests plus one existing ignored test
each, and all five affected native suites pass. The real CLI disables a synthetic
supervised source; held creation-verified Windows handles observe its Python root
and child exit while the command API remains available. Lost acknowledgements
cause one mutation and no retry. Independent source/result reconciliation passes.
Source `ea3ae13` passes [all four validation-branch hosted jobs](https://github.com/eepyfishy/eef/actions/runs/40941061655),
including 36 Windows native suites. After the same source fast-forwarded to main,
its Windows dashboard job exceeded the Python payload fixture's 15-second child
process timeout. That fixture now permits a bounded 60 seconds for cold shell
startup and reports the actual spawn error, signal or stderr; it performs no
retry and retains all seven read-only policy checks. Main-ref acceptance of this
fix is pending. Continuous job/resource/event integration and physical gates
remain open.

## Accepted source checkpoint: streaming and microphone energy

The [microphone energy iterator](MICROPHONE-ENERGY.md) holds one blocking input
stream and reports RMS energy metadata with configurable hysteresis. Eleven
fake-device tests and three tests through the production Rust/Python stream
transport pass locally. Source gaps remain unknown, and normal completion,
iterator closure and read/validation failure exit the input context. Source
`044a21b` passes [all four main-branch hosted jobs](https://github.com/eepyfishy/eef/actions/runs/40895246064),
35 Windows native suites, the separate connection-close case and firewall mocks.
The source has no startup registration or capture command. Durable admission,
resource/listening integration, event reporting and physical acceptance remain
required before enabling continuous microphone workloads.
Energy thresholding is not speech or person recognition.

## Accepted source checkpoint: owned Python observation streams

The [streaming bridge](PYTHON-STREAMS.md) delivers bounded metadata before source
EOF and reuses the existing owned Python process/job limits. Both local build
modes pass 1,237 tests plus one existing ignored test each. Ten real-interpreter
synthetic Windows cases pass, including creation-verified producer/child exit
after cancellation and deadline expiry. Independent local evidence reconciliation
passes. Source `58ff63c` also passes [all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/40888355182),
including its 33 native suites; its successor above retains those gates. This does not enable ambient
capture or complete continuous jobs, listening controls, event reporting or
physical acceptance.

## Accepted development checkpoint: `25475b3`

Conditional local stages and safe firewall inspection pass their complete
development audit: both local modes pass 1,229 tests plus one existing ignored
test each, all 38 local native cases pass, and cached CPU lifecycle plus separate
default-build browser/copy/focus/restart checks pass. The exact published source
passes [all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/40599793148),
32 Windows native suites, the separate connection-close case and the new firewall
mock gate (63 cases on the elevated CI runner; 65 on the local filtered token).
Source/binary/runtime/model and retained-journal reconciliation pass. This is
development acceptance, not stable release, model quality or physical acceptance.

The [new deferred-script MSI probe](MSI-ROLLBACK-VALIDATION.md#deferred-script-failure-experiment-2026-10-29)
still leaves a failed per-user product registered after actual writes/publication,
even without an immediate Type 19 fault. Payloads and component markers roll
back, but registration records do not. Separate ordinary uninstall and fresh
read-only inspection clean only this synthetic product and preserve owner data.
The cause remains unproven; no public installer recipe, security policy, startup
privilege, installed application, update feed or release is changed.

## Local development acceptance: conditional stages and firewall inspection

The [conditional finite graph](CONDITIONAL-PIPELINES.md) reuses the existing
compiler, static provider union and one consumed parent grant. False conditions
can skip analysis and its data dependents, without selecting another operation
or relaxing local permissions. Missing/wrong-type guard data remains unknown;
known unsuccessful native exits still stop later work. Twelve added focused
tests, both full local modes (1,229 passed plus one existing ignored test each),
all 38 native cases, cached CPU inference/lifecycle and a separate default-build
browser/copy/focus/restart check pass. Read-only audits correlate four conditional
jobs with exact grant digests, one parent attempt and retained reports. Original
pipeline assertions, deadlines, stop guarantees and replay protection remain.
Exact-revision hosted acceptance is separate; this is not continuous/listening
completion or stable v0.4.0 acceptance.

The [firewall operator helper](WINDOWS-FIREWALL.md) also fixes a real empty-query
failure: Windows reports a filtered query with no matching rules as an error.
Policy enumeration now precedes filtering, empty rule sets do not call unscoped
application-filter queries, and genuine read failures still terminate. Expanded
mock coverage includes both roles, inactive/global blocks and policy failures;
CI has a separate Windows-only mock gate. This changes no firewall policy or
administrator requirement and does not complete installer/update rule lifecycle.

## Installer investigation: fresh standalone reproduction

A separate text-only first-install probe starts with no installed, advertised or
related product. It fails after publication and actual writes with native 1603,
yet its candidate remains installed in current-user unmanaged registration.
All five payload/inventory files and scoped component markers have rolled back;
the generated owner marker is intact. A fresh read confirms the same state.
One separately receipted normal uninstall removes only this test registration.
Read-only reconciliation verifies source/package hashes and cleanup, while
keeping rollback acceptance false. This counterexample is not limited to an
old-product removal or upgrade; the underlying cause remains unproven. Public
MSI recipes, security policy, application installations and older failed fixtures
remain unchanged. The earlier preflight field-contract refusal is retained and
occurred before any installer invocation; it is not a failed runtime replay.

## Accepted development checkpoint: `dd6ae21`

The [process-stop observation path](PROCESS-STOP-OBSERVATION.md) adds bounded
cooperative cleanup for admitted Windows direct process grants and read-only
job-ID-based inspection from the node or coordinator CLI. It requires original
stop intent and matching retained execution evidence; it never promotes v1 stop
receipts into outside-effect, rollback or job-wide proof. Both full local modes
pass 1,217 tests plus one existing ignored test each; all 38 local native cases,
cached CPU inference/lifecycle and separate browser/copy/focus/restart checks
pass. [Run 40556221544](https://github.com/eepyfishy/eef/actions/runs/40556221544)
passes all four jobs, 32 Windows native suites and the separate connection-close
case. Independent source/binary/runtime/model and read-only journal audits pass.

The earlier full native run exposed a real stack-overflow exit in paired audio.
Boxing the common capability dispatcher reduces its callers' future storage from
19,472 to 16 bytes without changing the original checks/body, stack sizes or
deadlines. A retained failing layout test becomes green, and fresh native audio
passes twice. This supports the mitigation, not a proven exact crash call site;
the failed fixture remains failed. No release, installed-node update, universal
stop, default/model quality or remaining stable v0.4.0 gate is accepted.

## Installer investigation: post-finalize removal still fails rollback

A fresh text-only experiment postpones old-product removal until after the new
installation commits. Its first eef failure occurs after product publication and
real writes, before either commit or old-product removal. Both the old product
and failed candidate remain registered as installed; nine observed old payload
hashes and both generated owner markers match. The original process is terminal
and registration access-denied entries remain in its log. The cause is unproven.

Three separately receipted ordinary uninstalls remove only this experiment's test
registrations. Fresh reads confirm all four identities absent, eleven owned
payload/inventory files absent, no scoped component-marker values and both owner
markers intact. This cleanup does not convert the original failure into a pass.
The [rollback gate](MSI-ROLLBACK-VALIDATION.md#post-finalize-removal-experiment-2026-10-28)
remains open; public MSI recipes, security policy and installed applications are
unchanged. Earlier failed fixtures and their stranded evidence are retained.

## Accepted development checkpoint: `00e3c3d`

The setup-model-check implementation passes both corrected local modes with
1,201 tests and one existing ignored test each, all 38 fresh local native cases,
fresh cached-CPU inference/lifecycle and separate default-build browser checks.
[Run 40527014975](https://github.com/eepyfishy/eef/actions/runs/40527014975)
passes all four jobs, all 32 Windows native suites and the distinct close case.
Independent source/binary/model/runtime and read-only receipt audits pass.
An attempted binary-identity shortcut failed, so no old native/model/browser
result was substituted for fresh testing. Earlier failures remain failed.
No release, default/model approval, installed/remote update, firewall mutation
or Defender clearance is claimed. Full stable v0.4.0 requirements remain open.

## Earlier development: one-shot model check after setup

Revision `260da57` passes both full local Windows modes (1,201 tests plus one
existing ignored test each), all 38 local native cases, exact persisted receipt
reconciliation, cached native-CPU inference/lifecycle and a separate default-build
browser/copy/focus/restart check. It is not fully accepted: both Linux jobs in
[run 40497997982](https://github.com/eepyfishy/eef/actions/runs/40497997982) fail to
compile an existing cross-platform model-lifecycle test. The test-only `spawn`
convenience wrapper was mistakenly gated to Windows. Its guard is corrected to
`cfg(test)` on every platform; production spawn/containment behavior is unchanged.
The failed run stays retained, and the correction needs its own validation and
hosted acceptance. No release, default, permission or installed-node change.

The [setup check controller](SETUP-MODEL-CHECKS.md) adds explicit, immutable
consent for one exact node/backend/model once its setup is applied. It waits in
the backend and reuses ordinary node-origin model verification, approval and
execution grants. Cancel-wait atomically fences only pre-launch work; lost
ownership, restart and uncertainty never rearm the operation. Shared storage and
worker admission remain bounded. The first focused run found two serde rejection
bugs; their source fixes pass a separately retained focused run. A subsequent
native run completed its inference but retained an unknown control summary
because the new summary confused compact job IDs with runtime/grant UUIDs. The
existing job-ID validator and a regression correct that contract; the failed
fixture stays unchanged. A fresh native run and independent read-only audit
verify exact receipts, cancellation/restart/no-replay behavior and pruned-job
history. A final corruption/quota guard and full regression/hosted acceptance
remain pending. No default, automatic-onboarding, physical or strong-stop claim
is added.

## Installer investigation: late transactional removal still fails

A fresh, isolated text-only MSI experiment moves old-product removal after
`InstallExecute` and still reproduces the registration rollback failure. Actual
writes and completed removal precede the intentional Type 19 failure; old payload
hashes and owner markers return, but the old product is advertised and the failed
candidate remains installed. Separate ordinary uninstalls remove only the test
registrations, leaving five small synthetic payload/inventory files and five
scoped component values as forensic evidence. No public recipe, real installation,
security policy or elevation changes. The
[failed-upgrade gate](MSI-ROLLBACK-VALIDATION.md#late-transactional-removal-experiment-2026-10-27)
remains open; changing sequencing alone is not an accepted fix.

## Accepted development checkpoint: `a356aa7`

The [native-start follow-up](NATIVE-START-DEADLINES.md) carries the existing
absolute parent budget to bounded process/Python adapters, including finite
pipeline and paired-audio stages. A final Windows check occurs while the verified
owned root remains suspended; timeout windows are intersected, not renewed.
Seven new tests pass. Both full local modes pass 1,178 tests plus one existing
ignored profiler each; all 37 local native cases pass.
[Run 40480350717](https://github.com/eepyfishy/eef/actions/runs/40480350717)
passes all four jobs, 31 Windows native suites and the distinct connection-close
case. Cached CPU inference/lifecycle and separate browser/copy/focus/restart
checks pass independent source, binary, model/runtime and read-only journal
reconciliation. An observer's fixed child-count failure stays retained; its
corrected read-only audit distinguishes additional schedule polls from work
attempts without replay or relaxed runtime assertions.

This does not upgrade intent-only stop or `rpc_future_only` timing into a hard
real-time/physical guarantee. No release, installed-node update, model/default,
permission, firewall or signing/Defender change. Strong stop/continuous workloads,
approved model quality/automatic onboarding, physical current-protocol two-PC,
production MSI recovery and remaining roadmap requirements stay open.

## Accepted development checkpoint: `f50a5a1`

[Run 40408873600](https://github.com/eepyfishy/eef/actions/runs/40408873600)
passes all four jobs, all 31 Windows native suites and the distinct
pre-registration-close case. Both local Rust modes pass 1,171 tests plus the
existing ignored profiler each; all 37 local native cases pass. Separate cached
CPU inference/lifecycle and default-feature browser/copy/focus/restart regressions
pass independent source, binary, runtime/model and read-only journal reconciliation.
No model weights are downloaded or copied, and no installed/physical node is updated.

This accepts the private grant-clock/direct-future correction, owned-launch
journal yield, numeric-only startup observations, process-local Windows thread
lookup and one-call schedule-definition index at that exact revision. The
firewall command has 51 mocked checks, not elevated rule-creation or installer
lifecycle acceptance. Earlier failed runs remain failed evidence; their exact
causes are not established merely by later passes.

The authoring pipeline itself passed all original assertions, but its wrapper
then failed collecting a failure-only log. A separate read-only reconciliation
used its existing successful harness exit and unchanged databases: two jobs had
matching durable executor receipts and the schedule was exhausted. No work was
rerun or result rewritten to make that observation succeed. The final native
batch independently passed the original pipeline again.

This is source-only development acceptance. No release/tag, stable update feed,
model/default, permission, firewall, elevation, signing/Defender or physical-node
change is made. Model quality/automatic onboarding, general planning/continuation,
continuous workloads/strong stop/resource budgets, physical two-PC, full MSI
recovery and the other remaining roadmap requirements are still open.

## In development: one-call schedule dependency indexing

The [schedule definition-read follow-up](SCHEDULE-DEFINITION-READS.md) removes
duplicate definition validation within a single locked snapshot. All policies
and original record/compiler/generation predicates remain checked; no index
survives a call or write. Three focused parity/corruption/work-count tests and
fresh regression acceptance are pending. The preceding owned-thread draft
passes 17 focused tests and both native lifetime/Python suites, but its complete
pipeline remains failed: two successful jobs are retained while the schedule is
still in flight at the original observation deadline. No budget is increased.

## In development: process-local owned-thread lookup

The [Windows startup follow-up](WINDOWS-OWNED-THREAD.md) replaces a whole-PC
thread walk with a thread-ID-only query against the newly suspended, already
job-contained child. A separate native comparison found the same primary thread
through both APIs without ever resuming it, and measured substantially lower
query cost on this host. Exact ownership/completeness checks and fail-closed
resume ordering remain; no fallback, grant or deadline change is added. Four
selector tests and fresh native lifetime/Python/pipeline acceptance are pending.
The preceding instrumented draft passes 12 focused Python tests and builds fresh
native apps, but fails the pipeline's first positive capture; it is not accepted.

## In development: bounded Python exchange timing

The combined grant-clock/launch-journal draft's next native pipeline run failed
an existing Python pressure assertion: deadline refusal arrived instead of the
required stdout-limit refusal. No abnormal native exit was observed; the exact
cause remains unconfirmed. The [opt-in timing observations](PYTHON-STARTUP-DIAGNOSTICS.md#in-development-opt-in-exchange-timing)
separate numeric setup/spawn/exchange/cleanup and Windows containment timings
without child text, paths or IDs. No budget or original assertion is relaxed.
Focused tests and a fresh source-pinned diagnostic run remain pending.

## In development: journal-friendly owned-launch observations

The [timer follow-up](SCHEDULE-LAUNCH-JOURNAL.md) addresses observed multi-second
journal contention during a recurring launch. An already-owned launch's periodic
no-op observer yields the journal, but clock-discontinuity handling, real launch
fences, stop/shutdown and validated settlement remain unchanged. A held-journal
regression fails before the change and its clock-fence negative control passes.
The preceding corrected clock draft clears paired audio with no abnormal process
exit but its full native fixture remains failed at `job_unresolved`; no cause or
full acceptance is inferred from partial progress. Fresh validation is pending.

## In development: deterministic grant-cleanup ordering

The [cleanup clock follow-up](GRANT-CLEANUP-CLOCK.md) separates synthetic
in-flight deadline testing from real expired-before-start refusal. A private
clock seam retains the normal real-clock entry point and all production lease,
policy, stop and final-checkpoint guards. Controlled tests retain every original
ownership/journal/report/no-replay assertion; separate real-clock expiry and
wall-drift cases add negative coverage. The initial unpublished draft passed
both full Rust modes but failed a native audio pipeline with a destination stack
overflow before admission. A focused layout regression proves an extra stored
async frame; the corrected wrapper returns the implementation future directly.
Old failures are retained. Fresh validation is pending, not acceptance.

## Accepted development checkpoint: `73252fe`

[Run 40302593200](https://github.com/eepyfishy/eef/actions/runs/40302593200)
passes all four jobs, all 31 Windows native suites and the distinct prefix-close
case. Both local Rust modes pass 1,157 tests plus one existing ignored profiler
each; 37 local native cases and both existing Python layouts pass. Independent
reconciliation verifies source/artifact boundaries, retained failure evidence and
process retirement. The successful hosted run does not exercise the failed-Rust
continuation branch or explain either earlier hosted failure. It does not accept
subsequent clock changes or close any remaining stable-release requirement.

## In development: independent native CI observations

At `4a9a24f`, both local Rust modes pass 1,157 tests plus one existing ignored
profiler each; 37 native cases, ten component observations and a separate existing
regular-Python check pass independent reconciliation. However,
[run 40298967494](https://github.com/eepyfishy/eef/actions/runs/40298967494)
fails Windows headless at an existing grant-cleanup first-poll assertion before
reaching Python. Three other jobs pass. Neither that timing stage nor the earlier
`5b48055` hosted Python failure is explained by a green local run.

The [CI observability follow-up](PYTHON-STARTUP-DIAGNOSTICS.md#independent-ci-observations-not-relaxed-acceptance)
allows native diagnostics after a failed Rust test only when a fresh native build
succeeds. Failed tests still fail the job; cancellation, skipped setup and stale
binaries cannot authorize native execution. No assertion, timeout, permission,
model/default, installed node, release/feed or other acceptance gate is changed.

## In development: typed Python startup observations

The [startup diagnostic follow-up](PYTHON-STARTUP-DIAGNOSTICS.md) preserves
bounded interpreter failure categories and built-in/custom plugin attempt counts
in backend status/explicit exports. An independent fixture whitelist excludes
private output and IDs from hosted failure diagnostics. Startup observations are
not readiness, physical media health or permission authority; budgets and original
fixture assertions are retained. New controlled failure and hostile-input checks
require fresh regression/hosted acceptance.

The preceding `5b48055` has complete local Rust/native/CPU/browser evidence, but
[run 40291186483](https://github.com/eepyfishy/eef/actions/runs/40291186483)
remains failed: three jobs pass, Windows headless fails at the selected bundled
plugin marker. The exact hosted cause is unconfirmed despite both trusted local
Python layouts passing. No signing/Defender, MSI rollback, physical or release
acceptance is inferred, and no model/default or installed-node policy changes.

## In development: managed Python import-cache writes

A native regression against the accepted `32d2c02` bridge reproduces automatic
cache creation beside a synthetic plugin. The [cache follow-up](PYTHON-PAYLOAD-CACHES.md)
shares isolated UTF-8/no-bytecode launch arguments across availability and plugin
calls, adds no-bytecode bundle probes and rejects dirty/link-containing Python
staging without deleting files or loosening inventory checks. Nine focused Rust
tests and seven read-only staging checks pass. The original bridge's UTF-8,
memory, output, deadline, descendant and cancellation assertions are retained;
full native/workspace and fresh hosted acceptance remain separate.

This does not ignore existing bytecode, sandbox plugins, recertify the previously
failed cached-Python inventory, clear MSI rollback or imply signing/Defender
approval. No model/default, release/feed or installed-node change.

## Interpreter quality diagnostic: field order is insufficient

The [fixed property-order comparison](experiments/interpreter-property-order.md)
completes eighty captured requests using the existing verified 2B artifact,
matching Rust reference/validator, identical schema semantics and frozen cases.
Goal-first improves labels only from 27/40 to 29/40; unnecessary questions fall
13 to 9 and literal template goals 26 to 11, with no required questions lost.
Manual review still finds clear-request failures and poorly grounded questions.
No production serializer, prompt, model default or acceptance criterion changes.
The initial numeric-exit-only auditor remains failed; a separate corrected audit
leaves native exit codes unconfirmed and independently verifies process retirement
without rerunning inference. This is diagnostic, not independent/public-node
quality, bootstrap or stable-release acceptance.

## Accepted development checkpoint: `32d2c02`

The service-startup fix passes all four hosted jobs and the exact thirty-one main
Windows native suites plus the distinct pre-registration-close case in
[run 40284296697](https://github.com/eepyfishy/eef/actions/runs/40284296697).
Both local Rust modes pass 1,153 tests plus one existing ignored profiler each;
thirty-seven final native cases, cached native-CPU owner workflow and separate
default-feature browser regression pass. Independent reconciliation verifies
330 source hashes, current default app hashes, cached native runtime/model bytes,
the retained model-check intent after explicit source removal, unchanged read-only
database bytes and no remaining owned app/helper/compiler/model processes.
This accepts that exact revision, not subsequent Python changes, an entire cached
Python bundle, model quality/default/onboarding, physical PCs, MSI rollback or
stable v0.4.0. Original failed observations remain retained.

## In development: service startup versus offline commands

The previous `177334b` hosted run passes three jobs but fails Windows headless
at node output, reporting a runtime exit code zero before registration. That
run remains failed. A controlled local reproduction against its accepted app
hashes demonstrates the same silent exit when an offline command owns the
configuration instance lock and no service is running; the hosted failure's
exact cause remains unproven without its private process output.

The [startup ownership follow-up](SERVICE-STARTUP.md) separates service-start
ownership from the existing command lock for both roles. Startup waits briefly
without initializing settings or starting services. Persistent contention is an
explicit error; duplicate current launches cannot steal an initializing owner.
Old commands keep their lock interface, no older runtime is evicted, and both
guards are released before existing update handoff.

Seven focused Rust tests and a real-executable fixture pass for both eefn and
eef, covering command release, pending duplicates, no early API/config writes,
matching command runtime, persistent-contention error and an explicit later
launch. CI adds this regression while retaining all original node-output checks
and deadlines. Full Rust/native, browser and new exact-revision hosted acceptance
remain separate; this is not a release, model policy or installed-node update.

## Locally verified: same-PC test listener isolation

Thirty-six template-based same-PC fixtures now read an explicit loopback-only
coordinator template through a shared helper. Production LAN defaults, the real
no-config first-initialization test and the wildcard owner-API rejection test
remain unchanged. Only the helper import and template-read expression change
in each migrated fixture; every existing assertion is retained.

Two newline cases, 31 refusal cases, 38 JavaScript syntax checks and 36 native
cases pass locally. The native epoch covers 29 main suites and seven additional
cases, with independent reconciliation of unchanged 327-source/eleven-artifact
hashes and retirement of owned app/helper/compiler processes. The genuine
first-initialization gate is not rerun unattended locally; CI still requires it.
Four sampled app listeners are loopback-only, not a whole-epoch socket trace or
proof of universal Windows dialog suppression. CPU and browser follow-ups are
separate from this native checkpoint.

Read-only inspection finds persistent rules already present for both debug
executables. No firewall rule, notification, adapter category, startup elevation
or security setting is changed. New installation paths can still need legitimate
Windows approval; installer firewall integration and physical connectivity are
not claimed complete. See [firewall scope and limitations](WINDOWS-FIREWALL.md).
No deployment, release/feed change or model policy change.

## In development: durable intent before model-check preparation

A controlled native test reproduces a repeated owner model-check start issuing
preparation, approval and execution after an earlier unconfirmed preparation
left no source. The [backend follow-up](MODEL-VERIFICATION.md#pre-preparation-intent-follow-up-in-development)
commits an immutable, quota-accounted intent before remote preparation. Exact
reuse only inspects retained history; missing source remains unknown, not a new
start. Restart, changed consent and finished-job removal do not renew authority.

All eighteen focused tests and a fresh native fixture pass, preserving original
assertions and adding failed-preparation/restart/removal coverage. Both full Rust
modes pass 1,146 tests plus one existing ignored profiler across fourteen groups.
Thirty main native suites, two cached-runtime suites and one distinct connection-
order case pass against unchanged 325-source/eleven-artifact hashes. Independent
read-only reconciliation confirms the final intent database and zero remaining
owned app/helper/compiler processes. Real-CPU/browser follow-ups remain separate.
It adds no automatic inference consent or setup-health worker and does not close
the remaining model, physical, MSI or release gates. No deployment is made.

The preceding fixture revision `8509ecd` passes all four hosted jobs, thirty
ordered Windows native suites plus the distinct pre-registration-close case in
[run 40225259104](https://github.com/eepyfishy/eef/actions/runs/40225259104).
Its audit verifies fifteen pure fixture-state cases, planner/version boundaries
and expanded non-installing MSI refusal checks. That exact-revision acceptance
does not cover this subsequent backend change or clear actual MSI rollback.

## Read-only physical-node checkpoint: 2026-10-26

A fresh isolated coordinator using the unchanged, locally accepted `7df79a1`
application artifacts observes the previously tested second PC registering with
the same stable node ID. Public command replies confirm remote management is
allowed, zero saved model selections and installed/current `0.4.0-alpha.6`.
No jobs, updates, node restarts, permission changes or model operations are sent.
Installed owner configuration and all eleven accepted artifact hashes remain
unchanged. The temporary coordinator is retired; the physical node is not stopped.

The first cleanup guard refuses a sub-microsecond CIM/native timestamp mismatch.
A separately recorded cleanup verifies the exact native start time, executable,
private database/configuration, runtime ID and empty job state before retiring
only that owned coordinator. The original failed guard remains retained. Both
JSON command replies are independently reconciled, but their native exit codes
were not captured and are explicitly unconfirmed; reply success is not substituted
for process-exit evidence. Private logs/configuration are not published.

This is fresh registration/management-read evidence, not private-pairing or
current-protocol workload acceptance. A compatible node update and supported
private enrollment remain prerequisites to the physical request/plan/grant/result
test. It does not close model/default/onboarding, continuous-media, MSI rollback,
signing/Defender or stable-release gates. No release or automatic-update change.

## Locally verified, unreleased: node-output fixture registration ownership

The [transport fixture follow-up](TRANSPORT-OUTPUT.md#fixture-registration-ownership-follow-up-2026-10-26)
corrects a proven test-ownership error: a closed probe-only first socket prevents
selection of a later healthy authenticated registration. A controlled pre-fix
run retains the timeout despite observed registration/heartbeats. The corrected
fixture claims exactly one authenticated registration, never hands mutation
ownership to reconnects, preserves 20-second bounds and retains every previous
settings/runtime/input-channel/no-replay assertion. No node runtime code changes.

Fifteen pure checks, two distinct native positive cases and a confirmed missing-
binary diagnostic failure pass locally against unchanged source/artifact hashes.
Public failure diagnostics exclude arbitrary/private text; detailed process/error
evidence remains ignored/private. CI retains thirty main suites and adds one
explicit extra native case. `2a66c47` hosted run 40222139226 passes all Rust modes
and expanded MSI probe checks but fails the nineteenth native suite; its exact
hosted timeout cause is unproven and the run remains failed. New hosted acceptance
is separate. MSI rollback, model/default/onboarding, physical two-PC and all other
release gates remain open; no policy, user install, model or feed changes.

## Unresolved, unreleased: post-write MSI upgrade rollback

The new [separately guarded probe](MSI-ROLLBACK-VALIDATION.md) deliberately fails
after native file/registry operations execute. It restores old payload hashes and
owner markers but exposes inconsistent product registration: old eef is advertised
rather than fully installed and the failed candidate remains registered. A fresh
process confirms this alongside native access-denied rollback records. The test
halts, retains exact source/logs and does not downgrade its assertions. Explicit
normal uninstalls subsequently remove only those known synthetic products and
preserve owner markers, but five generated payload/inventory files and five
component-marker values remain. This is partial registration cleanup, not complete
uninstall/recovery acceptance; the stranded artifacts and failure evidence remain.

Non-installing probe comparison/refusal coverage and a normal-lifecycle regression
pass separately: eight probe refusals per role, six version boundaries and 24
ordinary refusals; ten normal native operations with all ten durable native-exit
receipts and owner-preserving uninstall. Independent read-only reconciliation
passes without approving failed rollback. The helper retains native exit before
fallible observation.
Application sources, models, owner settings, security policy and remote nodes are
unchanged; this is not release/rollback acceptance. The preceding packaging
`eb3f4ef` separately passes all four jobs and thirty Windows native suites in
[run 40219615827](https://github.com/eepyfishy/eef/actions/runs/40219615827). That run
does not cover this later probe or clear real-application migration/rollback,
locked-file, approved-model, second-PC, installer UI/startup or Defender gates.

## Locally verified, unreleased: native MSI major-upgrade recipe

The [major-upgrade-v1 contract](MSI-UPGRADE-POLICY.md) adds role/namespace-scoped
older-product removal inside the native transaction and detect-only newer-product
refusal before transaction initialization. The only custom action is an exact
MSI Type 19 error message, not executable code or a script. The independent
inspector verifies both complete sequences, ranges/flags, secure properties and
fixed message. Unknown policies fail closed; legacy read-only diagnostics need
explicit consent and do not gain recipe or release approval.

Non-installing authoring passes both roles, six version boundaries and 24 refused
recipes per role. The separate opt-in standard-user synthetic lifecycle passes
ten native operations: install both roles, upgrade each, refuse each downgrade,
explicitly reinstall each same newer package and uninstall both. Independent
read-only reconciliation verifies current-user registration, role isolation,
payload/owner observations, removal of all owned files/component values and
unchanged retained owner markers. No real application payload is launched and
no user installation is touched. An early audit observation of an incomplete
legacy readback is retained; only the read-only audit repeats after that original
dependency exits, without replaying a native transaction.

Application sources/binaries remain at the accepted `7df79a1` baseline, whose
[run 40206970109](https://github.com/eepyfishy/eef/actions/runs/40206970109) passes
all four jobs, the exact thirty Windows native suites, version policy, planner,
native authoring and naming checks. That older run does not accept the new MSI
recipe; fresh exact-revision hosted checks remain pending. Current-application
upgrade/rollback, production/EXE/updater migration, locked files, setup UI/startup,
approved model onboarding, second-PC and signing/Defender gates remain open.
No release, installed user app, remote node, model default or update feed changes.

## Locally verified, unreleased: Windows live-reader publication

The `fcd559f` [hosted run](https://github.com/eepyfishy/eef/actions/runs/40198635175)
passes all four Rust modes and the new MSI version-policy/authoring steps, but
fails a repair-receipt readiness assertion. The correction requires the exact
operation's active downloading status, not an older admitted snapshot followed
by a later socket event. Seven deterministic observation cases preserve the
original phase assertions and thirty-second bound; helper exit fails promptly.

Repeated local checks retain a separate Windows access-denied publication failure
under concurrent ordinary readers. The [shared Windows writer](ATOMIC-SETTINGS.md#windows-live-reader-follow-up-in-development)
now uses a synchronized staging file and one native replace/POSIX rename while
preserving normal DELETE access checks, read-only/delete-sharing refusals and
old-reader snapshots. There is no retry, copy fallback, permission/security
bypass or change to no-clobber/non-Windows publication.

Both full Rust modes pass 1,138 tests plus one ignored profiler each. Fresh
applications pass thirty-two native suites, five additional independent receipt
fixtures and the unchanged browser regression against frozen source and eleven
native artifact hashes. A separate stress executable including the actual shared
source completes 5,000 writes and 4,033 full-record reads with no errors. The
cached real-CPU owner workflow and independent read-only audit also pass; no model
is downloaded/copied or approved for interpretation/default quality. The original
standalone loader failure is retained and corrected through a process-local
compiler-runtime search path without replaying completed suites. Hosted follow-up
remains separate and pending. Retained failures are not relabeled as successful runs.
No version, release, installed user application, remote node, model default or
update policy changes. MSI installed-version/upgrade/migration, automatic model
onboarding/quality, physical second-PC, signing/Defender and stable-release gates
remain open; this fix does not replace or narrow them.

## Locally verified, unreleased: MSI source-version encoding enforcement

The [packed-patch-v1 policy](MSI-VERSION-POLICY.md) maps supported canonical source
versions to three-field numeric MSI versions while preserving prerelease/stable
and patch order. Out-of-range or noncanonical versions and arbitrary explicit
numeric overrides fail before authoring. The author derives the numeric value
when omitted; the inspector independently verifies the embedded relation in
PowerShell. Missing markers require explicit legacy diagnostic consent and
never acquire version-policy approval; unknown markers remain refused even with
that diagnostic switch. Automatic updates still use canonical source versions
and never select prereleases.

Source-hash-locked local checks and independent read-only reconciliation pass:
thirteen policy cases, all 48,640 supported patch/phase/sequence positions,
thirty-five planner cases, both native role recipes, six native boundary
packages and thirteen refused mutations per role. Both retained real recovery
MSIs remain unchanged and inspect only as unverified legacy versions. No MSI is
installed or payload launched by this increment. Application sources, models,
update feeds and existing owner settings are unchanged. Hosted acceptance of
this new source remains separate; actual upgrade/downgrade/migration, UI/startup,
locked files, real rollback, default model, second-PC and signing/Defender gates
remain open. The prior `75bf6a7` documentation-only checkpoint separately passes
all four jobs and the exact thirty native suites in
[run 40196510127](https://github.com/eepyfishy/eef/actions/runs/40196510127).

## Verified development checkpoint: current MSI two-role lifecycle

Published `f9951af` passes all four hosted jobs, the exact thirty-suite Windows
native dispatch, standalone thirty-four-case planner, native development MSI
authoring and naming checks in
[run 40194073272](https://github.com/eepyfishy/eef/actions/runs/40194073272).
Both full local Rust modes pass 1,132 tests plus one ignored each. Fresh
default-feature apps pass the existing browser regression against unchanged
application hashes.

Separate current-payload MSI authoring and independent plan/component/hash
reconciliation pass. A controlled standard-user install of both roles then proves
standalone node startup, automatic default registration, stable ID/hostname,
explicit private enrollment, command-owned permission configuration, node restart,
bundled runtime probes and cold relaunch with saved bytes preserved. No JSON or
port arguments are supplied to the applications; no model is selected/downloaded.
Both missing-file repairs and uninstalls pass with all six owner files per role
unchanged. Independent native registration/file/hash inspection confirms removal
of package-owned resources and retirement of test applications. All six MSI
transactions return zero without an administrator token or elevation request.

The initial cross-drive test-README move fails before repair. That test-harness
failure/source is retained; guarded copy/hash/exact-file removal preparation
continues from verified existing state, without reinstalling or relaunching work.
See [the lifecycle scope](MSI-PACKAGING.md#current-application-lifecycle-checkpoint-2026-10-25-development-only).
These are guarded developer packages, not releases: setup UI/startup integration,
production identities/version ordering, reinstall/migration/upgrade/locked-file/
real rollback, automatic approved model onboarding, second-PC and signing/Defender
acceptance remain open. Existing user installations and releases are unchanged.

## Locally verified, unreleased: native MSI authoring and lowercase naming

The development-only MSI author and independent database inspector now cover
both role payloads, regenerated file inventories, scoped per-user component
ownership, verified embedded cabinets and exact standard action sequences.
Synthetic fixtures reject seven altered recipes per role without installation
or payload execution. An earlier separate checkpoint also authored the accepted
`4ea7964` applications with cached runtimes; those artifacts were not installed
and are not evidence for subsequent source changes.

Maintained project branding is strictly `eef` and `eefn`, including comments,
command messages, installer display names, UI and sentence starts. A persistent
project rule and shared CI naming regression preserve this convention without
changing existing environment identifiers, verification markers or legacy
package/discovery recognition. Owner settings and installed applications were
not rewritten.

The naming checkpoint passes both complete Rust modes: 1,132 tests plus one
existing ignored profiler each. The read-only naming scan passes 428 maintained
text files; workflow, dashboard syntax and backend-boundary checks pass. The
native two-role authoring/refusal regression passes again against unchanged
evaluated source hashes. Hosted verification of this combined increment remains
separate. Real application installation/first launch, migration, repair/uninstall,
startup choices, rollback, signing/Defender and stable-release acceptance remain
open. This is not a released MSI or an approved default model.

## Locally verified, unreleased: optional Granite choice; default quality rejected

One optional manual catalog entry pins the publisher's Granite 4.0 1B GGUF;
there is no default, prompt, schema, validator or permission change. Explicit
download/verification and isolated CPU lifecycle pass. Both fixed production
quality suites finish, but match only 11/20 and 6/20 labels, ask unnecessary
questions on every clear case and copy twenty-five example goals. Default
candidacy is rejected. Both full Rust modes pass 1,107 tests plus one existing
ignored profiler each; eight catalog/model-focused native suites pass against
unchanged source/artifact hashes. The nine final artifacts match those actually
used by lifecycle and quality evaluation, and no matching fixture processes
remain observed. The 304-file evaluated source/resource/workflow set differs
from the preceding shell checkpoint only in catalog data, not Rust code.
Read-only records are `.validation/granite-candidate-acceptance.json` and
`.validation/granite-catalog-regression-acceptance.json`. This does not claim all
thirty-one native suites for the new catalog change. Hosted, semantic/default,
automatic onboarding, physical-workload and stable-release gates remain separate.
See [the measured scope](MODEL-CANDIDATE-EVALUATION.md#granite-40-1b-candidate-2026-10-25-not-default-approved).

## Locally verified, unreleased: Windows shell I/O and selected-command completion

The real-node preflight exposed missing output/exit observations from direct
PowerShell calls to GUI-subsystem role executables. Both command entrypoints
now use console semantics; only exclusively owned service consoles without
redirected handles may be detached. Selected-package commands wait for child
completion and forward its exit code; service handoff keeps retirement semantics.
Two focused ownership tests, legacy-flag classification and fresh headless builds
pass. Corrected real PowerShell checks pass twenty-four command/handoff cases
plus both live hidden-service console checks. Node legacy one-shot flags are not
service launches. The earlier combined run was deliberately interrupted to fix
that classification, not accepted despite its two full modes passing 1,106 tests
plus one ignored each. The corrected two full modes each pass 1,107 tests plus
one existing ignored profiler across fourteen groups. All thirty-one native
suites pass sequentially with 304 source/resource/workflow and nine native
artifact hashes unchanged; no matching fixture app/model processes remain
observed. Independent records are `.validation/windows-console-acceptance.json`
and its process observation. Real-CPU fixture `real-model-qaQaMt` also passes the
selected owner check with ordinary grants, retained results/no replay, removal,
unload/reload, restart, idle and on-demand regressions using unchanged cached
weights and matching apps. No weights were downloaded/copied, and no matching
processes remain observed. Its record is
`.validation/windows-console-real-cpu-acceptance.json`. Published source
`6aa2adec510462f555cd34a1ec1f3ec71b96c64b` also passes all four hosted jobs and
the exact twenty-nine-suite native dispatch in
[run 40145011857](https://github.com/eepyfishy/eef/actions/runs/40145011857);
`.validation/windows-console-ci-acceptance.json` records the independent audit.
This does not accept subsequent catalog edits. Default/model quality, automatic
onboarding, physical workload and full release acceptance remain separate/open.
See [scope and verification](WINDOWS-COMMAND-ENTRYPOINTS.md).

## Verified: published model-check CI and physical legacy control

Published source `1babe4f434a12d706d18442dbcb78b756c3a3426` passes all four jobs in
[hosted run 40139874670](https://github.com/eepyfishy/eef/actions/runs/40139874670).
Its completed Windows headless log confirms all twenty-eight selected native
suites in exact order; `.validation/1babe4f-ci-acceptance.json` records the audit.
This closes that checkpoint's pending hosted status, not the later shell edits.

The isolated coordinator also registered the owner's physical second PC running
alpha.6, inspected its supported read/management/update state, and sent exactly
one supported node-app restart. The same stable ID reconnected with a new runtime;
permissions, metadata and installed local coordinator config remained unchanged.
No jobs, model selection, update, permission change or inference was requested.
The record is `.validation/physical-node-control-acceptance.json`. The empty local
diagnostic coordinator was then retired after checking its PID/executable/config,
runtime and zero-job state; installed apps and the remote node were not stopped.

The remote node is older and legacy-authenticated, not compatible/pinned for the
current reviewed-workload gate. Upgrade and private pairing remain prerequisites;
no old workload RPC, shell bootstrap or weakened trust was used to substitute for
them. This is physical legacy-control evidence, not Node A interpretation through
eef grants to Node B execution/results, automatic onboarding, MSI, signing,
Defender or stable v0.4.0 acceptance.

## Locally accepted, unreleased: backend-selected check and readiness guidance

`eef node verify-model ... start` now submits the new `start_selected` owner
command, leaving model resolution and setup/permission reads in eef. The backend
checks retained history before contacting the node, so repeats can inspect the
original operation offline or after selection/runtime changes. Fresh starts
require a confirmed single saved/applied interpreter and current local management
consent. Typed readiness guidance cannot choose a model, change permissions,
restart or replay inference. Existing explicit-definition start/inspect reply
shapes remain unchanged. All ten focused coordinator tests pass. Missing-model
guidance preserves existing setup approval, unapproved-default and retained/
unavailable-evidence guidance rather than suggesting a replacement interpreter.
Both full Rust feature modes pass 1,104 tests plus one existing ignored profiler
each, and all thirty native suites pass sequentially against unchanged hashes:
302 source/resource/workflow files and nine native artifacts. The read-only
record is `.validation/model-check-readiness-acceptance.json`; no matching native
fixture processes remain observed. Real CPU fixture `real-model-crr4WA` also
passes the selected owner command, ordinary grants, retained results/no replay,
model removal, lifecycle and on-demand regression with unchanged cached weights
and apps matching the full native run. Its independent record is
`.validation/model-check-readiness-real-cpu-acceptance.json`; no matching fixture
app/model processes remain observed. No weights were downloaded or copied.
Partial pre-guidance compilation and the corrected fixture's private-constructor
compiler failure remain recorded, not accepted. Hosted acceptance of this
follow-up, approved defaults/interpretation quality, automatic onboarding,
physical two-PC and stable-release gates remain separate and open.
See [the command contract](MODEL-VERIFICATION.md).

## Locally accepted, unreleased: explicit model-check workflow

Shared fixed-source authoring and node preparation use the existing review/
compiler without granting approval themselves. The owner backend and typed
`eef node verify-model` commands now require explicit inference consent and use
ordinary approval/issuance; receipt reuse only observes retained history.
Inspection distinguishes returned text from missing, failed and unknown evidence,
without asserting quality or current health. Owner/fence/build/native local
validation passes; hosted and stable-release acceptance remain separate. Focused native fixture
`model-verification-lhIyiw` passes explicit owner inference, lost-reply receipt
inspection/no replay, empty output, revocation and both restarts. Four node fence
tests and CLI consent parsing pass. The pre-offline-correction headless mode
passes 1,098 tests plus one ignored; its default compile was deliberately stopped
after review found an unnecessary live-node dependency in historical reads.
Final reports now prefer the coordinator journal with exact grant checks and
labelled evidence provenance. Five corrected coordinator tests and native
`model-verification-IHLHUN` pass disconnected history, restart and offline
retained start without node contact/replay. Real CPU fixture `real-model-gMurOM`
passes the explicit command, one-attempt history, model removal, lifecycle and
on-demand regression using unchanged cached weights and evaluated hashes; no
matching fixture processes remain observed. The read-only CPU record is
`.validation/model-verification-real-cpu-acceptance.json`. The corrected full
headless mode passes 1,099 tests plus one existing ignored profiler across all
fourteen groups, with all 302 evaluated source/resource/workflow hashes unchanged.
The default-feature mode also passes 1,099 tests plus one ignored across fourteen
groups, with the same 302 evaluated hashes unchanged. Fresh headless apps/helpers
build successfully; all thirty native suites pass in one sequential run. The
read-only audit `.validation/model-verification-acceptance.json` confirms all
302 source/resource/workflow and nine native artifact hashes; no matching
fixture processes remain observed. Rebuilt apps and the CPU runtime still match
the separate accepted CPU check's hashes. Hosted acceptance of this exact
published checkpoint is recorded below; subsequent edits remain separate. The partial run
and initial inventory assertion failure are retained, not accepted for the
corrected source. No model quality/default, automatic onboarding, physical or
stable-release claim is made.
See [scope and remaining work](MODEL-VERIFICATION.md).
This is development-checkpoint acceptance, not stable v0.4.0 release acceptance.

## Verification: published explicit model-check checkpoint

Source `a6752ad9648ea6412c0daf6e57fa28cfbe970f42` passes all four matrix jobs in
[hosted run 40124073155](https://github.com/eepyfishy/eef/actions/runs/40124073155).
Its completed Windows headless log confirms all twenty-eight selected native
suites in exact configured order. The read-only record is
`.validation/a6752ad-ci-acceptance.json`. This is hosted acceptance of that source,
not the later backend-selected/readiness follow-up or stable v0.4.0 acceptance.

## Verification: published maintenance/retirement checkpoint

Source `fd21f14721c11f62a730b8f5a06335b026a5ca3c` is published to the project
repository. [Hosted run 40076717528](https://github.com/eepyfishy/eef/actions/runs/40076717528)
passes all four Windows/Linux feature-matrix jobs; its completed Windows headless
log confirms all twenty-seven configured native suites in order. The read-only
record is `.validation/fd21f14-ci-acceptance.json`. This closes the hosted pending
status of that source, not a release gate for subsequent edits.

The isolated `real-model-lfUyXv` CPU regression also passes at that source,
reusing the catalog-verified Qwen3.5-2B cache without downloads or copies.
Reviewed pinned-TLS inference, unload/reload, restart/stable identity, retained
results/no replay, owner idle policy and on-demand load/cleanup pass. The cached
artifact remains unchanged, source/native hashes still match, and no matching
app/model fixture processes remain observed. Evidence is
`.validation/fd21f14-real-cpu-acceptance.json`. This does not approve interpreter
quality/defaults, automatic setup-to-inference health, physical two-PC,
MSI/signing/Defender or stable v0.4.0. No installed node, model/default, version,
release asset, feed or OS trust setting changed.

## Unreleased: remote maintenance policy and coordinator retirement

The command/backend increment adds eef inspection/configuration of a node's
shared installation maintenance policy, behind separate default-off local
consent. Saves pin runtime, revision and digest; remote self-grants and remote
repair run/approval are excluded. Prerelease automation remains blocked.
Both locked/offline workspace/all-target feature modes pass 1,089 tests plus
one existing ignored profiler each. Fresh headless apps/helpers build, and all
twenty-nine native suites pass in one sequential run. All 299 evaluated source/
resource/workflow and nine native artifact hashes match; no matching fixture
processes remain observed. The read-only audit is
`.validation/package-policy-acceptance.json`. See [the contract](PACKAGE-POLICY-CONTROL.md).

The intermediate 1,086-test-per-mode source passed nineteen native suites before
model-bootstrap restart failed on a still-owned job database. That failed run is
retained, not accepted. The [retirement boundary](COORDINATOR-RETIREMENT.md) now
waits for the exact old journal's connection/lock before replacement. The final
native bootstrap fixture verifies ten distinct runtimes and competitor refusal;
no lock bypass, failure replay or restart-observation deadline increase is used.
Hosted verification of this checkpoint is pending. Model/default quality,
automatic setup-to-inference health, physical two-PC, MSI/signing/Defender and
stable-release gates remain open. No installed node, model/default, version,
release asset, update feed or OS trust setting changed.

## Verification: published reply-ownership checkpoint, real CPU follow-up

Source `730ad26` is published to the project repository. Its isolated CPU
regression (`real-model-5VkwJE`) passes inference, targeted unload/reload,
restart/stable identity, retained results/no replay and on-demand idle cleanup,
reusing the verified cached artifact without downloads/copies. Its digest remains
unchanged and no matching fixture processes remain observed. This is not an
approved default, interpretation quality, automatic onboarding, physical two-PC
or stable-release claim. See [model lifecycle](MODEL-LIFECYCLE.md).
[Hosted run 40069111052](https://github.com/eepyfishy/eef/actions/runs/40069111052)
passes all four Windows/Linux feature-matrix jobs and twenty-six Windows native
suites at that exact source SHA. Dispatch order is verified against the workflow
in `.validation/730ad26-ci-acceptance.json`. The two local-only stock-runtime
suites remain part of the separate twenty-eight-suite local acceptance, not a
hosted claim. No installed node, version, installer or feed changed.

## Unreleased: execution/reply ownership and setup stop

A deterministic encrypted-frame/flush-gate test reproduces a completed reply
retaining execution capacity after the peer reads it. Admission now reserves
separate bounded reply ownership, releases execution only at terminal completion,
and keeps reserved control output independent. Saved execution limits, framing,
write deadlines and no-replay remain; blocking callbacks retain execution after
waiter cancellation. Both final workspace/all-target feature modes pass 1,073
tests plus one existing ignored profiler each; fresh headless apps/helpers build.
All twenty-eight native suites pass in one sequential run, including strict
one-slot model controls, stop/unknown evidence, blocked-output/reconnect, reviewed
requests, input workflows and local/remote setup stop. All 295 source/resource/
workflow and nine native artifact hashes match, and no matching fixture processes
remain observed. Earlier capacity refusals and the outdated stop expectation's
timeout remain retained, not retroactively accepted. Scope, ownership bounds and
evidence are in [the contract](REPLY-OWNERSHIP.md). This is local checkpoint
acceptance, not approved model quality/default, physical two-PC, MSI/signing/
Defender or stable-release acceptance. Hosted CI remains a separate check; no
installed/remote node, release, version or feed changed.

## Interim: setup stop before combined reply-ownership correction

Shared node/eef commands can stop one current setup before configuration commit,
without disabling saved automation. The durable stop precedes exact-transfer
cancellation; admission/selection recheck it, and late work cannot overwrite it.
Remote consent, exact runtime/policy/attempt scope and no-replay remain required.
Physical provider shutdown/rollback are not claimed. Both full Rust feature modes
pass 1,067 tests plus one ignored each; the changed local/remote setup fixture
passes. Combined native validation stops after fifteen passes in model metadata;
a fresh diagnostic observes a not-started capacity refusal on a sequential model
mutation. No cause/fix or complete native acceptance is claimed. The remaining
nine suites pass separately, yielding twenty-four passing suite results without
erasing the failure. All 294 source/resource and nine native hashes match, and no
matching fixture processes remain observed;
see [scope and acceptance](MODEL-SETUP-STOP.md). MSI tooling remains pending the
owner's decision; unrelated backend development continues. This stop checkpoint
is not published; `f4e4c66` remains the published source baseline.

## Verification: fresh real CPU workload at the setup-guidance checkpoint

Published source `f4e4c66` passes the existing real-model regression in isolated
one-PC processes (`real-model-ylrIWh`). It reuses the verified 1,280,835,840-byte
Qwen3.5-2B artifact without a download/copy, uses CPU-only two-thread llama.cpp
with thinking disabled, and performs actual generation through reviewed grants
and pinned TLS. Targeted unload/reload, restart with stable node identity,
retained results/no replay, owner-applied idle unloading and on-demand startup
pass. The artifact's SHA-256 is unchanged and no matching test processes remain
observed. Installed nodes, shared-provider model choices and update feeds are
not changed. This is operational regression evidence, not interpreter quality,
an approved default, automatic setup-to-inference verification or physical
two-PC acceptance. See [model lifecycle](MODEL-LIFECYCLE.md).

## Unreleased: shared setup/model guidance and eef inspection

The prior binary reproduces misleading interpreter-choice guidance while its
approved model setup is already downloading. The node's existing setup check now
reuses validated setup status to explain approval, retained progress, application
and failed/unknown evidence without changing settings or running work. eef adds
`node setup --node NODE_ID` over the same authenticated backend. A single owned
read slot keeps journal I/O off async controls and survives caller cancellation.
The existing consent, runtime, bounded-capacity and no-replay boundaries remain.
Both final workspace/all-target feature modes pass 1,058 tests plus one ignored
each; fresh headless apps/helpers build. All twenty-five native suites complete
sequentially, and every public result reports passed. All 294 source/resource
and nine native artifact hashes remain unchanged; no matching fixture processes
remain observed. This is local checkpoint acceptance, not a default-model,
physical two-PC, MSI/signing/Defender or stable-release claim.
See [scope and evidence](SETUP-MODEL-GUIDANCE.md).

An earlier run stopped in package doctor: its one-second probe correctly
reported `probe_deadline`, but the whole command exceeded the unchanged
eight-second observation bound. The failed attempt is retained, not acceptance.
An isolated timing/hash diagnostic identifies expensive debug SHA-256 processing;
doctor now uses the existing native SHA-256 dependency, preserving full-content
identity observations and all bounds. The accepted follow-up above is separate
evidence; an earlier default-feature attempt that lost its process handle is not
counted as passed. Neither the failed native run nor that interruption is erased.
The owner-authorized [GitHub workflow](CI.md) is published independently through
`c00e3d4`, excluding the backend checkpoint described above. All four matrix jobs and
the twenty-three Windows native suites pass in
[run 39958661651](https://github.com/eepyfishy/eef/actions/runs/39958661651).
The subsequent backend revision `f4e4c66` also passes all four matrix jobs and
twenty-three Windows native suites in
[run 39961728033](https://github.com/eepyfishy/eef/actions/runs/39961728033),
separately from its twenty-five-suite local acceptance and real CPU regression.
No installed/remote node, model/default, version, release or update feed changed.

## Unreleased: single-view timer observation

Periodic scheduling now observes schedule/job state in one freshly validated
journal read, avoiding a duplicate outer history read and a separate lock.
Launch/stopped-job boundaries and later write-time authority checks remain intact;
slow snapshot warnings separate lock wait from validation without logging bodies.
Read-only profiling of the failed fixture does not establish the cause of its
intermittent multi-second stalls. The corrected focused regression/profile and
both full Rust feature modes pass (1,045 tests plus one ignored each); headless
apps/examples build. All twenty-four fresh native suites pass sequentially,
including scheduler and local-pipeline recurrence. Thirty-six source/helper and
nine rebuilt native hashes remain unchanged; every public result reports passed,
and no matching fixture processes remain observed. Slow scheduler checkpoints
still occur (maximum 874 ms in this sample); no root-cause fix or loaded/physical
timing guarantee is claimed. No limits, timing windows, permissions or release
policy were widened. CI stays local; no installed/remote node or release changed.
See [scope and retained failures](AUTOMATION-SCHEDULES.md#single-view-timer-observation-2026-10-23).

## Unreleased: selected-package runtime doctor

Local eef/eefn `doctor` commands now share backend-owned package inspection and
explicit bounded runtime probes, independent of saved config or a dashboard.
The library resolves valid selected generations directly, without launching the
selected app; broken selection permits invoked metadata only and blocks runtime
fallback. Python imports/llama.cpp version and optional node media imports remain
distinct from live service, model inference, permissions or system readiness.
Owned jobs, deadlines/output/commit limits, strict replies and identity/selection
fences preserve failures without retry or private-output exposure.
The final checkpoint above includes this doctor: both full feature modes pass
1,045 tests plus one ignored each, and all twenty-four native suites pass in a
single run, including stock runtime and bounded synthetic fault observations.
This is not live-service/model-inference or stable-release acceptance.
The following draft-validation history predates that final checkpoint:
Initial checking passed for an earlier draft; an interrupted expanded check has
no terminal acceptance evidence. A preliminary Windows path assertion failed and
was corrected without relaxing target selection. The final headless all-target
log completes with 1,043 passed plus one ignored across fourteen target groups;
all thirty-two source/helper hashes match. Both pre-isolation feature modes then
passed those totals and built, but native validation exposed host PATH supplying
a missing Python DLL. Product probe CWD/PATH/environment is now isolated and
credentials/overrides are not inherited. Both corrected locked/offline full
feature modes pass 1,044 tests plus one ignored each. The rebuilt native run
passes the doctor and fifteen following suites, then stops in the existing
local-pipeline recurrence check: its first job completed, but the second remained
accepted/running at the harness's 45-second observation deadline. Slow journal
checkpoints also occur in earlier passing runs; their cause is not established.
The failed attempt is retained, not replayed or counted as acceptance. Broader
native acceptance remains open; no execution limit or success condition changed.
The remaining six suites and a separate fresh pipeline fixture then pass against
the same binaries, with the original deadline and limits. All twenty-three
suites have individual passing results, but the sequential failure and unknown
second occurrence remain retained; intermittent scheduler latency is still open.
See [scope, commands and verification boundary](PACKAGE-DOCTOR.md).
No installed/remote node, model/default, UI, version, release, Defender setting
or automatic-update feed changed. CI stays local; full release gates remain open.

## Quality evidence: decision-first screen rejected

An opt-in, direct-backend CPU screen tested reducing interpretation to semantic
decisions before prose generation. The corrected forty-case run accepts all
decisions structurally but matches 12/20 and 11/20 and misses eleven required
clarifications. It fails the predeclared bar; no production method, prompt/schema,
validator, budget, model/default or bootstrap change is integrated. An initial
request-control mismatch and false completion after deliberate runtime retirement
are preserved separately, not promoted to acceptance. The evaluator adds strict
metadata/lifetime/no-replay checks and read-only retained-evidence regrading.
See [exact scope, defects and evidence](experiments/interpreter-decision-first.md).
This is evidence against a candidate, not improved deployability or full model
quality. The prior full Rust/native checkpoint below remains the product baseline.
CI stays local; no installed node, release, UI, trust/Defender or feed changed.

## Unreleased: opt-in missing-package-file maintenance

Local eef/eefn `repair-setup` commands and service supervisors now consume a
separate default-off, exact-build public-source policy. Prompt retains a proposal
for owner approval; auto requires distinct consent and allows one attempt per
explicit policy identity. All prerelease automation is blocked. Durable attempt
intent includes the original policy snapshot; per-attempt OS leases, bounded
history, no-replay and revocation/publication guards preserve uncertainty.
This detects missing stock files, not present-but-corrupt dependencies or runtime
health, and grants no restart, model, version-upgrade or remote-policy authority.
Both final locked/offline workspace/all-target feature modes pass 1,029 tests
plus one ignored each, including twenty-one new regressions. Headless apps/examples
build and all twenty-two native suites pass; twenty-four source/helper and eight
app/helper hashes remain unchanged, all public results report passed, and observed
app/helper fixture processes are terminal. Format, script syntax, backend/browser
source boundary and diff checks pass. Native stable-context tests use a non-shipped
adapter and non-handshaking HTTPS gates, not real stable publisher/package repair
or physical acceptance. See [scope, commands and evidence](PACKAGE-SETUP.md).
General progress/cancel/retention, post-restart dependency health, remote policy
management, approved model/default and physical/installer/signing/Defender/stable
gates remain open.
No installed/remote node, UI, model, version, release, Defender setting or update
feed changed. CI remains local and unpublished; no GitHub scope was expanded.

## Unreleased: packaged public repair sources

Optional role/version-specific public hints now resolve from the invoked managed
bundle for URL-free `repair --check` / `repair --approve UUID`. The owner sees the
public publisher URL; private explicit overrides stay hidden. Hint validation is
bounded/strict and independent of offline package status; old-root/pending hints
are never borrowed. Hint changes across asynchronous work/final authorization
block publication without new automatic authority, retries or restart. Paired
publisher templates wire hints before inventory and exact descriptor sidecars
after signing/scanning; helpers refuse overwriting existing metadata and invalid
builder input fails before downloads/builds. See [contract and verification scope](PACKAGED-REPAIR-SOURCES.md).
The all-target check and both final locked/offline workspace/all-target modes
pass: 1,008 tests plus one ignored each, including six new cases. Headless
apps/examples build and all twenty-one native suites pass. Twenty frozen source/
helper and seven native artifact hashes match; all public results report passed
and owned app/helper processes are terminal. Format, script syntax, backend/
browser boundary and diff checks pass. Packaged readmes now describe URL-free
repair, separate approval/restart and one-shot prerelease consent. Native helper
round-trips and negative builder preflight pass; full-builder ordering is checked
statically, not a successful fresh signed packaging/HTTPS/physical test. Automatic
repair policy/controller, progress/cancellation/retention, post-restart health,
approved model/default quality and physical/installer/signing/Defender/stable gates
remain open.
No installed/remote node, UI, model/default, version, release asset, TLS trust,
Defender setting or auto-update policy changed. CI remains local and unpublished.

## Unreleased: exact-build repair source proposals

Shared local eef/eefn source commands check an owner-selected HTTPS descriptor
and retain a bounded digest-only proposal before separate exact approval. The
proposal binds source URL/bytes, current executable/version/slot and one future
repair ID; source changes, expiry, changed build/consent, damaged evidence and
admitted IDs refuse approval. Existing verified repair/admission remains the
artifact boundary. Offline status exposes proposals independently of receipts
and package selection; no raw source URL/token is retained or returned.
The publisher metadata helper hashes supplied post-packaging inputs without
upload, overwrite, executable launch, signing or feed changes. No hardcoded
publisher/default, automatic repair controller, remote source-planning API or
runtime-health claim is added. See [contract and verification boundary](REPAIR-SOURCES.md).

Both final locked/offline workspace/all-target feature modes pass 1,002 tests
plus one ignored each, including twelve new regressions. Headless apps/examples
build and all twenty native suites pass; sixteen source/helper and seven native
artifact hashes remain unchanged, all public results report passed, and owned
app/helper processes are terminal. Format, script syntax, backend/browser source
boundary and diff checks pass. An earlier Python fixture failure hid its original
cause; retained diagnostics then exposed an invalid startup-marker assumption.
The fixture now records private probes, separates startup-inclusive short
deadlines from observed parent/child deadline retirement, and permits ordinary
fixture startup without changing application defaults. Earlier failed/prefinal
runs are not acceptance; see the source contract for scope and exact evidence.
Automatic source discovery/repair, progress/cancellation/retention, runtime health,
approved model/default quality and physical/installer/signing/Defender/stable
gates remain open. Installed/remote nodes, UI, model/default, version, release
assets and automatic-update policy are unchanged. CI stays local at the owner's
request and is excluded from publication.

## Unreleased: durable repair receipts and truthful offline status

Repair admission now precedes artifact I/O and persists bounded operation IDs,
phase/outcome evidence and per-operation OS leases. Interrupted attempts are
observed without rewriting or resuming them; admitted IDs cannot be replayed.
Changed/damaged/future/oversized or ambiguously missing journals block admission
without reset. Offline package status schema 2 explicitly describes the invoked
executable, not a live service's restart/health state. Receipt inspection remains
available independently of damaged package selection, including remote status.
See [contract, evidence and remaining acceptance](REPAIR-RECEIPTS.md).

Both locked/offline workspace/all-target feature modes pass 990 tests plus one
ignored each, including nine new regressions. Workspace/all-target type-checking,
final headless apps/examples build, and nineteen native suites pass. The native
tests exercise real-process interruption/read-only inspection/no-replay for both
roles and approved remote repair failure/receipt inspection. Thirteen frozen
product/harness source files and seven app/helper hashes remain unchanged; all
nineteen public result files report passed and owned fixtures are terminal.
Format, affected JavaScript syntax, backend/browser source boundary and diff
checks pass. The CI workflow stays local at the owner's request, excluded from
backend publication; no OAuth permission was expanded and no CI run is claimed.
No installed/remote node, visual UI, model default, version, release package,
Defender setting or automatic-update feed/policy changed. Automatic repair,
runtime dependency health, model quality/defaults, physical two-PC, packaged
HTTPS repair and installer/signing/Defender/stable-release gates remain open.

## Unreleased: explicit same-build package repair

eef/eefn now expose backend-owned Windows repair, offline selection status and
rollback commands, plus a distinct approved remote node repair action. Exact
size/SHA-256, product/version, running executable hash and a complete bounded file
inventory precede immutable generation selection; loaded files, owner settings
and model storage are not overwritten. Atomic slot-aware handoff handles
same-version restarts/rollback without looping. Ordinary updates cannot supersede
a pending repair; scoped model activation still skips application handoff.
The original native fixture reproduces the old ignored same-version selection.
Ten added regressions pass in both locked/offline workspace/all-target modes:
981 tests plus one ignored each. Final headless apps/examples build; eighteen
native suites pass, including real-process handoff/rollback for both roles and
remote consent/exact-reply/no-replay cases. All ten frozen product/harness source
and six native artifact hashes match; owned processes are terminal. See
[contract, fixture corrections and evidence](PACKAGE-REPAIR.md).
Offline package status describes the invoked executable, not a live-service
health check. Automatic repair/receipts, approved defaults/model quality, physical
two-PC, packaged HTTPS repair and installer/signing/Defender/stable gates remain.
No installed/remote node, visual UI, model default, version, release package or
automatic-update feed/policy changed.

## Unreleased: selected-bundle component resolution

A versioned executable could inspect old installation-root plugins or choose the
old stock llama.cpp binary. A native before-fix fixture reproduces the plugin
mismatch. A shared layout resolver now uses the actual running bundle, preserves
explicit custom paths and config-relative Python, prevents implicit managed
Python/plugin fallback, and ignores pending application selections. Setup's
read-only renderer adds package/dependency repair guidance. Twelve focused cases
pass; both locked/offline workspace/all-target feature modes pass 971 tests plus
one ignored each. Final headless apps/examples build; bundled-components-OUkNoW
passes eight native scenarios and fifteen existing native suites also pass.
Frozen product source and all six evaluated app/helper hashes match; source
boundary/format/JS/diff checks pass; fixture processes are terminal. See
[contract, harness boundaries and evidence](BUNDLED-COMPONENTS.md).
No installed/remote node, visual UI, model default, version, release installer or
automatic-update policy changed. Automatic dependency repair, approved defaults,
model quality, physical two-PC and installer/signing/Defender/stable gates remain.

## Unreleased: atomic settings and backup publication

Six new pre-fix regressions expose fixed `.next` sibling clobbering and copy-over-
live-file fallback after native Windows rename denial in coordinator, first-run
node and normal node saves. A shared same-directory synchronized staging/persist
path replaces those writers and their backups. The installer secret-initialization
path reproduces the same unsafe-write condition and now shares the helper without
importing the node runtime. Existing valid installer secrets remain byte-identical.
All twenty added focused executions pass; both locked/offline workspace/all-target
feature modes pass 959 tests plus one ignored each. Final headless apps/examples
build; the native Windows settings-storage-uvPNhG API fault cases and fourteen
existing native suites pass. Frozen source and all five evaluated app/helper hashes
match; boundary/format/JS/diff/ignore checks pass; fixture processes are terminal.
See [contract and verification boundaries](ATOMIC-SETTINGS.md). This is not
power-loss, real disk-exhaustion, physical two-PC or new packaged-installer
acceptance. No installed/remote node, default model, visual UI, version, release
installer package or automatic-update policy changed; stable-release gates remain.

## Unreleased: one-attempt prompt approval

An explicit model-bootstrap-policy approve operation records one durable consent
for the current prompt policy/runtime/model scope without changing configuration
or switching to auto mode. Backend inspection/installation consumes it once;
scope drift/revocation stops queued consent, and old-runtime recovery cannot
replay it. Local and approved remote adapters share the node-owned command.
Consumption and the final synchronous scope check share the configuration lock,
so a revocation that wins the lock prevents provider inspection. Eleven added
Rust regressions pass; both locked/offline workspace/all-target feature modes
pass 939 tests plus one ignored each. Final headless apps/examples build;
fourteen native suites pass, including expanded prompt download/receipt/remote
consent and scoped restart cases. Frozen source and all four evaluated native
hashes match; source boundary, formatting, JS syntax and diff checks pass;
fixture apps/helpers are terminal. See [contract and evidence](PROMPT-MODEL-APPROVAL.md).
These are synthetic one-PC cases, not model quality or physical two-PC acceptance.
No installed/remote node, visual UI, default model, version, installer or update
policy changed. Stable-release gates remain open.

## Unreleased: opt-in scoped setup activation

Automatic runtime restart has a separate opt-in and one-shot private startup
snapshot, not a reread of all pending owner settings. Current policy/runtime/
model/catalog and applied-baseline checks precede admission; later edits remain
saved/pending and are never overwritten. Ordinary restart retains its full apply
and version-handoff behavior. Runtime binding evidence is not model readiness.
Cancellation clears queued/active tokens even when saved JSON or optional setup
evidence is damaged, without repairing either file. See [scope and verification](MODEL-ACTIVATION.md).
Both locked/offline workspace/all-target feature modes pass 928 tests plus one
ignored each, including eleven added regressions. Final headless apps/examples
build; model-activation-OUXuMs and thirteen existing native suites pass against
that build. All four evaluated native hashes match; source boundary, formatting,
JS syntax and diff checks pass; fixture apps/helpers are terminal. These are
synthetic one-PC tests, not real-model or fresh physical two-PC acceptance.
Approved defaults, first-run dependencies, model quality, physical testing and
installer/signing/Defender/stable-release gates remain open. No installed/remote
node, visual UI, model default, version, installer or automatic-update policy changed.

## Unreleased: opt-in backend model setup

The runtime-owned setup runner now has explicit automation consent, one bounded
durable latest-attempt lifecycle, exact async/admission/selection fences, existing
Ollama reuse, one identified installer request and verified CPU cache selection.
Generic settings cannot activate/retarget auto or restore a stale enabled policy.
Old preferences, existing selections and workload permissions are preserved.
Configured is not applied/ready: there is no automatic restart or inference.
See [contract and verification boundaries](MODEL-SETUP-RUNNER.md).

Thirteen added Rust regressions pass. Both final locked/offline workspace/all-target
feature modes pass 917 tests plus one ignored profiler each, including 597 node
tests. Final headless apps/examples build. Public model-setup-nCcErg validates
local/pinned remote controls, consent, progress/revocation, abrupt fixture-node
exit/unknown/no replay, existing Ollama reuse, verified synthetic CPU cache,
applied command-line choices, no automatic restart and reviewed core work.
Twelve existing native suites also pass against that build; full logs, result
identities and scope are linked in the contract above. No real-model quality or
physical two-PC acceptance is implied. All four evaluated native hashes match;
source boundary, format, JS syntax and diff checks pass; fixture apps/helpers
are terminal. Approved
defaults, automatic application, first-run dependencies, fresh physical two-PC
and stable-release gates remain open. No installed/remote node, visual UI,
version, installer or update policy changed.

## Unreleased: core owner controls survive unavailable model artifacts

Unchanged saved GGUF/projector references no longer require available files on
every configuration write. Permission revocation and unrelated owner settings
remain usable without deleting or repairing a selected model first. New/rebound
references still require regular files; generic relative paths now use startup's
configuration directory. Local and approved remote saves share the checks,
without weakening local management consent or altering model references.

Three focused regressions and twelve isolated native suites pass, including
unavailable-model-PdWpTG with applied eager startup, pinned-TLS reconnection,
reviewed system-information work, remote proposals/consent, explicit restart,
model removal and stale-reference refusal. See [scope and evidence](UNAVAILABLE-MODEL-CONTROLS.md).
Both locked/offline workspace/all-target feature modes pass 904 tests plus one
ignored profiler each: eef 268, owner CLI 21, installer 6, eefn 584 and node CLI
25. Final logs are retained under .validation/model-reference-workspace-default-final.log
and .validation/model-reference-workspace-headless-final.log; final headless
apps/examples build. A final package-only run passes all three named regressions,
including structural grant validation. All four evaluated native binary hashes
match; source boundary, formatting, JS syntax and diff checks pass. Evaluated
application/helpers and llama-server are terminal.
Model readiness, automatic setup, physical two-PC and stable
release acceptance remain open. No installed/remote node, model default,
visual UI, version, installer or update policy changed.

## Unreleased: bootstrap preferences and exact owner catalog bindings

Node and eef model-bootstrap-policy commands share the node-owned service.
Runtime and versioned-policy fences protect atomic preference saves; central
configuration writes own monotonic revisions, preserve omitted opt-outs and
refuse counter reset/ABA. Owner-selected text-GGUF catalog bindings retain exact
definition/artifact/declared-license identity without reporting source URLs.
Changed catalog data is visible, never silently rebound. Remote writes recheck
current local management consent. Unsupported/corrupt existing optional policy
remains opaque during unrelated owner writes, so it does not disable core
permission controls or acquire an incidental repair/reset.

This is **not the bootstrap runner or an approved default manifest**. Auto/prompt
are saved future preferences only; project-default selection does not choose the
first catalog entry. Automatic setup, approval, download/selection/inference,
execution, restart and retry claims remain false. Existing model setup and
installer defaults are unchanged. See [contract and remaining automation](MODEL-BOOTSTRAP-POLICY.md).

Fifteen new regressions pass. Public model-bootstrap-uwjwWa verifies local and
pinned-TLS eef commands, consent/revocation, immutable catalog binding, strict
runtime/CAS/body/origin checks, no-op bytes, catalog drift/re-pinning, lost or
altered save replies without replay/private echo, unsupported endpoints before
mutation, restart persistence without installation, offline refusal without
runtime startup and live permission control with opaque future policy metadata.
It uses synthetic catalog metadata and isolated logical nodes, not physical
two-PC, model downloads or real-model quality acceptance.

Existing process-lifetime-8W31Pd, local-pipelines-neMSj0,
python-policy-r20X6c, python-bridge-7qg8Dt,
permission-commands-tfoUon, node-commands-wc6YHi,
node-credentials-qvYLuV and model-downloads-IbRhZ2 also pass. Both locked/offline
workspace/all-target modes pass **901 tests plus one ignored each**: eef 268 plus
one ignored profiler, owner CLI 21, installer 6, eefn 581 and node CLI 25. Logs
are retained under .validation/bootstrap-policy-workspace-default.log and
.validation/bootstrap-policy-workspace-headless.log. Final headless apps/examples
build; all four evaluated native hashes match. Source boundary, format, JS
syntax and diff checks pass; fixture apps/helpers are terminal. No installed or
remote node, visual UI, model selection/default, version, installer or update
policy changed. Automatic setup, stronger runtime/resource guarantees, physical
and stable v0.4.0 release gates remain open.

## Interpreter experiment: description-only prompt rejected

Fresh CPU original-v1 runs interpreter-quality-KmZw8R and the restored
interpreter-quality-P3W8pL both accept 20/20 proposals but match only 14/20 labels,
reproducing the recorded baseline with the existing verified 2B artifact/runtime.
The description-only candidate removes filled answer illustrations without
changing the generation schema or frozen cases. Candidate qCAAG3 accepts 20/20
but matches only 4/20 and loses a required destructive-request clarification.
Fewer unnecessary questions (six to three) and literal instruction-goal copies
(twelve to zero) do not compensate. It is rejected at the predeclared CPU gate;
generalization/shared-Ollama candidate runs are not performed.

Production source is restored byte-for-byte with unchanged limits and model
policy. Original/restored prompt/messages/schema hashes and evaluation context
match. Rebuilt Windows executables receive fresh PE timestamps; old binary
hashes are not reused as proof of new artifacts. Reference-capture-wzl3Ow,
frozen rubric and request-preview-ZUvdrX tests pass; source boundary, format and
diff checks pass. No full workspace rerun is claimed for this documentation-only
checkpoint. Fixture nodes/model processes are terminal. No installed/physical
node, model default/selection, shared provider, UI, version, installer or update
policy changed. See [criteria, results and limitations](experiments/interpreter-description-only.md).
Reliable/default interpretation, automatic bootstrap and stable-release gates
remain open; structural acceptance alone is not model quality.

## Unreleased: read-only retained stop inspection

New origin-node and coordinator-owner requests stop-receipt commands inspect the
original executor's durable intent without another stop, execution, replay,
reconciliation or permission change. Executor-local grants stop-receipt reads an
existing journal offline without initialization/repair. Current pinned TLS must
authenticate the original issuer/node; the original historical session remains
in the evidence even after reconnect. A separate grant_stop_read advertisement
prevents unsupported-node fallback. Live notification history is not fabricated.
See [commands, evidence semantics and limits](STOP-INSPECTION.md).

Eleven focused inspection/CLI tests pass: six journal reader cases, three report
and offline-service cases, and two command parsers. They exercise unchanged
journal bytes and watcher state, missing/future/corrupt/oversized evidence, exact
scope/origin/runtime/correlation, reopen, explicit optional fields, refusal of
mutation flags and absence of file creation. The first focused build failed
inside rustc with an allocation failure; the subsequent one-job build and tests
passed. Two additional regressions cover bounded connection/retry future frames
and fixed-code peer-refusal diagnostics that never echo arbitrary payloads.

Native verification exposed a main-thread stack overflow (0xc00000fd) in finite
audio after adding the optional handler. Separating that boxed handler and
heap-owning endpoint sessions fixes the exercised path without enlarging OS
stacks, changing permissions/deadlines or relaxing assertions. Temporary raw
diagnostics were removed before final verification. Public local-pipelines-UTIKFN
then passes all prior synthetic pipeline/audio cases, including exact paired
stop. Public process-lifetime-TX7mne passes origin/owner/local stop inspection,
wrong-origin refusal, original-session evidence after reconnect, unchanged plan
and journal bytes, and offline inspection with the executor runtime absent,
alongside all nine existing lifetime cases. These are isolated logical nodes,
not physical two-PC or real microphone/camera/speaker acceptance.

Existing python-policy-zu5yVa, python-bridge-IJhd5z,
permission-commands-2DuR28, node-commands-fg458E,
node-credentials-Hbju03 and model-downloads-gUrt9d also pass. Both final
locked/offline workspace/all-target feature modes pass **886 tests plus one
ignored each**: eef 267 plus one ignored profiler, owner CLI 20, installer 6,
eefn 569 and node CLI 24. Logs are retained under
.validation/stop-inspection-workspace-default-final.log and
.validation/stop-inspection-workspace-headless-final.log. Final headless
apps/examples build and all four evaluated native binary hashes match. Source
boundary, format, JS syntax and diff checks pass; fixture apps/helpers are
terminal. No installed/remote node, UI source, model, version, installer or
update policy changed. Bootstrap, continuous work, stronger stop/resource and
physical/release acceptance remain open. Stable v0.4.0 remains incomplete.

## Unreleased: command-driven exact grant stop requests

Existing origin jobs stop and coordinator-owner control now save retained stop
intent, wake backend drivers without UI polling and checkpoint each exact send
before I/O. Peer targets are contacted concurrently. New nodes persist bounded
stop evidence beside existing consumption receipts, close the pre-admission race
by consuming stopped authority as metadata-only unknown, and signal accepted
grants through a scope-bound watcher. No replay, lease renewal, retargeting,
permission change, restart, new runner or model invocation follows. Optional
execution fields retain legacy serialized shapes when absent. Stop evidence is
immutable after checkpointing. See [semantics and limits](GRANT-STOP.md).

Final audit hardening additionally rejects unversioned/partial stop evidence
before root initialization writes. Control frames now use a bounded scope/digest
descriptor rather than resending full private grant payloads. Both follow-up
regressions pass, including byte preservation and omission of private content.

Stop replies prove durable intent only, never universal physical termination or
undo. Original pinned credential-TLS session/ownership checks still apply;
unsupported/lost/changed-session results remain unconfirmed with no fallback.
Public process-lifetime-RafxTM passes plain origin CLI and coordinator API stops
plus the seven existing scenarios. The two stop cases observe live creation-checked
parent/child handles exited at 143 and 102 ms, before their original ten-second grants;
outcomes remain unknown/interrupted with grant_stop_requested_effects_unknown.
Those local synthetic observations are not a physical-network latency guarantee.
Public local-pipelines-F3kBIn passes explicit paired audio stop with both durable
receipts, no playback, no replay and healthy fresh work, alongside prior cases.
No actual microphone, camera or speaker is used.

Existing python-policy-6FjATG, python-bridge-bt7cz5,
permission-commands-4tOc8Q, node-commands-sDOj9m, node-credentials-qvzQLO and
model-downloads-rObpVn also pass. These use isolated native apps/cached CPython
and synthetic providers/plugins, not installed or physical nodes. Thirty
focused stop-selected tests pass, including thirteen new cases (nine node stop,
two coordinator journal and two plain-output tests).

Both locked/offline workspace/all-target modes pass **873 tests plus one ignored
each**: eef 266 plus one ignored profiler, owner CLI 19, installer 6, eefn 559 and
node CLI 23. Logs are retained in .validation/grant-stop-workspace-default.log
and .validation/grant-stop-workspace-headless.log. Final headless apps/examples
build; eef, eefn and both native fixture helpers match evaluated binary hashes.
Source boundary, JS syntax and diff checks pass; fixture apps/helpers are
terminal. No installed/remote node, UI source, model, version, installer or update
policy changed. Strong stop proof, blocked-I/O/external effects, physical two-PC,
bootstrap, mesh/cluster and stable-release acceptance remain open.

## Unreleased: executor retirement before final grant checkpoints

The shared AcceptedGrant outcome loop now drops its executing future before
entering synchronous final journal I/O. Deadline, clock or policy failure cannot
retain that future's owned process tree, peer socket or adapter guard merely
because the subsequent outcome save is blocked. This requests each adapter's
existing cancellation cleanup; it does not prove external-service/device effects
stopped, undo effects or add a remotely acknowledged jobs-stop protocol.
Consumed grants, unknown outcomes, final-checkpoint failure and replay rules are
unchanged. The same path covers ordinary grants, finite pipelines and peer work.

Five focused grant-cleanup tests hold the actual journal mutex until after
observing executor retirement. Success/failure, deadline and policy cases retain
the original report semantics. A native Windows case holds live parent/child
process handles, revokes local permission and observes both exited while final
storage remains locked and the receipt is still accepted; only then is the
checkpoint released. Original-permission fresh engines verify consumption still
refuses replay. The native helper additions are cfg(test)-only, not shipping
commands or authority.

Against production baseline 25caca2, grant-cleanup-before.log records two passing
normal-outcome cases and three reproduced failures: deadline, policy and native
tree cleanup waited for the journal lock. With the fix, grant-cleanup-after.log
passes all five. Both logs are retained under .validation. Public
process-lifetime-HQSsBD, python-policy-eU4hKk, python-bridge-cipX6H,
local-pipelines-eDFM58, permission-commands-r4rCxN and node-commands-ScpQEY pass.
They exercise native process containment, explicit Python budgets, synthetic
finite audio/pipelines and existing command/permission/restart workflows, not
physical two-PC media or default-model acceptance.

Both locked/offline workspace/all-target modes pass **860 tests plus one ignored
each**: eef 264 plus one ignored profiler, owner CLI 19, installer 6, eefn 548 and
node CLI 23. Logs are retained in .validation/grant-cleanup-workspace-default.log
and .validation/grant-cleanup-workspace-headless.log. Final headless binaries/
examples build; eef, eefn and both native fixture helpers match the evaluated
binary hashes. Source-boundary and diff checks pass; fixture apps/helpers are
terminal. No installed/remote node, UI,
model, version, installer or update policy changed. Strong stop acknowledgement,
physical two-PC and the remaining roadmap/release acceptance stay open.

## Unreleased: command-first Python budgets and owned-job commit ceiling

Running nodes expose python show/configure through the node-owned service,
local-owner API and eef adapter. CLI changes merge only specified time/pipe/memory
fields against inspected saved settings. Exact runtime binding and normalized
saved-policy digest fence saves under the existing configuration lock; current
local management consent is rechecked for remote writes. No-op saves do not
rewrite settings, and unsupported/lost/altered replies cause no generic save,
retry, permission widening, process execution or restart. Saved and applied
budgets remain distinct. See [commands and limits](PYTHON-BRIDGE.md).

The optional max_job_memory_mib field reuses the existing native owned-job
commit ceiling before the Python host or availability-check process resumes.
Defaults omit it and retain the old wire shape. Explicit unsupported ceilings
never fall back to unlimited Python; deterministic Rust node controls remain
independent. Each invocation tree has its own ceiling, not a total-node quota,
resident RAM/VRAM measurement, device-buffer limit or security sandbox.

Eight focused policy tests pass. Public python-policy-vnmOvx and expanded
python-policy-iawAA9 pass local/eef commands, current owner approval/revocation,
saved/applied separation, explicit restart, no-op preservation, runtime/digest/
origin/body rejection and lost/corrupt/unsupported replies without retry or
fallback. The expanded fixture also refuses an older inspection endpoint before
any mutation. Synthetic plugin-import observations remain unchanged throughout
configuration commands; only the separate explicit restart imports it again.

Native python-bridge-TzEeVD and python-bridge-LxnpNO use the existing trusted
CPython with synthetic plugins, not hardware. The latter retains paired root
and descendant probes: each 201,326,592-byte allocation succeeds uncapped and
is refused under a 128-MiB owned-job commit ceiling. Existing timeout/output/
cancellation/descendant cleanup and fresh-follow-up cases still pass. These are
allocation/containment observations, not grant rollback or physical stop proof.
Permission-commands-q0ZzvZ, node-commands-GF6VG4 and local-pipelines-qg15KX pass
existing public regressions, including synthetic finite audio through real
reviewed/consumed grants. No real microphone, camera or speaker is opened.

Both locked/offline workspace/all-target modes pass **855 tests plus one ignored
each**: eef 264 plus one ignored profiler, owner CLI 19, installer 6, eefn 543 and
node CLI 23. Logs are retained in .validation/python-policy-workspace-default.log
and .validation/python-policy-workspace-headless.log. Final headless binaries/
examples build; eef/eefn hashes match the evaluated production binaries. Source
boundary, JS syntax and diff checks pass; fixture apps/helpers are terminal.

Earlier python-policy-VAgrN4 used an invalid fixture discovery-marker field and
python-policy-o5oyUC assumed exactly one setup-time plugin import. Neither failed
run is acceptance; the corrected fixture records the observed pre-command
baseline and retains strict no-import/no-restart assertions for commands.

No installed/remote node, UI, model, version, installer or update policy changed.
Full bootstrap, physical two-PC/stop/resource, continuous-media, mesh/cluster,
installer/signing/Defender and stable-release acceptance remain open.

## Unreleased: JSON-free finite audio request authoring

Running nodes now expose requests submit-audio through one shared typed backend:
source defaults to the authenticated origin; an exact destination node ID and
finite format are enough when each endpoint has unambiguous available resources.
Fresh pinned registrations are resolved only after directional disclosure checks.
No resource UUID, JSON file, port, model invocation, configuration mutation,
permission change, work approval or execution is required/performed by authoring.
The plain result reports actual endpoints/format, saved job/status and review
steps. See [authoring, receipt behavior and limits](AUDIO-REQUESTS.md).

The existing durable review stores immutable typed audio intent beside its exact
concrete pair. Stored opening comparisons and journal edits protect provenance,
resource choices and origin, including before approval. Default-source intent is
bound to the saved authenticated origin. Omitted optional audio provenance keeps
legacy serialized shapes/hashes unchanged. No second job store, runner, approval
authority or dashboard controller was added.

Retained compiled receipts are matched before live resource lookup: node-resource
changes, node/coordinator restart and revoked disclosure cannot retarget history.
Conflicting intent or stripped provenance is refused. New explicit operation IDs
may select newly configured resources, still requiring separate review, approval
and execution. Dropped, corrupted and unsupported replies do not retry, generate
replacement operations, accept altered proof or fall back to generic jobs/chat,
inference, permissions or execution.

Focused all-target audio tests pass. Fresh headless binaries/examples build.
Public real-command/TLS/journal fixtures local-pipelines-4183qC and expanded
local-pipelines-u4YeGS use real cached CPython and synthetic audio adapters:
no-JSON setup/authoring, no effects before approval/execution, scoped resolution,
single-send reply loss/corruption/unsupported cases, stable retained choices after
live microphone replacement and discovery revocation/coordinator restart, plus
healthy explicitly approved fresh work and existing pipeline/recurrence cases.
No real microphone, camera or speaker is opened. Existing
permission-commands-OAQvYf, node-commands-jx6Id2, model-downloads-MLnPdk,
node-credentials-sNNSIe, request-drafts-apiUfJ, browser copy/status smoke and
recursive backend/browser source guard pass. Public fixture apps/helpers are terminal.

Both locked/offline workspace/all-target modes pass **847 tests plus one ignored
each**, including no-dashboard: eef 263 plus one ignored profiler, owner CLI 18,
installer 6, eefn 538 and node CLI 22. Logs are retained in
`.validation/audio-authoring-workspace-default.log` and
`.validation/audio-authoring-workspace-headless.log`.
Final headless binaries/examples build and match the evaluated production
binary hashes; no workspace fixture app or cached Python helper remains running.
No installed/remote node, UI source, model, release version, installer or update
feed/policy changed. Complete non-coder first-run/model/dependency setup, physical
two-PC media/stop/resource acceptance, continuous media/virtual devices, presence,
mesh/ESP/Bluetooth, measured migration, coordinator clustering and signing/
Defender/stable-release acceptance remain unfinished.

## Unreleased: typed local and eef relay configuration

`eefn relay show/configure` and `eef node relay --node NODE_ID show/configure`
now use one node-owned setup service. They create missing transport/microphone/
speaker resource declarations, reuse unambiguous existing bindings and preserve
credentials, identity, permissions, models and future settings. Qualified IDs
from `relay show` can be copied into selectors; foreign, ambiguous, disabled or
incompatible resources are not silently substituted. Binding changes are saved
with exact runtime/configuration checks; private adapter parameters are omitted
from reports. The existing feature command adds the separate `peer-transfers`
switch while retaining byte/rate/session limits. See [commands and limits](RELAY-SETUP.md).

Receiving can select this node's authenticated pinned-control local interface
and an OS candidate port by temporarily binding without listening/connecting.
The candidate is not a reservation or peer connectivity proof; loopback-only
routes are reported explicitly, and an advanced local IP/port override remains
available. Source interface observations are cleared on connection retirement
and runtime replacement. Configuration never starts media, grants permissions,
changes pairing/discovery, restarts, approves work or introduces another runner.
Remote writes recheck current local management consent under the config lock.

Fresh headless binaries/examples build. Public `local-pipelines-IYFmFP` starts
with no relay resources and disabled peer/media switches, configures both
logical nodes through local/eef commands without JSON/resource UUIDs/port numbers,
checks preserved identity/preferences and stable repeated setup, then separately
consents/restarts and passes finite synthetic audio and existing pipeline cases.
No real microphone, speaker or camera is opened; physical two-PC acceptance is
not implied. `permission-commands-fdTaoc` additionally verifies dropped,
corrupted/prose and unsupported configuration replies: exactly one write attempt,
no permission widening, restart, resource reallocation, retry or generic fallback.
Existing `node-commands-1T98D6`, `model-downloads-1v0ayB`,
`node-credentials-K1sYfL`, `request-drafts-8vjLe5`, browser copy/status smoke and
the recursive backend/browser source guard pass. Fixture apps/helpers are terminal.

Both locked/offline workspace/all-target modes pass **839 tests plus one ignored
each**, including no-dashboard: eef 261 plus one ignored profiler, owner CLI 18,
installer 6, eefn 533 and node CLI 21. Final headless binaries/examples build and
match the evaluated production binary hashes; fixture apps/helpers are terminal.
No installed/remote node, UI source, model, published installer, version or update
policy changed. JSON-free audio-job authoring, complete first-run model/dependency
setup, physical two-PC media/termination/resource tests, continuous media/virtual
devices, mesh/ESP/Bluetooth, measured migration, coordinator cluster safety and
signing/Defender/stable-release acceptance remain unfinished.

## Unreleased: opt-in finite microphone-to-speaker peer execution

Native app startup can now opt into finite PCM16 capture/transfer/playback using
existing Python adapters, paired reviewed jobs, ordinary consumed grant journals
and native authenticated peer sockets. Defaults remain disabled. Advanced
resource/receiver configuration is still required; no installed node, release,
model, update policy or dashboard source changed. See
[content, authority, configuration and remaining scope](PEER-TRANSPORT.md#finite-capture-to-playback-unreleased-advanced-configuration).

Schema-version 2 separates a format-derived maximum from the actual captured
digest. Capture is canonicalized to strip WAV metadata; the receiver validates
the entire bounded WAV before playback and withholds final ACK until the sink
returns. Both endpoint reports must match content. Capture/playback do not occur
on review/save or approval alone, and reports retain no raw audio or physical
sound confirmation. Legacy static-buffer schema-version 1 serialization remains
compatible. Transport and nested media providers share existing bundle admission,
with one executor future per endpoint rather than double-counting each child.

The first public run exposed an omitted explicit-template allowance in durable
review. Retained review now admits this explicit template without adding it to
LM methods; capture and playback must also appear in reviewed capabilities.
Known media plugins cannot bypass disabled feature switches. Saved permissions,
resources and receive-route changes are rechecked under the existing consumed
parent watcher. Changed routes, malformed capture and uncertainty do not replay.

Fresh headless binaries/examples build. Public `local-pipelines-KEHnYZ` and the
stricter `local-pipelines-5Knn5J` pass actual command, pairing, approval, journal,
native TLS and real cached CPython paths with synthetic microphone/speaker
adapters only. They check matching reports, no effects on save/approval,
permission/route revocation, malformed capture, dependency accounting, replay
refusal and healthy fresh work after failure. No real device is opened.
Standalone `python-bridge-s8o1Ys` passes bounds, Unicode, deadlines, descendants
and cancellation; its cancellation fixture now waits for observed plugin/child
startup instead of a fixed delay that could expire before invocation.
`model-downloads-J5RlLs`, `node-credentials-0IYn5S`, `request-drafts-izS5iA`,
browser copy/status smoke and the recursive backend/browser source guard pass.

Both locked/offline workspace/all-target modes pass **831 tests plus one ignored
each**, including no-dashboard: eef 260 plus one ignored profiler, owner CLI 17,
installer 6, eefn 528 and node CLI 20. Final headless binaries/examples build;
fixture apps/helpers are terminal. Versioned releases and update feeds remain
unchanged.
Physical two-PC/current installer acceptance, stronger observed stop/resource
quotas, non-coder relay setup, default model quality/bootstrap, continuous media,
virtual call devices/mixing, presence, mesh/ESP/Bluetooth, measured migration,
coordinator clustering and signing/Defender release acceptance remain unfinished.

## Unreleased: bounded Python capture/extension boundary

The existing Python bridge now bounds request encoding, stdout and stderr,
drains both output pipes while writing input, and places the full exchange under
one original deadline. Parent grants and local pipeline stages intersect the
local response ceiling with their existing result/retained-data budget.
Metadata preflight is awaited under that deadline; compact UTF-8 exchange avoids
locale-dependent decoding and ASCII-escape expansion of non-English data.
Windows uses the existing owned job before the host resumes; root exit retires
descendants within the same deadline. Timeout/error/cancellation retains existing
uncertainty, never permits replay or proves physical device release.

Optional validated `python_bridge` settings use the shared configuration service
and existing remote approval, with saved/applied/enabled/restart status. Decoded
out-of-range bridge limits disable Python startup without disabling core transport.
Raw plugin output/error/trace is no longer forwarded in errors; static
`python_*` report causes preserve useful failure diagnostics without capture data.
See [limits, lifetime and remaining scope](PYTHON-BRIDGE.md).

Both final locked/offline all-target modes pass **823 tests plus one ignored
each**, including no-dashboard. Fresh headless binaries/examples build. Actual
cached CPython 3.14.5 passes standalone `python-bridge-nsRyTw` bounds, privacy,
Unicode, deadline/cancellation and descendant/inherited-pipe cases. Public
`local-pipelines-tq2Urg` additionally runs synthetic capture through real
reviewed/approved/consumed single grants and pipelines: static causes, unknown
outcomes, no replay and healthy fresh work after failure. It uses no real camera.

Final-binary `model-downloads-fCfgrN`, `node-credentials-sv2zpt` and
`request-drafts-a26Vua` pass existing public commands, history and restart/no-replay
regressions. Browser copy/status smoke and recursive backend/browser guard pass.
All matching fixture apps/helpers are terminal. No installed/remote node, model,
update policy, published installer or release changed.

This corrects a prerequisite in the actual capture path; it does not enable
installed-node peer media, provide continuous capture, impose Python heap/CPU
quotas, complete physical two-PC acceptance or close the stable-release gates.

## Unreleased: native finite peer delivery lifecycle, not installed-node media

Opt-in `NodeClient` delivery now consumes the existing grant, uses observed
control/node/coordinator identities, and owns one scoped TCP route under the
existing lease and permission watcher. Destination binds before readiness ACK;
bind failure is consumed uncertainty without releasing source dispatch. Ordinary
grant completion still requires its matching saved ACK.

Explicit embedding-owner sources share bounded immutable memory; receive
resources verify and discard. Neither payloads nor private keys enter status,
registration or execution receipts, and unbound resources remain unavailable.
Native app startup still supplies no producers or peer permission/admission:
installed-node/public peer commands and media remain unavailable. See
[contract and boundaries](PEER-TRANSPORT.md#native-finite-delivery-executor-unreleased-app-startup-remains-disabled).

Real native client regressions exercise coordinator paired dispatch, consumed
journals, loopback TCP/mutual TLS, exact joint outcomes, replay refusal, binding
failure, changed-source refusal and control-disconnect cleanup. The disconnect
case reads retained node state read-only without reopening/reconciling its
journal. This is one-PC synthetic finite transport, not physical two-PC, actual
capture/playback, strong remote stop or release acceptance.

Both final locked/offline all-target modes pass **815 tests plus one ignored
each**, including no-dashboard. Fresh headless binaries/examples build. Public
`local-pipelines-KQuE4y`, `model-downloads-KGVT1P` and
`node-credentials-rwuVyQ` and `request-drafts-Z8puop` pass existing command, history, restart/no-replay and
credential/pairing regressions. Browser initialization/copy/status smoke and
the recursive backend/browser guard pass. These public app regressions do not
activate native peer producers, which remain unavailable in app startup.

No installed/remote node, model, update policy or release changed. Producer/sink
integration, discovery/disclosure, aggregate bandwidth supervision, joint
recovery, strong stop and physical/release gates remain open.

## Unreleased: atomic paired coordinator issuance and joint outcomes

The explicit finite pair template retains origin review, fixed endpoint bindings
and owner approval in the existing journal. Both exact grants and sealed delivery
are checkpointed atomically before dispatch. A durably saved destination ACK
gates source dispatch; both scope-bound results are required for parent success.
Ordinary reviewed jobs remain serial. Failed writes cannot retain half a pair;
restart preserves issued authority as uncertain without replay. One-grant paired
recovery/abandonment and reusable paired automation authorization are refused.
See [contract and remaining boundaries](PEER-TRANSPORT.md#coordinator-paired-jobs-unreleased-native-delivery-still-unavailable).

Seven focused tests pass, including the real coordinator with authenticated
control sockets and emulated endpoint receipts. This is not native peer-data or
physical-node acceptance. Native startup still advertises no peer support and
implements no delivery/socket handler: no user-facing native peer session is
enabled. No installed/remote node, model, update policy or release changed.

Both final locked/offline all-target modes pass **808 tests plus one ignored
each**, including no-dashboard. Fresh headless binaries/examples build. Public
`local-pipelines-BVbdaV`, `model-downloads-OAapCW`, `node-credentials-KuhF7n`
and `request-drafts-zsRVWd` pass existing command, history and restart/no-replay
regressions; all fixture apps/helpers are terminal. Browser copying/status smoke
and the recursive backend/browser guard pass. These public regressions do not
exercise a native peer session, which remains unavailable.

## Unreleased: consumed finite peer admission, still no app peer sessions

The experimental library now binds each signed delivery to a full exact grant
digest and admits finite transport through existing `GrantLease`,
`AcceptedGrant` and `GrantLedger`, not a second authority or journal. It shares
the existing deadline/policy watcher, drop-to-unknown behavior and retained
reports. Local permission/resource/session-capacity and journal checks precede
admission; ordinary grant execution refuses the special delivery contract.
See [contract and limitations](PEER-TRANSPORT.md#consumed-finite-transport-admission-unreleased-follow-up).

Fresh native regressions exposed a real Windows parser stack overflow, not a
Defender removal. LLDB traced Clap command-tree construction inside Tokio entry;
argument parsing now precedes the async runtime while preserving version handoff
before parsing. The executable's 1-MiB stack reservation is unchanged; a 1-MiB
parser regression and bounded-future checks pass.

Both final locked/offline all-target modes pass **801 tests plus one ignored
each**, including no-dashboard, ten new peer-admission cases and two CLI gates.
Fresh headless binaries/examples build. Final-binary public
`local-pipelines-c8jcbY`, `model-downloads-1dj8ED` and `node-credentials-m62kSj`
pass existing command/restart/no-replay and private credential/pairing regressions.
They are terminal with no matching fixture processes. The browser harness now
waits for visible hash navigation before inspecting edited configuration; no
application UI changed or assertion was removed. Two browser runs and the
recursive backend/browser guard pass. Initial failures remain recorded, not
substituted for final-artifact verification.

App startup does not enable it and no capability/command/listener is exposed.
Static byte manifests and transport-only receipts are not camera/file/audio
production or sink delivery. Paired coordinator planning/atomic issuance,
discovery/disclosure, actual socket admission, supervision/strong stop,
aggregate quotas, producers/sinks and physical acceptance remain open. Existing
reviewed jobs remain serial. No installed/remote node, model or release changed.

## Unreleased: peer transport library foundation, not node session support

The experimental `eefn::peer` library prepares recipient-encrypted,
coordinator-signed bundles without exposing raw private material in inspectable
parameters. Scoped mutual TLS and existing encrypted newline framing enforce
exact peer/direction/sequence, bounded frames/windows/application bytes/rate and
original expiry. Protocol/time/IO failure and cancelled partial IO fence the
channel; acknowledgements must match an exact sent prefix. See
[contract, limits and outstanding integration](PEER-TRANSPORT.md).

Both final locked/offline all-target modes pass **789 tests plus one ignored
each**, including no-dashboard and 21 new peer tests. The backend/browser source
guard now includes nested runtime modules and passes. Local synthetic TLS/TCP
evidence is not public peer command, physical two-PC or media acceptance.
Fresh headless binaries/examples build; final-binary public
`local-pipelines-TX38Bw` and `model-downloads-MB5qua` pass existing command,
history, permission-loss and restart/no-replay regressions. Both fixtures are
terminal with no matching eef/eefn/native-helper processes. Browser smoke passes
initialization, copy stability and truthful installation status, without UI edits.

No app listener, command, permission, capability, grant operation or media path
enables this module. Existing approved jobs and consumed grants must remain
the authority. In particular, stateless bundle opening does not prevent session
replay across reconnect/restart. Durable paired admission, current permissions,
resources/disclosure, stop/revocation, aggregate quotas, public command integration
and physical two-PC/media acceptance remain open. No model, installed/remote
node, update policy or release changed.

## Unreleased: durable model-install admission and outcomes

The existing node installation service now commits bounded receipts before
transfer admission and before publishing terminal outcome. Full app replacement
preserves an unfinished admission as interrupted, with no restored percentage,
selection change or download replay. Earlier IDs remain inspectable and cannot
be readmitted; capacity refuses new work instead of evicting history. Ordinary
runtime restart still keeps the same live transfer. See
[storage, configuration, recovery and limits](MODEL-INSTALL-RECEIPTS.md).

Public headless `model-downloads-QpAF1W` passes full process/runtime replacement,
terminal history, exact cancellation, lost replies, non-replay and read-only
inspection. Receipt-policy failure leaves core controls usable; explicit
revalidation after correction still cannot replay an old ID. Browser regression
passes copy stability and truthful unknown/interrupted/progress rendering. This
is a minimal status fix, not resumed UI redesign. Fixtures use synthetic data and
mock provider streams, not real model downloads or physical two-PC acceptance.

Both final locked/offline all-target modes pass **768 tests plus one ignored
each**, including no-dashboard. Fresh headless binaries/examples build;
final-binary `model-downloads-AtDkU5` repeats the full public chain successfully.
The additional service fault case observes an intact verified cache/index with
failed final receipt persistence: live unknown, then interrupted on a new owner,
never inferred success or file deletion.
Final-binary `local-pipelines-LmJsgu` also passes finite/native/recurrence and
durable-progress/restart regressions; both fixture chains are terminal with no
matching fixture processes left.

Automatic bootstrap/default quality, partial-file reclamation/resume, physical
and full release gates remain open. No installed/remote node, model default,
release/feed or shared-service settings changed.

## Unreleased: claim-local scheduler validation and precise fence failures

Due claims reuse dependencies from their fully validated read phase, discard
that view before staging, and build a new complete view afterward. Final-fence
errors distinguish lateness, backward time, changed authority and insufficient
remaining execution time. The existing rollback/no-catch-up rules and every
authorization/window/quota remain unchanged. See
[contract and evidence](AUTOMATION-SCHEDULES.md#claim-local-validation-frames-2026-10-18).

Both final all-target modes pass **758 tests plus one ignored each**, including
no-dashboard; fresh headless binaries/examples build. Public scheduling
`mc895D` passes with eight committed claims (local median 116 ms, maximum 197 ms;
pre-change measured median 153 ms, maximum 244 ms). This is a single debug-build
comparison, not loaded/physical timing acceptance. Stale pipeline/status text
calling ordinary one-second acceptance failed has been corrected; earlier
successful one-second evidence already existed and old failures remain recorded.
Final-binary public `local-pipelines-6ldaE8` also passes finite/native/recurrence,
durable-progress and restart/no-replay regressions. Both harnesses are terminal
with no matching fixture processes left. No installed/remote node, model, UI or
release/feed changed.
Full bootstrap/model-quality/media/peer/physical/release acceptance remains open.

## Unreleased: durable finite-pipeline progress through existing receipts

The executor persists one bounded latest observation per finite pipeline grant.
Initial progress shares the consumption transaction; stage admission checkpoints
precede effects, and failed writes prevent the next stage. Existing local,
origin-node and coordinator receipt commands expose it without UI dependencies,
payload retention, reconciliation, replay or resume authority. Parent terminal
evidence remains separate; completed stages do not manufacture parent success
or proof of stopped effects. Legacy missing progress stays absent. See
[contract and verification](LOCAL-PIPELINES.md#latest-durable-finite-pipeline-observation-unreleased).

Both final locked/offline workspace/all-target suites pass **755 tests plus one
ignored each**, including no-dashboard. Fresh headless binaries/examples build.
Public `local-pipelines-dOSfu4` passes completed, failed and pending observations,
all three existing receipt routes, read-only inspection, scope denial, permission
loss and executor/coordinator restart without replay. This is two authenticated
logical nodes on one PC with a synthetic model, not physical two-PC acceptance.
Broader `request-drafts-3EKRho` also passes authenticated receipt inspection,
uncertain restart, tracking abandonment and no-replay regressions. Both harnesses
completed; no fixture eef/eefn/native-helper processes remain.

An intermediate suite caught a small-journal regression. Progress tables and
reservations are now pipeline-only and first creation shares the claim
transaction; the original 64-KiB ordinary-work test passes unchanged. Continuous
workloads, strong stop, physical resource limits, loaded/physical timer
reliability, default interpreter/bootstrap and physical/release gates remain open.
Ordinary one-second scheduling has separate passing public evidence; see
[the scheduler follow-up](AUTOMATION-SCHEDULES.md#request-local-history-readers-2026-10-13).
No installed/remote node, UI, release/feed or model changes.

## Unreleased: controlled restart waits for owned model cleanup

Node restart now requests shutdown and awaits the existing runtime instead of
dropping it. Cancelled cleanup retains original process/tree handles. One applied
termination budget covers admission, concurrent group observation and root
reaping; an old-server barrier prevents replacement initialization or version
handoff while cleanup remains uncertain. A later explicit owner restart inspects
that same barrier, with no inference/workload replay or automatic restart loop.
Read-only exit observation can release ordinary failed-load objects only after
the root and Windows job are confirmed exited; live retirees block new loads.
See [contract, limits and verification](MODEL-SHUTDOWN.md).

Both final all-target modes pass **745 tests plus one ignored each**. Public
startup `r7pv8V`, lifecycle `Jz7wAo`, policy `zONquI`, and cached real CPU model
`HV3XFX` pass. Native observers verify loading/ready restart descendant exits;
the real run covers controlled restart, unload/reload and idle/on-demand use.
No model download/copy or model-quality approval follows; final processes are
terminal after cleanup. An intermediate failed withdrawal fixture is retained
and documented, not recategorized as a pass.

This is not observed abrupt process death, physical RAM/VRAM release, shared
Ollama termination, continuous pipeline stop, default model/bootstrap or complete
physical/release acceptance. No installed-node/UI/release changes.

## Unreleased: observed targeted model termination

Explicit and idle owned-GGUF unload retain their generation/control fence while
`unloading`; they publish `unloaded` only after termination observation. Windows
observes the exact owned job empty and reaps its root under one existing deadline;
other platforms retain root-only guarantees. Error, timeout, cancellation, missing
ownership or a late ready result becomes `unload_unconfirmed`, not success. That
state blocks inference/load/startup in the same runtime and survives group cleanup.
Late results cannot overwrite a closed/replaced generation. Pending accounting is
unavailable, not fabricated zero usage; legacy registration remains busy/error
and unavailable. See [contract and verification](MODEL-LIFECYCLE.md#targeted-unload-observations-unreleased).

Both final locked/offline all-target suites pass **739 tests plus one ignored
each**, including no-dashboard; fresh binaries/examples build. Public lifecycle
`bMBUGH` independently observes nested owned-process exits and preserves the
sibling. Startup `L3izuZ`, lifecycle policy `9E2QBk`, and cached real CPU model
`zSuIyJ` pass, including explicit/idle/on-demand unload/reload without downloads
or model-quality approval. All validation processes are terminal after cleanup.

That targeted checkpoint did not observe ordinary group shutdown; the subsequent
controlled-restart increment above extends it. Neither proves physical RAM/VRAM
release, reversibility of external effects, shared Ollama termination, continuous
pipeline stop or complete bootstrap/physical/release acceptance. No force unload
or installed-node/UI change is added.

## Rejected balanced-illustration comparison (2026-10-18)

A replacement for the ambiguous-only prompt illustration was evaluated on both
frozen suites and both existing backends, without downloads or installed-node
changes. All eighty proposals were structurally accepted, but matches fell from
51/80 to 36/80 and eighteen required questions were lost. Removing all unnecessary
questions and literal sample-goal copies did not establish reliable grounding.
The candidate and its isolated unit test were removed; production source is
restored exactly to `c0151b3`. See [criteria, complete results and restoration
checks](INTERPRETER-QUALITY.md#rejected-balanced-illustrations-2026-10-18).
This is negative quality evidence, not a shipped prompt improvement or default
approval. Further method/model/grounding work, bootstrap and physical/release
acceptance remain required; prompt additions alone are not an acceptance strategy.

## Two-backend interpreter quality baseline (2026-10-18; not approved)

The production-preview evaluator now supports existing shared Ollama as well as
verified owned CPU GGUF. It separates provider reports from verified file/runtime
identity and owned CPU samples, explicitly prepares the selected shared model,
and stops further cases after uncertain outcomes or changed tag/residency/context.
Reference tools support both typed profiles and legacy CPU evidence without
confusing ownership or silently rewriting existing records.

Both frozen suites complete on both backends: all eighty proposals are accepted
structurally. CPU matches remain **14/20 and 12/20**, with all forty parsed
proposals identical to the prior baseline. Existing Gemma/Ollama matches
**13/20 and 12/20**; it asks unnecessary questions on all fifteen clear cases.
Neither model is default-approved. See [exact runs, identity scope and remaining
quality defects](INTERPRETER-QUALITY.md#two-backend-frozen-case-baseline-2026-10-18-no-default-approval).

Synthetic shared-protocol, bounded metadata, proxy/redirect, no-replay/abort,
argument, frozen scorer, reference and source-boundary checks pass. This is a
test-tool change: production Rust/prompt/schema/scorer stay unchanged from the
735-test checkpoint. No models downloaded/copied, installed/physical nodes,
UI, shared settings, release or stable feed changed. The next interpretation
increment must address unnecessary clarification without losing required
questions. Default bootstrap and physical/release gates remain unfinished.

## Unreleased: reasoning-aware completion failures (2026-10-18)

Incomplete interpreter responses keep the existing generic failure code and add
an optional static completion category. Reasoning-only output exhaustion,
ordinary output limits, tool calls, filtering, explicit unfinished generation and
unconfirmed finish metadata now have text-free explanations. The shared engine
and owner services never promote reasoning/partial output, call tools, retry,
increase caps, select a replacement model or grant authority. Completed output
keeps its old normalized shape; logic contains no model-name exceptions.

Both locked/offline workspace/all-target suites pass **735 tests plus one ignored
each**, including no-dashboard; fresh binaries/examples build. Public preview and
pinned-TLS input/answer regressions verify classifications, redaction, partial
history and no replay. The opt-in bounded test observer preserves bytes and keeps
raw responses private, with synthetic admission/privacy/bounds tests passing.
See [contract and measured scope](INTERPRETER-COMPLETION.md).

Captured Qwen evidence confirms `think:false` nevertheless yielded zero answer
bytes and reasoning-only `length` termination at 512 tokens. A separate existing
Gemma model completes the same bounded synthetic preview in **7,196 ms** after
explicit preparation, but asks an unnecessary format question. This proves one
completed structurally accepted response, not semantic/default model approval.
No downloads, installed/physical node, UI, service-setting, release or stable
update-feed changes. Quality comparison, bootstrap and release gates remain open.

## Unreleased: explicit owner inference wait (2026-10-17)

Seven model-backed request commands accept an explicit 1–120-second per-call
allowance. Default inference remains 20 seconds; legacy request shapes, backend
headroom, token caps and default workflow/client waits are unchanged on omission.
Input/answer workflows propagate explicit choices to both model stages and
extend their overall waits accordingly. Timing is outside model output, origin
context and execution authority, not a saved preference or automatic retry.

Both locked/offline workspace/all-target suites pass **732 tests plus one ignored
each**, including no-dashboard; fresh binaries/examples build. Public preview
accepts a 31-second mock reply with an explicit allowance and checks short/default
timeouts. Public input/answer tests cover all stages, retained partial history,
and no inference replay when an existing receipt gets a different allowance.
Bounds, pre-write rejection, compatibility and source checks pass. See
[contract, exact fixtures and remaining scope](INFERENCE-TIMING.md#verification-2026-10-17).

One separate real existing-Ollama preview with explicit 120 seconds returns after
**39,689 ms**, but fails `interpretation_incomplete`. Preparation succeeded;
provider logs record 512 generated tokens, matching the unchanged cap. No proposal
or semantic quality is approved, no token/schema/validator bound is loosened, and
the previous 20-second failures remain intact. No downloads, installed/physical
node, UI, release or stable-feed changes. Reliable interpretation/default model,
automatic bootstrap and physical/release acceptance remain unfinished.

## Unreleased: explicit Ollama model preparation (2026-10-17)

The existing model lifecycle worker/queue now accepts owner-directed
`prepare-ollama`, locally and over approved authenticated coordinator commands.
It checks the applied selection/runtime/policy and exact installed digest, uses
empty-message loading, and confirms identity/residency afterward. Saved `auto`
works only when Ollama is actually applied. Reports distinguish shared effects
from owned GGUF state; cancellation/timeout never forces an unload or claims
server work ended. Receipts are bounded, runtime-local and never replayed.

Both final locked/offline workspace/all-target suites pass **726 tests plus one
ignored each**, including no-dashboard. Fresh binaries/examples build. Public
synthetic preparation, observer and existing preview/policy regressions cover
identity/authority/cancellation and preservation of owned lifecycle behavior.
The real existing-Ollama run completes preparation in **12,982 ms**, matching
reported digest and 4,096 context. Its subsequent warm preview **still times out**
after **20,026 ms**: no accepted proposal or quality approval, no automatic retry
or changed inference deadline. See [exact evidence and limits](OLLAMA-PREPARATION.md#verification-2026-10-17).

This removes a missing explicit loading operation, not full automatic bootstrap,
model-quality/latency acceptance, physical two-PC or release gates. No downloads,
model copies, shared-service changes, installed app/physical node updates,
dashboard, release version or stable update feed changed.

## Unreleased: owner-controlled Ollama context (2026-10-17)

Local/offline and owner-approved coordinator commands can save/reset the optional
Ollama context size through the existing policy service. Values are bounded,
saved/applied state remains separate until explicit restart, and callers cannot
override the applied engine option. Inherited policy/wire digests stay compatible;
no shared-service setting, model definition, permission or default changes.

Both locked/offline workspace/all-target suites pass **720 tests plus one ignored
each**, including no-dashboard; fresh binaries/examples build. Mock-provider
preview and policy/lifecycle regressions pass, along with observer admission and
synthetic success/rejection checks. The one real existing-Ollama cold-load preview
fails at the unchanged 20-second deadline: local provider logs confirm 4,096
context but loading is canceled before a proposal is returned. No retry or
automatic timeout increase hides this failure. See [contract, evidence and
limits](OLLAMA-CONTEXT.md#measured-checkpoint-2026-10-17).

Explicit shared-provider preparation/readiness, real-model quality/default
approval, full bootstrap and physical/release gates remain unfinished. No model
download/copy, installed/physical node, UI, release or stable update feed changed.

## Optional Qwen3 1.7B evaluation (2026-10-17; no default approval)

Added one pinned, manual-only Q4_K_M catalog option with publisher-declared
Apache-2.0 provenance and exact artifact size/digest. The first catalog entry,
owner replacement/customization, provider/role choices and sampler defaults stay
unchanged. The mutable Ollama alias is not the tested GGUF's artifact identity.

`real-model-GJWNnk` passes explicit install-plan/install/status, full size/SHA
verification, pinned-TLS reviewed CPU inference, stable restart identity,
retained results without replay, targeted unload/reload, idle and on-demand
residency, and model withdrawal. This downloads one 1,107,409,472-byte artifact;
the four subsequent quality runs reuse it without copying or downloading again.
It is retained only in ignored validation storage; about 3.1 GB remains free.

All eighty quality proposals are structurally accepted, but the temperature-zero
original/generalization runs match 9/20 and 7/20, and the declared alternate
sampling profile matches 8/20 and 6/20. Literal copied goals occur in 18, 17, 17
and 17 cases. No required question is lost, but consequential/ongoing requests
are repeatedly misclassified and clear questions remain unnecessarily unresolved.
Neither profile is default-approved; the fixed 2B reference still performs better
on this development task, without itself being approved. There is no prompt,
schema, rubric or validation relaxation. See
[source and lifecycle](MODEL-CANDIDATE-EVALUATION.md#optional-qwen3-17b-candidate-2026-10-17-not-default-approved)
and [all four quality runs](INTERPRETER-QUALITY.md#qwen3-17b-candidate-2026-10-17-no-default-approval).

Both locked/offline workspace/all-target suites pass **715 tests plus one ignored
each**, including no-dashboard. Fresh binaries/examples build; node/helper hashes
match the measured quality artifacts. All four metadata-only schema/reference
captures pass, as do formatter, diff, scorer, argument and backend/browser source
checks. Fresh `model-metadata-KU5Yaj` passes the mock-provider public inventory,
selection and approved remote protocol regressions. These are isolated one-PC
tests, not physical two-PC, resource-quota or
general coding/chat acceptance. No installed/physical node, UI, release artifact
or stable-only update feed changed. Default interpreter/bootstrap and remaining
release/roadmap gates remain unfinished.

## Unreleased: generation clarification consistency (2026-10-17)

The generation schema mirrors the existing independent validator's cross-field
rules with two complete alternatives. Clear proposals require null question,
false flag and known intent/workload; questioning proposals require nonempty
question/true flag and permit uncertainty. All ten fields, capability/text/array
limits, prompt, byte/authority checks and immutable review state remain unchanged.
Providers may ignore/reject constraints; no repair, unconstrained retry or
fallback is introduced. Method generation retains its separate contract.

Both locked/offline workspace/all-target suites pass **715 tests plus one ignored
each**, including no-dashboard. Tests cover all 48 clarification combinations,
the maximum capability vocabulary and unchanged independent rejection.
Fresh binaries/examples build. `request-preview-Ece8DH` checks both-schema
forwarding and a mock provider's inconsistent output; `request-input-wIkILV`
passes pinned-TLS input/answer/source-lineage and schema-rejection regressions.
These are isolated same-PC fake-inference fixtures, not real-Ollama acceptance.

Real CPU suites `interpreter-quality-Bvx75l` / `interpreter-quality-iDUGub`
accept 20/20 each and match 14/20 and 12/20. All forty parsed proposals equal the
historical context baseline; copied goals/semantic failures remain. Default
quality is not improved or approved. New private generation references include
schema/message fingerprints; exact capture, changed/malformed hash refusal,
legacy report shapes and exclusive output pass metadata-only tests. Fresh
node/helper hashes match the evaluated binaries. See
[scope, hashes and evidence](INTERPRETER-QUALITY.md#generation-clarification-consistency-2026-10-17-unreleased).

Format, JS syntax, source dependency boundary, frozen scorer, evaluation-argument
and diff checks pass. No model download/copy, installed/physical-node update,
release, UI or stable-only update feed changed. Default model/bootstrap,
complete first-run, physical and other release gates remain unfinished.

## Rejected interpreter checklist experiment (2026-10-17)

The real CPU interpreter experiment retained the prior prompt and appended
request-specific goal, intent/workload and clarification guidance. Both frozen
development suites completed with 19/20 accepted; label scores were 14/20 and
11/20, versus historical baseline 20 accepted each and 14/20 and 12/20. Literal
copied goals fell to nine each, but finite transfers/authority requests gained
incorrect continuous labels and one case per suite failed clarification
consistency. It did not meet the criteria declared before inference.

The experiment and its extra unit test were removed. Production interpretation
source matches the pre-experiment commit; no validator, rubric, sampling/output
limit, permission or default policy changed. The exact rejected appendix is
retained only as a static reproducibility document, not runtime instructions.
See [evidence and prompt/binary hashes](INTERPRETER-QUALITY.md#rejected-decision-checklist-experiment-2026-10-17).

Restored locked/offline workspace/all-target suites pass **714 tests plus one
ignored each**, including no-dashboard. Fresh binaries/examples build; public
preview regression `request-preview-vG7wF4` and the exact baseline prompt hash
check pass, alongside format, diff, frozen scorer, evaluation-argument and source
dependency-boundary checks. No model download/copy, coordinator, workload or
installed/physical-node update occurred. No release/update feed changed.
Default model quality/bootstrap and all other release gates remain unfinished;
this is negative development evidence, not an improvement/default approval claim.

## Unreleased: atomic interpreter and backend choice (2026-10-17)

`models interpreter --activate-backend` and installed-GGUF selection with
`--interpreter --activate-backend` save the exact role/provider together under
the existing config lock. Without the flag, provider/default wire behavior is
unchanged. A role or cache failure cannot partially change provider. Adapters
also check the saved provider; unsupported/lost/substituted replies cause no
fallback series of writes or automatic retry. Settings remain saved until an
explicit app start/restart, which applies all pending settings. Other-backend
selections remain saved; this does not implement concurrent provider activation.

Both locked/offline workspace/all-target suites pass **714 tests plus one ignored
each**, including no-dashboard builds. Fresh binaries/examples build. Public local
`installed-selection-COTfk0` and approved remote `model-metadata-6b2ZUj` pass new
activation/owner-denial/preservation checks and existing regressions. With the
existing 1.28 GB development cache, `real-installed-selection-R6vXTz` passes full
checksum/selection (17,019 ms), explicit CPU startup (3,234 ms), applied interpreter
verification despite reachable mock Ollama, and public unload with owned PID exit
observed. No model copies/downloads or inference occurred. Format, JS syntax,
source boundary and diff checks pass. See
[contract and evidence](INTERPRETER-SETUP.md#acceptance-and-remaining-setup).

This removes a manual setup/provider trap, not default model-quality/bootstrap,
complete graphical onboarding, physical two-PC, media/peer/cluster, resource/stop
or installer/signing/Defender acceptance gates. No installed app, physical node,
release version, published artifact or stable-only update feed changed.

## Unreleased: correlated installed-model preparation failures (2026-10-17)

Installed-GGUF selection now reports static, typed cache-preparation rejection
before entering configuration saving. Both CLIs create a fresh request ID;
node/coordinator adapters require exact node, echoed command/correlation, static
fields and false write/unknown flags before confirming no write was attempted.
Missing IDs preserve legacy successful-selection compatibility, not this negative
acknowledgement guarantee. Invalid IDs fail before preparation. Correlation is
not durable deduplication or authority. Later snapshot/save errors, lost replies
and stale or malformed reports remain uncertain and are never automatically
replayed. Cache files and existing configuration are not repaired or deleted.

Both locked/offline workspace/all-target suites pass **710 tests plus one ignored
each**, including the no-dashboard build. Fresh binaries/examples build;
`installed-selection-GJEMo2` and `model-metadata-RC5rma` pass actual owner commands,
confirmed local/remote corruption rejection, stale rejection substituted after
a real save, lost-reply no-replay and the existing protocol regressions. Tests
use synthetic cache bytes/mock Ollama in isolated same-PC processes. Format, JS
syntax, source dependency-boundary and diff checks pass. See
[contract and measured scope](INSTALLED-MODEL-SELECTION.md).

No release, model download/load, installed application, physical node, updater
feed or UI changes. Default interpreter quality/bootstrap, first-run automation,
physical/release acceptance, strong termination, media/peer paths and the later
mesh/cluster roadmap remain unfinished.

## Unreleased: explicit interrupted-result reconciliation (2026-10-11)

Origin/eef-owner `requests recover-result` now reconciles an exact idle
interrupted reviewed attempt from its authenticated executor's retained completed
report. The existing job journal saves a separate bounded recovery receipt;
original grant, request context, assignment, attempt count, actual ACK and
missing/unknown report remain unchanged. Completed errors fail rather than
silently succeed. Exact same-actor command reuse inspects its durable decision
without another remote lookup or checkpoint. Restarts never launch a runner.
Routine status is redacted; explicit text-output inspection includes recovered
output. See [contract and limits](RESULT-RECOVERY.md).

Both admissions share the existing runner/shutdown gate, with no lock held
across remote inspection. Wrong origin/grant/session, stale revisions, competing
abandonment, damaged/non-completed evidence and journal quota/write failure deny
new decisions without changing the saved job. No synthetic ACK, replay,
remaining-step dispatch, lease renewal, legacy fallback or remote-stop claim is
made. Safe continuation and implicit compound input wiring remain open.

The real local disconnect test found that dropping the client connection cancels
in-flight Rust futures, not necessarily external effects. Accepted runtime drop
now best-effort checkpoints null-output uncertainty and releases unfinished output
reservations while preserving consumption. It never retries a failed final write.
Unknown evidence cannot reconcile as completed; crashes/write failure may still
leave only accepted metadata. Strong process/backend termination is still open.

Validation: **385 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard binaries. New units cover scope/actor/receipt contracts,
real/missing ACK preservation, restart, failed evidence, damaged records, runner
and shutdown admission, source-revision races, competing abandonment, quota
rollback, command flags and dropped-runtime uncertainty. Remaining-step policy
has a unit test, not compound-pipeline acceptance.

`request-review-RJutzG` passes both-role public-command recovery after deliberately
failed coordinator completion checkpoints, recovery-write rollback, dropped HTTP
reply receipt reuse, executor-offline saved-owner inspection, strict API guards,
origin/actor denial, status redaction and no backend replay. A separate real local
disconnect returns unknown, refuses recovery and permits only explicit uncertainty
acknowledgement. The earlier new fixture incorrectly expected unfinished work to
complete across disconnect; it now tests that boundary honestly. Its initial
60-second grant was also corrected to the existing 30-second protocol cap without
widening production limits or test deadlines.

Final baselines pass in `job-shutdown-pUQnYw`, `scheduling-Vkua3P`,
`request-drafts-WuxHKs`, `model-metadata-jtgKVn` and the isolated
`node-credentials-9MMTXJ`. The durable-request regression
now requires the new unknown/null-output cancellation report and still verifies
no replay after restart, abandonment or eef history removal. Formatter, JS syntax,
backend/browser source-boundary and diff checks pass. The fake-model/headless
fixtures explicitly report `real_inference:false` and `physical_two_pc:false`.

No release version, installer, installed app/physical node, update feed or UI
change is made. Stable-only automatic updates remain unchanged. Legacy execution
migration, default-LM quality/bootstrap, automatic request policies, strong
termination, continuous/direct data paths, model lifecycle, physical acceptance
and signing/Defender review remain release/backlog work, not completed features.

## Unreleased: bounded retained executor reports (2026-10-11)

Granted operations atomically checkpoint bounded final reports/output in the
existing node grant ledger before sending completion. Admission reserves result
space across independent handles before consumption/ACK/effects. Schema 1-to-2
migration preserves old consumed receipts without inventing output/success;
read-only legacy inspection does not migrate. Damaged/future journals and failed
checkpoints fail closed. Cached output is explicit/private, not routine status.

Origin/eef owner `requests result` reads the exact retained issuance from its
independently authenticated pinned-issuer executor, including after session
replacement. Executor-local `grants result` works offline. Strict bounds,
scope/identity checks and API guards apply; no other origin, issuer or fallback
can fetch it. Receipt commands stay metadata-only. Reads neither change eef
tracking nor infer, issue/renew grants, retry or reconcile. See
[retained result contract](RETAINED-RESULTS.md).

This is a lost-output evidence/retrieval foundation, not automatic uncertainty
resolution, strong termination, legacy grant migration or physical acceptance.
Versions, installed apps/physical nodes, installers and stable-only update feeds
remain unchanged. Stop old runtimes and back up data before a future upgrade;
older binaries reject schema-2 grant journals.

Validation: **371 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard binaries. Added coverage checks bounded/correlated final
reports, canonical checksums, changed cached output, atomic write failure,
reservations across independent handles, replay denial, legacy migration and
read-only/no-file-creation behavior. The pinned-TLS native file-write test
deliberately loses the coordinator completion checkpoint, retrieves the exact
node report across restart/session replacement and preserves an owner marker
without re-executing. These are local isolated tests, not physical acceptance.

`request-review-Q83hlH` passes origin/owner/local CLI/API result reads, another
connected origin's denial, strict API guards, routine-output redaction and both
role restarts with unchanged job state and no inference replay. The earlier new
denial fixture reached a stopped peer; reconnecting it tests actual authenticated
eef refusal without weakening assertions/deadlines. Baselines pass in
`request-drafts-BdBLPW`, `job-shutdown-KRqpnK`, `scheduling-tq7XqD`,
`model-metadata-rROQlm` and `node-credentials-Kez5vL`. Formatter, JS syntax,
backend/browser source boundary and diff checks pass. Fake-model/headless command
tests do not establish real-model quality, physical load or two-PC acceptance.

## Unreleased: explicit grant-aware submission entry (2026-10-11)

`requests submit` and `jobs request-text` let callers save and compile explicit
one-step inputs without model interpretation, JSON proposal authoring or ordinary
RPC execution. The same service/journal/compiler retains untouched original text,
caller template/parameters/routing choices, authenticated origin and frozen bindings.
Requests await separate owner approval and origin execution. No inference, model
download, workload load/reservation, grant or dispatch is initiated by submission.

Source admission and compilation are separate checkpoints. Failed/unconfirmed
compilation may leave an inspectable source; immutable `concrete_input` prevents
same-receipt substitutions, including later compiler/model attempts. A separate
derived compilation receipt supports one retained source/plan across exact retries
and restart, without renewing authority. Old unmarked records retain digest bytes;
new source fields are included in compiled definition digests. APIs/CLI enforce
typed bounds/identity and never fall back to old chat/jobs when unsupported.
See [contract](EXPLICIT-REQUESTS.md).

This is a real grant-aware entry point and **partial migration**, not a
grant-enforced default. Old `generate-text`, raw task/job creation, chat/rules and
sensitive ordinary RPC remain legacy; they still need migration/retirement.
Their existing control/recovery regressions are preserved. UI, versions, installed
apps/physical nodes, installers and update feeds remain unchanged.

Validation: **364 workspace/all-target Rust tests pass in both feature modes**;
fresh no-dashboard binaries, JS syntax, backend/browser source boundary and diff
checks pass. Headless `request-review-3frx6B` exercises exact generic/text admission,
immutable model/routing/prompt choices, concurrent receipts, strict API guards,
inspectable partial compilation, lost replies and coordinator restart. It proves
no backend call before separate owner approval and origin execution, one granted
text call with the original prompt, durable output and no call on later receipt
reuse. Existing regressions pass in `request-drafts-bW3K0P`,
`job-shutdown-mMf9gT`, `scheduling-MyDlSJ`, `model-metadata-52m1ET` and
`node-credentials-ZDrp1e`. These use isolated local nodes and a fake backend, not
real-model quality, physical two-PC load or release acceptance.

## Unreleased: explicit semantic preparation workflow (2026-10-11)

`eefn requests prepare JOB --revision REV --operation-id UUID` now owns the full
read/context/infer/checkpoint/report path in the backend. No dashboard, JSON
method input or coordinator port is needed. It preserves complete review history
and uses the selected interpreter with shared single-capacity, generation and
inference-deadline guards. Existing explicit deterministic compilation remains.

eef revalidates authenticated origin, immutable context, exact source revision,
full review digest/counts and fresh disclosed vocabulary. Source is checked again
inside the journal edit. A method uses existing scoped compiler/bindings and saves
as awaiting approval; a question saves as an answerable, source-pinned proposal
changing only clarification fields. Checkpointing never approves, loads executor
models or executes tasks; interpretation itself calls the selected model backend.
Method evidence is included in the definition digest; old marker-free definitions
retain their digest bytes. Question lineage and immutable context are checked on
read/restart. Same-receipt conflicts reject instead of replacing retained work.

Saved receipt inspection precedes model selection/capacity and needs no inference,
save or fresh executor lookup. Unconfirmed mutations stay uncertain unless known
not sent. Lost replies and runtime invalidation never trigger automatic replay.
Automatic answer/open triggers, delegated approval, semantic/bootstrap quality,
compound/continuous work, reconciliation, legacy grant migration, physical two-PC
acceptance and other roadmap stages remain unfinished. No stable release claim.
Installed apps/physical nodes, versions, installers and update feeds are unchanged.

Validation: **359 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard binaries. Added tests cover strict preparation reports,
digest-bound method evidence with legacy digest compatibility, source-pinned
answerable questions, exact read-only reuse, changed context/source denial,
shutdown, restart and retained corrupt-record recovery. Full bounded question
history is validated without recursive prefix expansion. CLI parsing, formatter,
JS syntax, source backend boundary and diff checks pass.

Headless `request-review-1Remyh` exercises actual CLI/API read/context/infer/save
with a fake selected backend: same-node and disclosed cross-node methods, durable
questions and answer-to-plan history, separate approval/no execution, strict
cross-site/extra-field/wrong-node denial, source races, shared capacity, runtime
invalidation, disclosure revocation, lost replies, journal restart and saved receipt
inspection without a selected role or fresh peer. Existing regressions pass in
`request-drafts-yVg2bi`, `job-shutdown-3GQXAQ`, `scheduling-EQ2iEh`,
`model-metadata-qP5yuH` and `node-credentials-napfcT`. A parallel credential run hit
its existing five-second HTTP deadline; the isolated verification passed without
widening deadlines. Cause is not established; no physical load, real-model semantic
or two-PC acceptance is claimed.

## Unreleased: source-bound semantic method candidate core (2026-10-11)

The selected node interpreter can now produce a bounded untrusted method candidate
or clarification from an exact retained review, preserving original text and full
proposal/question/answer history. Source evidence pins job/revision/full digest/
counts and reported backend/model identity; it does not attest inference or semantic
truth. A single authoritative template/action/parameter catalogue is shared with
eef's existing planner. Candidate hints cannot invent node/model/resource bindings,
permissions, roles, backends or compute limits; eef validation/approval remain
mandatory. Existing interpretation prompts/output and explicit template behavior
are preserved.

This is a core schema/prompt/inference increment, **not a new user command, saved
plan, automatic trigger or completed semantic compiler**. Fresh context, service
capacity/generation guards, atomic eef source verification/checkpointing, saved
receipt inspection and durable new-question handling still need integration.
See [contract and remaining workflow](SEMANTIC-PREPARATION.md).
Installed apps/physical nodes, versions, installers and update feeds are unchanged.

Validation: **354 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard binaries. New units cover the complete history prompt,
strict method/question validation, exact source evidence and fake selected-backend
inference without journal or native effects. Headless `request-drafts-Nhj9oe`,
`request-review-IZkZo2`, `node-credentials-8UgHti`, `job-shutdown-wmSlSj` and
`scheduling-wj2K4l` retain passing results; `model-metadata-I4ZstF` passed on a
fresh verification run after its earlier terminal output was unavailable. These
are local logical-node regressions, not physical two-PC or real-model acceptance.

## Unreleased: origin-node concrete planning commands (2026-10-11)

The input node can now invoke eef's existing compiler and inspect its own private
plan via `requests compile/plan` and a guarded local command API, without a
dashboard or coordinator port. Shared typed inputs retain old owner file/API
contracts. A simple parameter-free CLI mode needs no JSON file; advanced inputs
still use explicit data. eef checks immutable origin before reading/compiling,
then filters fresh executor candidates to applied self/directional owner-disclosed
scope before existing capability/model ranking. No hidden-provider fallback,
inference, permission widening, model load/download, approval or dispatch occurs.

Plans use the same journal, revisions, exact receipt reuse, digest and frozen
bindings. The new strict private snapshot includes original review, inputs and
tasks/bindings, not credentials, endpoints, raw adapter bindings, results or grant
authority. Other origins—including the selected executor—cannot inspect it.
Historical own inspection/exact receipt reuse does not need fresh executor lookup
and cannot renew authority. Unconfirmed mutation replies remain uncertain unless
known not sent, including generic rejection after possible checkpointing.
Approval remains a separate coordinator-owner operation. Automatic semantic
planning, delegated owner approval, grant migration and the complete non-coder
workflow remain required; this is a stage 5-6 command/workflow increment only.

Validation: **349 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard eef/eefn binaries. Added units cover pre-ranking scope
filtering, strict origin/receipt/revision/input/view contracts, malformed graphs,
binding changes, duplicate fields, authority widening, file bounds and disconnected
operation without configuration/journal creation. Rejected/corrupt confirmation
cannot manufacture an absent-save claim or trigger a retry; CLI tests cover
required/conflicting input options. Headless `request-drafts-0otUw3` covers actual
node CLI compilation without JSON, private plan inspection, cross-site/extra-field/
wrong-node denial, undisclosed target denial, exact receipt reuse, other-origin
compile/inspection denial, owner compatibility, restart, separate approval and
the existing native grant/nonce/recovery regressions. `request-review-0niux0`
checks origin inspection of a model-bound plan without inference, actual disclosed
peer compilation when the origin lacks that feature, selected-executor inspection
denial, historical lookup after peer withdrawal and rejection of a new compilation
without journal mutation; prior interpretation/model-grant regressions remain green.
Credential isolation (`node-credentials-zgDDCN`), model metadata
(`model-metadata-cFhMm5`), shutdown (`job-shutdown-jaUYww`) and scheduling
(`scheduling-d6lUmN`) pass. Source-boundary, syntax, formatting and diff checks pass;
fixture children closed. These are isolated local logical-node/fake-model tests,
not physical two-PC or real-model semantic acceptance.

Installed apps/physical nodes, versions, installers and update feeds are unchanged.

## Unreleased: clock-independent fresh grant leases (2026-10-11)

Reviewed execution now anchors the coordinator's monotonic lease before durable
issuance. The exact pinned-session node must obtain one fresh nonce-bound challenge
reply for that pending issuance and complete grant digest before durable consumption.
Its local deadline starts at challenge send, subtracting the whole round trip plus
a conservative timer margin. Journal, queue and ACK delays cannot restart the budget;
expired/mismatched/unanswered proof cannot start effects. An ACK without fresh proof
or after issuer expiry cannot confirm acceptance. Cancelled/failed partial node writes
retire the framed session; accepted receipts remain uncertain, never replayed.

This removes independent-PC wall-clock comparison, not local clock-change checks,
owner approval expiry or replay protection. New advertised timing mode is required
for new grants; no old-clock/ordinary-RPC fallback exists. Read-only inspection of
compatible old receipts remains available without reactivating authority. The node's
local clock baseline precedes its durable claim, detecting changes during that write.
No NTP, hardware drift attestation, hard real-time, suspend safety, strong process/
backend termination or safe coordinator cluster is claimed. Physical clock/network
acceptance remains required; see [timing contract](EXECUTION-GRANTS.md#limits-and-honest-termination).

Validation: **344 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard eef/eefn binaries. Added units exercise synthetic issuer
timestamps offset by +/-48 hours, exact nonce/session/digest matching, expired and
widened replies, full round-trip deduction, local clock changes, cancellation
cleanup and partial-write retirement. Expired proof cannot claim a receipt;
expiry while awaiting ACK prevents native file effects after durable consumption,
retains unknown state and rejects a fresh-proof replay. Gateway tests deny unproved
or expired ACKs, stale sessions, unknown fields and second/renewal challenges.
Headless `request-drafts-IYQNGx` verifies real pinned-TLS native cross-node writes,
HTTP/deadline/uncertainty, nonce and receipt recovery paths with the new timing mode.
Fake-model `request-review-N3ShiH` verifies pinned model-grant execution and the
existing interpretation/clarification regressions. Credential isolation
(`node-credentials-OvVJOX`), model metadata (`model-metadata-0TJ5wp`), shutdown
(`job-shutdown-uzq7hr`) and scheduling (`scheduling-rjRq7J`) pass. Source-boundary,
JavaScript syntax, formatting and diff checks pass; fixture children are closed.
These are local logical-node/synthetic clock/fake-model checks, not actual OS
clock adjustments, physical two-PC acceptance or real-model semantic evaluation.

Installed apps/physical nodes, versions, installers and update feeds remain unchanged.
This is a stage 6 reliability increment, not automatic semantic planning, legacy
grant migration, continuous workloads or stable v0.4.0 acceptance.

## Unreleased: explicit model-assisted clarification resolution (2026-10-11)

Node `requests resolve` now owns a command/API-only read/context/inference/save
workflow for a retained origin-owned review and its current recorded answer.
The selected interpreter receives unchanged original text, the current proposal
and all recorded questions/answers as separate untrusted data; prompts are bounded
at 64 KiB without truncating answers. Existing role/backend/finish/output limits,
single-capacity and runtime invalidation remain. eef saves one new review-only
proposal atomically against source revision, full review digest and exact history
counts, rechecking fresh disclosed capability names. Source lineage is validated
on retained reads/restart. Original identity/text, proposals and answers persist;
no task, plan, approval, grant or execution is implicit. Backend/model metadata
is origin-reported evidence, not semantic correctness or model attestation.

Same-command saved-receipt inspection avoids inference/save and works without an
available interpreter, including after a lost local HTTP reply. It uses a fresh
read receipt rather than pretending it is the original save. Absent retained
evidence can permit a new **explicit** attempt against an unchanged eligible
source; no automatic replay or exactly-once model call is claimed. See
[resolution commands and limits](COMMANDS.md#explicit-clarification-reinterpretation-unreleased-after-alpha6).

Validation: **339 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard eef/eefn binaries. New unit tests cover bounded unchanged
original/QA prompts, strict result contracts, full source lineage and corruption
rejection, origin/revision/digest conflicts, atomic receipt reuse and durable
reopening without executable work. Headless `request-review-NtBv6u` covers
no-answer/stale/invalid-model rejection without saving; exact model prompt QA;
one explicit save; concurrent answer preservation and stale-inference denial;
runtime cancellation; cross-site/widened request denial; saved receipt inspection
while inference is busy; lost local save reply inspection after the interpreter
role is removed; and no implicit tasks/grants. Its earlier pinned model-grant and
two-node disclosure regressions also pass. Durable requests
(`request-drafts-uex9If`), credential isolation (`node-credentials-MHjkh3`),
model metadata (`model-metadata-HHTRx6`), shutdown (`job-shutdown-tH494u`) and
scheduling (`scheduling-qAhyeH`) pass.
These are isolated local logical-node/fake-model checks, not real-model semantics
or physical two-PC acceptance. Source boundary, syntax, formatting and diff checks
pass; fixture children are closed through cleanup.

This removes manual proposal-file authoring for explicit clarification resolution,
not the automatic answer-triggering policy, default model/bootstrap quality gate,
automatic semantic compiler, complete non-coder request-to-execution workflow,
physical reliability or stable release gates. Installed apps/physical nodes,
versions, installers and update feeds remain unchanged.

## Unreleased: cross-node interpretation vocabulary (2026-10-11)

Online request interpretation now obtains a strict, read-only capability-name
context from eef before inference. Names come from fresh live advertisements of
the input node and peers already authorized by applied directional discovery
grants; default disclosure remains self-only. The input node need not implement
the suggested feature. eef independently recomputes membership when reviewing,
opening or revising proposals; input/model-supplied names cannot authorize work.
The new lookup contains no user text, peer IDs, model IDs, endpoints or bindings,
has a five-second deadline, and is cancelled/rejected across runtime change.
Offline preview stays local. Saved vocabulary remains historical evidence;
inspection and clarification answers do not require a current executor.

Validation: **336 workspace/all-target Rust tests pass in both feature modes**,
with fresh no-dashboard eef/eefn binaries. Headless `request-review-6CbnZu`
uses two independently paired TLS nodes and fake inference to verify actual
prompt vocabulary when the origin lacks the peer feature, default non-disclosure,
cross-node opening/revision, disconnect/reconnect withdrawal, applied revocation
while inference is in flight, independent eef rejection without replay, unchanged
historical snapshots and local-only offline preview. No cross-node hint implicitly
creates tasks/grants. The fixture also retains its separately owner-approved
model-grant execution regression. Durable jobs (`request-drafts-XF3HnP`),
credential isolation (`node-credentials-lkCREW`), model metadata
(`model-metadata-67Au7p`), shutdown (`job-shutdown-FNIWEs`) and scheduling
(`scheduling-K3XEKg`) pass; fixture children closed through cleanup. Source
dependency, formatting, JavaScript syntax and diff checks pass. These are local
isolated logical-node/fake-model checks, not physical two-PC or real-model
acceptance. Well-shaped unknown hints now fail at eef; malformed hints still
fail locally. Existing rejection assertions were updated to reflect that boundary.

This is interpretation context, not automatic planning, execution approval,
peer transport, a model bootstrap solution or stable 0.4.0 acceptance. Installed
apps, physical nodes, versions, installers and update feeds are unchanged. See
[cross-node interpretation](INTERPRETATION.md#cross-node-interpretation-context-unreleased-after-alpha6).

## Unreleased: explicit uncertainty acknowledgement and tracking closure (2026-10-11)

Owner/origin `requests abandon` now closes idle interrupted coordinator tracking
only against an exact revision and retained unknown grant, with explicit
acknowledgement that remote effects may continue. The existing job journal saves
a strict decision receipt and authenticated actor class under distinct `abandoned`.
Original input/context, approved bindings, assignments, unknown attempt and any
ACK/report/results remain retained; only unissued tasks are cancelled locally.
This is not success, remote Stop, recovered output, rollback or retry/migration
authorization. Live runners, shutdown, other origins, stale revisions, invented
grants and reused/widened decisions fail atomically. Exact same-actor receipt reuse
inspects without writing, including after restart. Late completion cannot replace
retained uncertainty, and legacy runners cannot revive abandoned authority.

Normal views expose closure/uncertainty hints without private decision receipts or
parameters. Explicit `jobs remove` is separate, never automatic cleanup, and does
not erase node nonce receipts. Removing history loses coordinator receipt recognition
and evidence; it cannot prove no effects or authorize repeating work. See
[command and recovery limits](COMMANDS.md#explicit-tracking-abandonment-unreleased-after-alpha6).

Validation: **333 workspace/all-target Rust tests pass in both feature modes**.
Fresh headless `request-drafts-ADw5AZ` covers both owner/origin CLI decisions,
cross-site/widening/wrong-origin/stale denial, cold/warm restart uncertainty,
deadline-to-unknown, actor-bound duplicate receipts, unchanged grant/task data,
no replay, and nonce retention after separate history removal. Fake-model review
(`request-review-Cb2zJO`), credentials (`node-credentials-ewwFSO`), model metadata
(`model-metadata-i60KEZ`), shutdown (`job-shutdown-vdNCuL`) and scheduling
(`scheduling-mPV61y`) regressions pass. All fixture children closed through cleanup;
source dependency, formatting, syntax and diff checks pass.

This implements the abandon-tracking recovery branch, not full lost-output/
execution reconciliation or strong executor termination. Automatic semantic
planning/bootstrap, legacy-path grant migration, clock/two-PC acceptance,
continuous pipelines, peer/media paths, model lifecycle and stable release gates
remain incomplete. Installed apps/remote nodes, models, permissions, versions,
installers and disabled stable-only feeds are unchanged. These tests use isolated
local processes/fake inference, not physical two-PC or real reasoning acceptance;
no stable v0.4.0, signing or Defender-clearance claim is made.

## Unreleased: credential-only startup without a legacy secret (2026-10-11)

eef no longer requires an unused shared secret when the owner has explicitly
disabled legacy authentication. The gateway constructs no legacy key in that mode;
independent credential/certificate validation and explicit provisioning remain
mandatory for connections. A missing TLS identity leaves owner commands available,
not an implicit identity or network trust. Default legacy-enabled setup keeps its
existing non-placeholder secret requirement. Explicit legacy re-enablement rejects
atomically without a valid effective secret distinct from node credentials.
Disabled legacy access also clears the local shared-key pairing advertisement;
saved old keys are not automatically erased. See [migration contract](NODE-CREDENTIALS.md).

Validation: **329 workspace/all-target Rust tests pass in both feature modes**.
The real pinned-TLS grant/receipt unit fixture now uses no legacy gateway secret.
Fresh headless `node-credentials-WI587I` proves a cold eef restart with no config/env
legacy secret, two independent reconnects, unchanged certificate identity, blank
shared-key advertisement and atomic denial of invalid legacy re-enablement.
Granted request/receipt/restart checks (`request-drafts-7vE282`) and fake-model
review/execution checks (`request-review-cc9dfh`) pass. Source boundary, formatting,
syntax and diff checks pass; all fixture child processes closed through cleanup.

This is an authentication/setup reliability fix, not automatic pairing, physical
two-PC acceptance, credential ESP support or completion of stable v0.4.0. The
remaining roadmap/release gates below still apply. Installed apps/remote nodes,
models, permissions, versions, installers and disabled stable-only update feeds
are unchanged. No Defender/signing clearance is claimed.

## Unreleased: authenticated executor receipt inspection (2026-10-11)

Original-node and local eef-owner `requests receipt` commands now inspect the
exact retained executor grant through the current independently authenticated,
owner-pinned TLS session. Complete scope digests and bounded issuer/node/job/task/
attempt/state/timestamp fields must match. A replacement session can inspect old
evidence but cannot reactivate its lease. Other origins, changed issuers/scopes,
missing/damaged records and unavailable controls reject without legacy fallback.
Local `grants receipt` now validates the same strict metadata and journal owner/version.

The distinct read-only wire query uses reserved control capacity, retained through
the bounded read/response even while workload capacity is full. A partial failed
response retires the framed connection. It dispatches no executable capability,
calls no model and does not create, repair, prune or change a journal. Reports retain
the original context and coordinator revision snapshot, explicitly setting
`execution_requested: false`, `automatically_retried: false`, `reconciled: false`.
Inspection success is not execution success. Consumed/completed cannot recover lost
output or prove external effects stopped; missing evidence cannot prove no effects.
Unknown jobs remain unknown and non-resumable. This supplies recovery evidence,
not the still-required explicit uncertainty resolution policy. See
[command contract](COMMANDS.md#executor-receipt-inspection-through-eef-unreleased-after-alpha6).

Validation: **327 workspace/all-target Rust tests pass in both feature modes**.
Fresh headless fixture `request-drafts-7W3HPD` passes owner/origin inspection of a
different executor, scope matching, unchanged node/job journals, wrong-origin and
cross-site denial, control availability during a saturated HTTP operation, and
inspection of retained uncertainty after eef restart without replay. Fake-model
review/granted inference (`request-review-omnDyt`), credentials
(`node-credentials-HsWAOc`), model metadata (`model-metadata-0jhX3K`), shutdown
(`job-shutdown-di5Xic`) and scheduling (`scheduling-edXRhi`) regressions pass.
Source backend/browser dependency, formatting, syntax and diff checks pass.
These are local isolated processes/fake inference, not physical two-PC or real
reasoning acceptance. All fixture children closed through cleanup.

Stable v0.4.0 remains incomplete; the release gates listed below still apply.
Installed apps, the physical remote node, model downloads/selections, permissions,
versions, installers and disabled stable-only feeds are unchanged. No signing or
Defender-clearance claim is made.

## Unreleased: explicit reviewed execution with durable receipts (2026-10-11)

Owner and origin-node `requests execute` now activate only an exact retained
approved revision/digest, using the existing durable job lifecycle. Issuance and
its fixed assignment are saved before dispatch; a direct observer checkpoints
matching executor acceptance/completion before confirming them to the caller.
Fresh pinned sessions, providers/resources, exact model/backend/role and local
permissions are revalidated. The driver reserves existing global/node/provider
future budgets, including granted inference, without fallback to legacy RPC,
another executor/model or automatic retry. Input origin and executor may differ.

Logical journal headroom is reserved before issuance for bounded reports and
recovery. Results are retained once; normal job views expose metadata, not raw
parameters or reports. Exact execution receipt retries inspect without writing or
reissuing work. Restart/shutdown marks outstanding attempts unknown, never resumes
them, and legacy run/resume/pause reject reviewed records. Stop prevents new
issuance but cannot claim uncertain remote effects have stopped. Acknowledgement
persistence is not a distributed second permission-to-start or exactly-once effect
guarantee. See [command contract](COMMANDS.md#explicit-approved-request-execution-unreleased-after-alpha6)
and [limitations](EXECUTION-GRANTS.md).

Validation: **322 workspace/all-target Rust tests pass in both feature modes**.
Fresh headless fixtures pass: cross-node approved writes, durable ACK/final reports,
no replay after duplicate commands/restart, and restart during accepted HTTP work
(`request-drafts-LDFngX`); exact model-role withdrawal denial, restoration, one
granted fake inference and node-local output (`request-review-Atnz3o`). Additional
credential (`node-credentials-zh6xgb`), model metadata (`model-metadata-kEhZdk`),
shutdown (`job-shutdown-LsKLVb`) and scheduling (`scheduling-ySihAt`) regressions
pass. These are isolated local processes/fake inference, not physical two-PC or
real model reasoning acceptance. No model was downloaded.

Stage 6 remains partial. Automatic semantic planning, explicit uncertainty
reconciliation, migration of legacy task/chat work paths to grants, stronger
OS/backend termination, aligned-clock physical acceptance, continuous pipelines,
peer/media paths and model bootstrap/lifecycle remain open. Stable v0.4.0 is not
ready. Installed apps/nodes, permissions, versions, installers and stable-only
disabled update feeds are unchanged; no Defender/signing clearance is claimed.

## Unreleased: bounded owner approval without grant issuance (2026-10-10)

eef now supports `requests approve` through the same backend planning command/API,
without a dashboard or model call. Approval names the exact compiled revision and
definition digest, explicit validity/execution/result bounds and current pinned
issuer. Fresh fixed executors/resources and exact model/backend/role routes must
still match; unsupported/shared-secret routes or wider node limits reject.
The atomic `approved` checkpoint preserves original context/text, review history
and immutable task definitions. It saves an expiry and strict canonical receipt,
not an execution grant, reservation or runner. See
[command contract](COMMANDS.md#bounded-owner-request-approval-unreleased-after-alpha6).

Exact retained receipt retries inspect without a write or renewal, including after
expiry/cancellation. Conflicting approvals cannot replace them. Restart preserves
approval but never activates work; origin-owned Stop cancels unstarted tasks while
retaining the receipt/digests. Legacy execution and pause/resume reject these records.
Normal node views expose only bounded approval state/time, not concrete inputs or
receipt internals. Quota, shutdown and concurrent state changes fail atomically;
damaged approvals remain retained without repair or activation. New development
states require the new build and must not be automatically downgraded.

This completes **explicit conditional owner approval**, not stage 6 as a whole.
Reviewed plans still cannot execute. eef's durable issuance, persisted executor
ACK/completion, exact reviewed-plan dispatch and uncertainty reconciliation remain
the next integration boundary. Stronger OS/backend termination, continuous local
pipelines, peer/media paths, model bootstrap/lifecycle and physical two-PC/release
acceptance remain open. No stable v0.4.0 or Defender/signing clearance is claimed.

Validation: **312 workspace/all-target Rust tests pass in both feature modes**.
New cases cover strict bounds/receipts, immutable approval/plan data, no legacy
runner after restart, exact duplicate inspection, concurrent approvals/Stop,
cancellation, expiry/time gates, quota/shutdown rollback, damaged-journal retention
and report/CLI authority checks. Fresh API-only pinned-TLS two-logical-node
approval/restart/cancellation checks pass (`request-drafts-3lITf0`), including an
unchanged node grant journal after owner approval. Fake-inference review and
model-plan checks pass (`request-review-eyboRn`), including legacy approval denial
without another model call. These are isolated local fixtures, not physical two-PC
or real model reasoning acceptance. Source dependency, formatting, syntax and diff
checks pass. Installed apps, model selections/downloads, permissions, installers,
versions and stable-only public update feeds are unchanged.

Additional fresh headless regressions pass: independent credentials
(`node-credentials-a1nlGl`), model metadata/selection and legacy durable jobs
(`model-metadata-lMD3WF`), shutdown (`job-shutdown-MTCaxi`) and scheduling
(`scheduling-9NXLU1`). All fixture child processes were closed by their cleanup.

## Unreleased: pinned-session node grant consumption and receipts (2026-10-10)

The node has a distinct `execute_grant` path that requires independent exact-node
credentials, an owner-pinned TLS issuer and matching fresh connection generation.
Strict scopes bind the original context, job/task/attempt, plan and grant digests,
one operation, executor/resource/model/backend/role and bounded lease/result policy.
It never falls back to shared-secret or ordinary RPC execution. Existing node
permissions remain necessary; relevant saved revocation/scope changes deny pending
or new granted work without widening the applied runtime.

SQLite consumption is atomic and durable before acceptance/effects. Grant UUID and
stale/duplicate/unresolved attempts cannot be replayed, including through independent
journal handles or node restart. Unknown/damaged journals are retained, not repaired;
quotas fail before effects and no receipt pruning is automatic. The gateway correlates
the exact durable acceptance before confirming completion, rejecting forged/stale ACKs,
unpersisted success, ordinary RPC replies and attempts to undo acknowledgement.
`eefn grants receipt` and the guarded local API inspect existing data read-only without
starting a runtime, creating a journal, exporting parameters or replaying work.
See [scope, storage and honest deadline limitations](EXECUTION-GRANTS.md).

This is the node-side stage 6 boundary, **not the complete approved workflow**.
Normal reviewed requests still stop at `awaiting_approval`. Owner approval, eef's
durable issuance/ACK lifecycle and reviewed-plan dispatch/reconciliation remain pending.
Legacy execution is unchanged, not retroactively grant-enforced. Deadlines currently
bound the RPC future, not all OS/backend side effects or process trees. Full physical
resource enforcement, pipelines, peer paths and cluster fencing remain later gates.
No stable v0.4.0, installed-node update, installer/signing or Defender clearance is claimed.

Validation: **303 workspace/all-target Rust tests pass in both feature modes**.
New tests run actual pinned-TLS client/gateway file-write execution and verify matching
acceptance/completion, unchanged owner markers after replay and node restart, 24 racing
claims through separate journal handles, immediate saved revocation before effects,
scope/clock/expiry failures, quotas, damaged/future journal retention, canonical scope
digests and read-only receipt/schema/CLI checks. Source backend/browser-boundary,
formatting and diff checks pass. These are isolated local fixtures, not physical two-PC
or full termination/release acceptance. Installed apps, model selection/downloads,
feature permissions and public update feeds are unchanged.

Fresh headless regressions pass: pinned-TLS draft/compile/restart and guarded
read-only receipt checks (`request-drafts-BwV4vj`), fake-inferred review
(`request-review-ZeLdD9`), credentials (`node-credentials-F8zv58`), model
selection/jobs (`model-metadata-CQs9u2`), shutdown
(`job-shutdown-JNtYhF`) and scheduling (`scheduling-WLYMXF`). No browser or physical
node was used by these fixtures.

## Unreleased: concrete reviewed plans awaiting approval (2026-10-10)

eef now offers owner command/API `requests inspect/compile` without a browser.
Strict explicit template inputs compile resolved one-shot reviews against current
registered providers; model selections must match fresh gateway metadata, including
roles/readiness rather than only cached model IDs. Compilation preserves immutable
original text/context and proposal/answer history, rejects capability widening,
unused inputs and unsupported routing, and freezes exact node/model/backend/resource
bindings with zero automatic retries. It reuses the existing task planner and job
journal, not a second execution framework. See [command contract and limits](COMMANDS.md#concrete-request-plans-awaiting-approval-unreleased-after-alpha6).

The atomic checkpoint is `awaiting_approval`, with a SHA-256 definition digest,
**not execution authority**. Restart preserves it without a runner; execution and
pause/resume reject it, and origin-owned stop cancels tasks without changing their
definition. Strict receipt/revision/runtime checks prevent implicit replacement.
Exact retained compile/opening receipts deduplicate without rewriting. Full owner
inspection is private; normal node job/draft views omit concrete inputs/bindings.
Quota/shutdown failures leave the original review unchanged; damaged definitions
are retained for recovery, not repaired or activated. New journal states require
the new build; no automatic downgrade is safe.

This advances stage 6's **explicit concrete compilation**, not automatic semantic
planning, approval, signed execution grants, executor acknowledgement, node-side
issuer/attempt replay fencing, continuous pipelines or safe cluster failover.
The digest is not a signature or defense against a database owner. Legacy task/chat
execution is not silently changed into a grant-enforced workflow. Current provider
availability is a planning hint; future dispatch must revalidate and authorize it.
Stable v0.4.0 is not ready or published by this checkpoint.

Validation: **292 workspace/all-target Rust tests pass in both feature modes**,
including non-executable restart/cancellation, immutable definitions and context,
opening-receipt reuse after compilation, malformed report/input rejection, capability
widening denial, UTF-8/BOM and size limits, quota rollback, shutdown rejection,
damaged-journal retention, current-versus-cached model metadata, and CLI syntax.
Fresh headless fixtures pass: pinned-TLS two-logical-node compile/restart/stop
(`request-drafts-46mhzg`), fake-Ollama model-role binding without inference
(`request-review-SPgvow`), credentials (`node-credentials-OWrHrR`), shutdown
(`job-shutdown-dxpx5w`), scheduling (`scheduling-RO1Ft9`) and model/job selection
(`model-metadata-J6sfXx`). Formatting, syntax,
diff and source backend/browser-boundary checks pass. These are isolated local
processes, not physical two-PC or real model reasoning acceptance.
Installed apps, permissions, models, installers and public update feeds are unchanged.

## Unreleased: gateway-session-bound reply ownership (2026-10-10)

RPC waiters now retain the exact authenticated connection generation, not just
a stable node ID. Registration of a waiter holds the routing read guard until
its pending entry exists; route retirement then drains only that session's
waiters. Response completion checks both identities. Old cleanup cannot fail
a replacement session's request, nor can the replacement confirm an old waiter.

Accepted submissions get a gateway-owned routing generation, replacing any
caller field. Completed/busy eef replies require that original live session and
matching transport ID; they never follow the node ID onto its latest connection.
Missing, malformed, stale generations and saturated queues reject without late
delivery or replay. No wire requirement, persisted identity or job origin changes.
See [reply semantics](COMMANDS.md#reply-ownership-across-reconnect-unreleased-after-alpha6).

This is ephemeral response ownership and retirement integrity, not durable
issuer epochs, an execution grant, node-side attempt fencing, exactly-once effects
or remote cancellation. Work accepted before disconnect may still be saved/running;
the existing uncertain-receipt inspection path remains mandatory.

Validation: **284 workspace/all-target Rust tests pass in both feature modes**.
New tests reject cross-session completion/cleanup, preserve replacement waiters,
serialize waiter insertion with cleanup, replace forged generation fields and
exercise an actual TCP reconnect that deliberately reuses a transport ID.
The real gateway refuses to reroute a previous completion and delivers only the
current session's reply. Headless pinned-TLS draft/credential, fake-inferred
review/model-job and shutdown fixtures pass (`request-drafts-F8UCJq`,
`node-credentials-Vu7iw9`, `request-review-bf0g4i`, `model-metadata-BQP1Ap`,
`job-shutdown-4OEs6b`). Formatting, diff, syntax and source backend/browser-boundary
checks pass. No installed-node, permission, model download, installer or public
update-feed change; no physical two-PC or stable-release acceptance claimed.

## Unreleased: durable origin-owned request review (2026-10-10)

Nodes now have command/API-only `requests open/open-proposal/draft/answer/revise-proposal`
operations. Optional natural-language opening reuses the bounded interpreter;
supplied proposals, inspection and answers need no model. eef saves non-executable
`review` records in the existing durable job journal with stable identity, exact
original text/context, proposal history and clarification answers. Original
origin/area/text are immutable, explicit revisions protect concurrent edits, and
retained operation receipts deduplicate exact openings/answers/proposals without
rewriting checkpoints. Revision overflow now rejects rather than reusing a number.
See [commands and privacy/bounds](COMMANDS.md#durable-request-review-and-clarification-unreleased-after-alpha6).

Only the authenticated origin node can access the full record; ordinary job views
expose bounded state/counts instead of raw review content. Existing journal quotas
and recovery headroom apply. Restart retains review state without admitting a
runner. Pause/resume/execution entry points reject it; stop cancels it, and removal
is explicit. Corrupt review state is retained for recovery, not silently rewritten
or activated. CLI/service confirmation checks origin, receipt, identity, requested
delta, revision and false execution flags. Lost replies never cause replay; receipt
lookup finds an uncertain opening without another inference or save.

An answer records a fact, not a model resolution or approval. Even a confident
revised proposal still requires review. This advances stage 5's durable clarification
foundation, **not** authoritative planning, owner approval, execution grants,
executor acknowledgement, node-side replay fencing or stable-release acceptance.
The receipt protection lasts only while that record remains in the journal.

Validation: **280 workspace/all-target Rust tests pass in both feature modes**.
New coverage includes 24 racing opens/answers, retained-history deduplication,
stale/conflicting edits, wrong-origin denial, journal reopen, quota rollback,
damaged-state retention, non-executable entry points, strict report/bounds checks,
runtime invalidation and lost/corrupt mailbox replies without replay. Headless
two-logical-node pinned-TLS fixture `request-drafts-rXjH4Z` passes without models;
fake-Ollama fixture `request-review-LGzXQc` verifies inferred review and receipt
lookup after a deliberately dropped save reply. Credential and shutdown
regressions pass (`node-credentials-91Y1Dm`, `job-shutdown-5y5Bxh`), as do model/job
and scheduling checks (`model-metadata-LYlSYh`, `scheduling-XU717q`); formatting,
syntax, diff and source backend/browser-boundary checks pass. These are isolated
local processes, not physical two-PC acceptance or real model reasoning.
Installed apps, permissions, models, installers and public update feeds are unchanged.

## Unreleased: one executor assignment per durable attempt (2026-10-10)

The journal now admits at most one executor assignment for a durable task
attempt, under its existing store lock. Identical duplicates, conflicting
executors/backends, stale attempts and no-longer-active jobs fail without
changing the checkpoint. A policy-permitted retry needs a new recorded attempt.
Current claimed batches still follow existing pause/stop semantics.

Durable model jobs select one provider per attempt rather than traversing a
fallback chain inside it. Model assignment records include the exact selected
node/backend/model ID. Existing records without a backend remain unknown;
history is neither guessed nor rewritten. Assignment happens before the remote
invocation; a journal error does not mark an unattempted backend unavailable.
Legacy non-job interactive chat retains its existing fallback behavior.
See [job command semantics](COMMANDS.md#added-in-v040a3-jobs-through-the-running-node).

This is coordinator journal integrity, not an execution grant, node-side durable
replay fencing, acknowledged remote stop, expiry or safe active-work migration.
Existing retry-safe policy remains in effect; a local attempt ending does not
prove remote work stopped. Those remaining stage 6 authorization boundaries
are still required before stable-release acceptance.

Validation: **268 workspace/all-target Rust tests pass in both feature modes**.
New tests race 24 assignment writers against one attempt, reject identical and
conflicting reassignments/stale attempts atomically, retain unknown legacy
backends, preserve selected backend after real database reopen without replay,
and prove one journaled model failure leaves the next provider unassigned and
available until a separately recorded attempt. Headless fake-Ollama fixture
`model-metadata-op6vDJ` confirms the backend/node/model assignment through the
real API and retains model/selection/job/pause/restart regressions; it is not
real inference. Shutdown recovery passes (`job-shutdown-YL3xTP`). Formatting,
syntax, diff and source backend/browser-boundary checks pass. No installed-node,
model download, permission, installer or public update-feed change.

## Unreleased: exact remote identity enforcement (2026-10-10)

A real gateway regression reproduced a legacy-key bypass in the unreleased
credential implementation: policy lookup used the supplied ID, but signature
verification then trimmed it. A whitespace alias of a protected/revoked ID could
therefore authenticate with the network key. The gateway now validates the exact
remote ID before policy lookup and verifies those same bytes without trimming.
Invalid claims do not reserve an identity, register providers or consume a replay
receipt. Replay keys are typed `(node ID, nonce)` pairs, not delimiter strings.

Remote IDs also cannot use the query wildcard or eef's internal `local` provider
alias. Provisioning/revocation, credential policy, TLS selector, invitation
pairing, node client, saved settings, first-run identity and peer registration
enforce the same rule. Existing valid IDs remain case-sensitive and unchanged;
display names/coordinator advertisements are separate. Invalid existing IDs are
not silently renamed or overwritten. See [migration boundaries](NODE-CREDENTIALS.md).

Validation: **264 workspace/all-target Rust tests pass in both feature modes**.
The gateway test failed on the old implementation with an actual `ok` reply for
a whitespace-protected ID, then passes after the fix. Coverage includes protected/
revoked aliases, Unicode boundary whitespace, reserved IDs, control characters,
unchanged replay/connection state after denial, delimiter-distinct nonce pairs,
both client auth modes, policy/provisioning atomic rejection, registration and
byte-identical startup rejection. This is identity hardening, not new execution
grants, remote cancellation acknowledgement, installer signing or stable-release
acceptance. Headless credential, scheduling, node-command and review regressions
pass (`node-credentials-GuOmhh`, `scheduling-X2kKqj`, `node-commands-bvleei`,
`request-review-UfPjE3`); formatting, diff and source backend/browser-boundary
checks pass. Installed nodes and public artifacts/feeds are unchanged.

## Unreleased: command-owned coordinator scheduling budgets (2026-10-10)

The local eef owner now has typed `scheduling show/limits/node/remove-node`
commands for non-model freshness and global/per-provider/exact-node concurrency
ceilings. Validated, atomic edits preserve latest unrelated configuration and
report saved/applied separation. The running registry uses immutable applied
policy; an explicit coordinator restart is required. Generic settings clients
cannot drop or replace this command-owned policy. Zero preserves compatibility
by removing an additional ceiling, not executor limits or local permissions.
See [command contract and bounds](COMMANDS.md#coordinator-scheduling-limits-unreleased-after-alpha6).

Global/exact-node budgets now retain reservations for removed/replaced providers
until the owned future ends. Retired futures remain observable; late release
cannot decrement a replacement. Read-only selection and atomic dispatch use
the same effective limits. Owner inspection bounds node/provider collections
and omits parameters, context, secrets and dedicated model inference providers.
CLI checks report identity, safety flags and the requested saved delta; corrupt
or lost replies do not cause retry or fallback. Runtime/schema/cross-site/extra
field checks reject unauthorized or ambiguous command mutations.

These are coordinator-local non-model future budgets, **not** physical resource
limits, remote cancellation acknowledgements or execution grants. Dedicated
model routing and direct owner diagnostics/recovery remain separate. This
supersedes the previous entry's pending owner scheduling-configuration item,
not the remaining planning/grant/runtime acceptance work.

Validation: **259 workspace/all-target Rust tests pass in both feature modes**.
New coverage includes concurrent aggregate admission, retained retired-future
accounting, executor-limit intersection, configurable freshness, strict policy
bounds, byte-identical no-op saves, CLI syntax and report confirmation. Headless
two-logical-node TLS fixture `scheduling-dunSG5` proves saved limits leave the old
runtime unchanged, restart applies them, full budgets block scheduling while
owner diagnostics remain available, finished requests release capacity, stale
generation/cross-site/extra fields fail, generic saves preserve limits, and a
corrupted persisted save is unconfirmed without replay. No model/job is created.
Credential, node-command, review, scoped-discovery and shutdown regressions also
pass (`node-credentials-HA0qhS`, `node-commands-XDYHnp`, `request-review-zcU9x2`,
`peer-discovery-pZKAqT`, `job-shutdown-pyAksO`); formatting, syntax, diff and source
backend/browser-boundary checks pass.
Physical two-PC acceptance is not established; installers, installed nodes,
models, feature permissions and release feeds are unchanged.

## Unreleased: atomic provider reservation and truthful freshness (2026-10-10)

Non-model dispatch now chooses its executor and increments coordinator in-flight
accounting under one registry lock. Owned reservations release on every local
exit, including cancellation, journal assignment failure and disconnected remote
requests. Explicit registration replacement, node removal and removed capabilities
retire old reservation IDs; late releases cannot decrement their replacement's
counter. In-place refresh preserves reservations for unchanged capabilities.
Locality/resource/health/priority selection remains shared with read-only lookup.

Stale non-model providers are excluded rather than merely ranked last. Gateway
registration/heartbeat snapshots carry coordinator-stamped receipt times; a
node cannot forge them and cached reconciliation cannot make old state fresh.
Known target/hardware constraints with incorrect types cannot silently widen
selection; unknown VRAM does not satisfy a positive minimum. Malformed constraint
containers are rejected before resource merging. Dispatch checks the selected
remote provider's parameter schema, and local adapters check their own schema,
not whichever provider happens to appear first in inventory.

These reservations bound **coordinator-local in-flight futures**, not physical
CPU/RAM, remotely continuing effects, execution grants or remote acknowledgements.
`max_concurrent: 0` still means no per-provider ceiling. Remote node admission
limits remain a separate service. Model inference uses its existing dedicated
route and has not gained these reservation/freshness guarantees. The structured
review adapter remains review-only; authoritative plan/grant issuance is pending.
Owner command-based coordinator scheduling-limit configuration is still pending;
the existing node request-limit commands are not a coordinator provider policy.
No new visual UI, installed-node change or release is implied.

Validation: 251 workspace/all-target Rust tests pass in both feature modes.
New tests hold 24 simultaneous callers against one slot, verify release after
cancellation/journal failure/offline dispatch, prevent late-release interference
after replacement/removal, preserve in-place refresh accounting, reject malformed
targets and prove cached reconciliation cannot renew receipt freshness. Existing
gateway snapshot tests reject forged timestamps while retaining sanitized state.
Headless integration evidence: `node-credentials-3mzw6W` validates real non-model
dispatch over TLS, malformed-target rejection and released counters;
`peer-discovery-jwkW2p` verifies stale-node exclusion with fresh-node dispatch and
direct owner diagnostics still available. Command/review/shutdown regressions
passed (`node-commands-rZeTiE`, `request-review-ORwzfX`, `job-shutdown-8vfCHe`).
Formatting, syntax, diff and source backend/browser-boundary checks pass. Test
fixtures contain only isolated logical nodes and do not establish physical
two-PC acceptance. No installed-node, model, permission or release-feed change.

## Unreleased: owner-pinned TLS credential transport (2026-10-10)

Independent credentials now require standard Rustls/Tokio Rustls TLS 1.3 around
the existing encrypted frames. First explicit provisioning creates a persistent
coordinator certificate/private key; schema-2 invitations contain only the public
certificate and exact-node secret. Nodes use only that owner-paired trust root and
additionally compare the verified leaf bytes. There is no public-root pool, TOFU,
insecure verifier, TLS 1.2, early data, resumption, silent certificate replacement
or credential downgrade. Existing ring dependencies are reused; rcgen generates
the self-signed identity within the workspace's Rust 1.88 requirement.

Coordinator restart/provisioning another node/node-key rotation preserve its TLS
identity. Status distinguishes `pinned_tls13` from `legacy_shared_key`; inspection
shows a public fingerprint and redacts node secrets and the coordinator private
key. Generic coordinator saves preserve the full latest credential/TLS policy;
remote node settings cannot replace trust. Selector/ClientHello and probe/auth
read-ahead bytes are retained, including coalesced and fragmented delivery. Gateway
shutdown owns incomplete TLS handshakes, not just authenticated sockets.

Earlier **unreleased** schema-1 credential builds require explicit owner rotation
and pairing again; raw credential frames are refused even with the correct key.
A policy without a TLS identity cannot accept credential sessions; local owner
controls remain available for provisioning/recovery. Legacy shared-key behavior
for other identities remains compatible until explicitly disabled. See
[migration and security boundaries](NODE-CREDENTIALS.md).

TLS record replay is rejected within/across sessions. This is not persisted
logical-command/attempt replay protection, execution grants, stale-leader fencing,
remote cancellation acknowledgement or an authorized peer data service. The TLS
certificate is not Windows installer code signing. Physical two-PC migration,
external security review and release acceptance remain pending.

Validation: **243 workspace/all-target Rust tests pass in both feature modes**.
Tests cover wrong/missing pins, wrong keys/IDs, schema-1 and raw-frame downgrade,
TLS 1.2/ALPN denial, malformed/bounded/mismatched certificate material, same/cross-
session ciphertext replay, 64 KiB fragmented streams, coalesced read-ahead and
partial-handshake shutdown. Headless public-command two-logical-node fixture
`node-credentials-AJUEB3` confirms persistent identity across restart and rotation,
disabled-legacy reconnect, deferred revocation, private-key redaction, preserved
permissions and no-model structured review. Existing command/review regressions
passed (`node-commands-y49XEl`, `request-review-gMrzWH`); formatting, syntax and
source backend/browser-boundary checks pass. Scoped discovery and job-shutdown
regressions also passed (`peer-discovery-VvHb02`, `job-shutdown-KsdcfP`). No installed node, model download,
permission, release feed, installer, signing or public artifact was changed.

## Unreleased: model-independent structured review adapter (2026-10-10)

`eefn requests review-proposal --file` sends a supplied structured proposal to
eef for review without consulting an interpreter. The strict bounded UTF-8
file contract preserves original text; CLI checks shape, the live node runtime
checks capabilities, and eef independently revalidates gateway-stamped context.
Both model-generated and supplied hints use the same confirmed review service.
The supplied adapter additionally compares its exact proposal in the final CLI
reply and labels `interpretation_source: supplied_proposal`.

This is an optional automation input adapter, not required for ordinary setup.
It never picks/downloads/loads a model, authorizes a capability, dispatches work
or persists a job. Files cannot supply origin, permissions, commands or grants.
Clarification questions are returned without guessing an answer. Restart invalidates
pending review; failed/lost/corrupted replies never trigger fallback or replay.
Interactive clarification/approval, authoritative planning and execution grants
remain unfinished. See [command contract](COMMANDS.md#supplied-structured-proposals-unreleased).

Validation: 236 workspace/all-target Rust tests pass in both feature modes.
Unit tests cover strict file/authority rejection, no-model review with inference
capacity occupied, trusted capability context, original text, confirmed replies
and no replay across runtime retirement. Headless two-logical-node integrations
confirm independent-key review with zero selected models, clarification output,
wrong-ID/capability/schema/cross-site denial and empty job journals. The rebuilt
existing review regression (`request-review-lJPtPR`) also verifies that a proxy
changing a supplied proposal's goal to another schema-valid value is rejected by
CLI without invoking a model or replaying. Formatting, syntax and source backend/
browser-boundary checks pass. No installed-node, permission, model, release-feed,
installer, signing or public artifact change; physical acceptance remains pending.
Latest combined credential/model-free review evidence: `node-credentials-KSWbSF`.

## Unreleased: independent exact-node credential foundation (2026-10-10)

Local-owner `eef credentials` commands now provision, inspect, rotate and revoke
an exact stable node identity and explicitly enable/disable legacy sign-in.
`eefn connection pair --code-file` applies a bounded private invitation through
the running node service, preserving ID, permissions, models and connection-enabled
preference while requesting an app restart. It accepts UTF-8/BOM and BOM-marked
UTF-16 redirected command output. No JSON configuration editing or browser is
needed for this workflow. The invitation is a reusable secret, not a one-time token.

The gateway selects one independently generated key using a bounded public
node-ID selector. Decrypted identity must match it. Wrong/unknown/revoked keys
cannot fall back, reserve identities or poison another identity's replay cache.
Provisioned/revoked IDs also cannot authenticate with the shared network key.
Revoked identities retain tombstones; replacing a credential requires explicit
rotation. Legacy compatibility remains the default for other identities until
the owner disables it. Saved changes are not immediate revocation: coordinator
restart is required to retire old sessions/apply keys. Local automatic pairing
cannot silently replace independently configured trust.

Status/config views redact credentials. Generic coordinator configuration saves
preserve the latest credential policy; remote node settings cannot rewrite its
trust or ID. Current-runtime command checks, existing local API request guards,
independent-key/size validation and atomic config edits apply. Authentication
timestamps reject extreme values without overflow. The existing replay cache is
bounded and duplicate attempts no longer refresh receipt lifetime. Bounded legacy
timestamp nonces from v0.3.2 remain compatible.

This reuses existing cryptography/framing. It does **not** establish session
message-replay fencing, forward secrecy, execution grants, acknowledged remote
cancellation, separately authorized peer data paths or cluster safety. See
[credential migration and limitations](NODE-CREDENTIALS.md). Physical two-PC
migration/rollback and reviewed issuer-session security remain required gates.

Validation: 233 workspace/all-target Rust tests pass with and without dashboard
features. Protocol tests cover independent keys, cross-identity and shared-key
impersonation denial, revoked/unknown IDs, explicit legacy denial, bidirectional
encrypted registration/control, shutdown cleanup, replay bounds and old nonces.
Private-file/config tests preserve owner policy and reject malformed/oversized
invitations. Command-based two-logical-node fixtures passed in default and
headless builds, including disabled-legacy reconnection, deferred revocation,
explicit rotation, protected config saves, private-code redaction and PowerShell
file encodings. These are isolated one-PC fixtures, not physical acceptance.
Existing node-command, scoped discovery, request-review and job-shutdown fixtures
also passed; no model download, installed-node migration, permission change,
release-feed change, installer/signing operation or publication was performed.

Latest headless command evidence: `node-credentials-SJw2Zc` and
`node-commands-Cjv77Z`. Earlier regression runs: `peer-discovery-zGryU9`,
`request-review-qyExIK` and `job-shutdown-FGZnrw`. Fixture paths are beneath
the ignored `.validation/` folder and contain test-only private credentials;
never publish those directories as diagnostics.

## Unreleased: reserved-capacity remote restart workflow (2026-10-10)

The bounded control pool initially protected raw status/restart requests, but
eef's restart command first requested full configuration and diagnostics through
work capacity. Updated nodes now include a versioned control snapshot in existing
status replies: approval state, stable node ID, current runtime ID and connection
state. eef uses reserved status for preflight and completion polling, avoiding
full-configuration retrieval over the network and work-slot dependence. The node
still rechecks owner approval when applying restart. Control slots are bounded;
confirmed rejection reports not-started, without retry or an uncertain execution
claim. Saturating all controls still prevents immediate restart.

Older same-ID status replies without the new schema retain read-only get/diagnostic
compatibility. Versioned malformed/mismatched replies, capacity rejections and
transport failures do not fall back or send restart. No permissions are enabled
by inspection, and interrupted inference is never automatically resubmitted.

Validation: 225 workspace/all-target Rust tests passed in both feature modes.
The rebuilt headless model/control fixture (`model-metadata-KXp27q`) holds the
only work slot, then verifies both denied and approved full restart commands.
Approval denial sends no restart; approval confirms the same stable node with a
new runtime ID, without replaying interrupted inference. Unit tests cover bounded
status projection, strict schema/identity/runtime validation, legacy inspection,
and confirmed preflight/restart capacity rejection without retry. Formatting,
diff, JavaScript syntax and browser-boundary checks passed. This uses isolated
one-PC processes and fake inference, not physical two-PC validation. No installed
node, model, permission, release-feed, installer or signing change.

## Unreleased: event-loss recovery and observer survival (2026-10-10)

A deterministic overload test evicted registration/disconnect events from the
gateway's 256-event channel and reproduced stale/missing scheduler entries.
The gateway now retains only each live session's latest sanitized registration
and metrics, with no request history or adapter bindings. eef reconciles providers,
models and node observations at listener start and after lag. State notifications
consult live snapshots so old disconnects cannot delete a newer session.
Normal heartbeats clone only metrics, without revalidating all advertised models.
Scheduler-owned counts/limits and local adapters survive refresh. Metrics-only
disconnected nodes are also removed. Recovery updates observations directly;
it does not replay lifecycle triggers or lost submissions into automation.

World and assistant observers previously exited permanently on broadcast lag.
They now keep consuming later events and expose dropped-event counters. World
observations conservatively retain `state_may_be_stale` after a gap; automatic
world-condition rules suspend while that flag is set. Explicit commands and
separate event/keyword rules remain available. This flag lasts for the world
runtime's lifetime; reconnect or node reconciliation cannot prove that missing
application/sensor/task observations were restored. No automatic work replay,
execution lease or full world-state reconstruction is claimed.

Validation: 222 workspace/all-target Rust tests passed with and without dashboard
support. Gateway-overload and world-observer regressions failed before their
fixes; the final gateway test verifies startup/lag reconciliation, live provider
and model recovery, metrics-only cleanup, local adapter/counter preservation,
observer repair without synthetic connection triggers, and no lost request replay.
Assistant tests verify resumed listening and suspension of stale world rules.
Sanitized snapshot tests cover latest state, independent copies and secret/binding
redaction. Formatting, diff, JavaScript syntax and browser-boundary checks passed.

Rebuilt API-only process fixtures passed request review (`request-review-Z8RKQG`),
local preview (`request-preview-TLS7o4`), node commands/diagnostics
(`node-commands-lFybtB`), shutdown/recovery (`job-shutdown-W21ICe`), scoped
two-logical-node discovery (`peer-discovery-G9JUZN`) and model/job/limits controls
(`model-metadata-SbnZB8`). These are isolated one-PC fixtures with fake inference,
not a physical two-PC acceptance run. No installed node, model, permission,
release-feed, installer or signing change.

One combined capacity-one model fixture (`model-metadata-Ukr9mW`) received an
unconfirmed multi-stage model-setting reply after reconnect. Capacity rejection
was previously classified as uncertain at this boundary. eef now preserves a
confirmed `NodeBusy`/`not_started:true` result as `node_busy`, with no automatic
mutation retry; missing confirmation remains uncertain. Tests cover rejection
both before and after preflight. The successful fixture verifies real saturated
preflight rejection without saving configuration, then restores the normal work
budget for unrelated model-control checks. A capacity slot remains occupied
through reply handling; receiving one reply does not guarantee immediate spare
capacity for another command.

## Unreleased: explicit node-to-coordinator request review (2026-10-10)

`eefn requests review` extends bounded local interpreter preview through the
existing authenticated node submission path. The gateway overwrites origin and
capability context using accepted registration snapshots; eef revalidates the
strict schema, bounds and hint membership. Both service and CLI confirm response
identity, original text and review-only flags. eef returns review/clarification
state without invoking its brain, planning, dispatching or writing a job.

Review is ephemeral, not a durable receipt or approval. It has no automatic
retry, default-model selection or chat fallback. The one-inference preview
budget is shared; restart invalidates waits. The configured external model may
continue computation after local cancellation. Local preview remains usable
with eef paused. Interactive clarification and independent execution grants
remain planned; a model's well-formed proposal is not proof of understanding.

Validation: strict-schema Rust tests and isolated headless request review
(`request-review-MriG3f`) and preview (`request-preview-kg5qj1`) fixtures passed.
Cases cover exact original text, gateway-stamped origin/area, clarification,
invalid authority fields, shared inference capacity, restart invalidation,
offline eef, lost/corrupted replies and missing older endpoints without fallback.
No jobs were created. Final combined verification is recorded above when complete.
These use fake inference on one PC, not physical two-PC validation. No installed
node, model, permission or release change.

## Unreleased: bounded node request admission (2026-10-09)

Incoming node requests previously spawned an unbounded number of execution
futures. A shared node-client budget now defaults to 16 work requests and two
separate control requests, configurable through validated `request_limits`.
Control capacity is limited to ping and node status/restart; restart approval and
all other normal permission checks remain in the executor. Excess work receives
`NodeBusy`/`not_started:true` without spawning an execution future. No backlog or
automatic node replay is added. Permits last through execution/reply handling and
are released on completion or cancellation, including connection teardown.

Diagnostics expose sanitized applied-limit snapshots and a busy-rejection counter.
Older configs receive defaults. Invalid owner/approved-remote saves must not replace
valid saved configuration. These are network request-future limits, not limits on
CPU/RAM, local API actions, background downloads or effects surviving cancellation.
The roadmap's full workload runtime and independent execution grants remain planned.

`eefn connection limits` inspects or saves work/control values through the shared
node command service, without JSON editing, a browser, a second runtime or an
automatic restart. Atomic partial updates preserve unrelated configuration and
no-ops do not rewrite it. Reports distinguish saved from applied limits.

Validation: 212 workspace/all-target Rust tests passed in both feature modes.
Rebuilt headless processes passed the model/job/limits command fixture
(`model-metadata-Z2dWdz`): invalid saves leave configuration unchanged, partial
updates preserve other fields, saved/applied values differ until restart, and
setting limits does not restart the runtime. Saturated work rejects without
starting inference while ping/status and permission-checked restart remain
responsive. These are isolated local fixtures with fake inference, not physical
two-PC validation. No installed-node, model, permission or release change.

## Unreleased: saturated reply queues fail promptly (2026-10-09)

A regression reproduced `send_to_node` waiting indefinitely behind a full
outbound queue. Besides job replies, the shared coordinator event listener uses
this path to reject excess submissions; one blocked node could therefore stall
other registration/heartbeat/disconnect processing. Reply admission now uses the
existing bounded queue without waiting, reports queue-full separately from an
offline node, and never schedules rejected replies for later delivery. Ordinary
remote invocation retains its existing bounded send/reply deadline.

Queue admission is not a delivery acknowledgement. A missing job reply still
requires inspection; already-accepted work is not rolled back or replayed.
Validation: 207 workspace/all-target Rust tests passed with and without dashboard
support. The queue-saturation regression failed before the fix; it now verifies
prompt rejection, no late delivery, recovery after capacity frees, and separate
offline handling. The full 12-test gateway group passed 20 consecutive standalone
runs (240 test executions). Additional admission tests cover corrupt retained
history and 20 rounds of receipt creation racing shutdown, without orphan jobs.

Rebuilt headless processes passed node commands (`node-commands-PtQaP9`), job
shutdown/recovery (`job-shutdown-iAr9JH`), model/job controls including receipt
reuse (`model-metadata-C7NolE`) and two-logical-node scoped discovery
(`peer-discovery-iKmjK8`). These use isolated local fixtures and fake inference,
not a physical two-PC run. Formatting, JavaScript syntax, diff and backend/browser
dependency checks passed. No installed-node, model, permission or release-feed
change; no installer/signature or stable-0.4.0 readiness claim.

## Unreleased: gateway session shutdown ownership (2026-10-06)

New protocol regressions reproduced Stop returning with an authenticated session's
identity lease still reserved, and a probed connection still waiting for auth.
The listener previously spawned detached handlers and each handler spawned a
detached socket writer. Clearing the connection map did not retire those tasks.

The gateway now owns a reaped session task set. Stop signals its listener, drains
handlers including unfinished authentication, releases their socket halves and
identity leases, publishes disconnects for remaining live records and fails
pending calls before allowing a new generation. Read and write futures share the
handler lifetime. An interrupted Stop retains its handle/cleanup state so another
Stop can finish it; Start rejects that incomplete shutdown instead of overlapping
generations. This stops local transport, not already-dispatched remote effects.

Validation: 204 Rust tests passed in both feature modes at the gateway checkpoint;
later admission race/corruption tests raised this to 206. Protocol regressions
cover same-ID reconnection, pending replies, incomplete authentication and
cancelled Stop cleanup. The two lifecycle regressions failed before the fix.
Rebuilt headless CLI (`node-commands-0BNwrq`), shutdown/recovery
(`job-shutdown-P0g8tj`), model/job controls (`model-metadata-WBv0aW`) and two-logical-
node discovery (`peer-discovery-Wjc9Bq`) passed. All are isolated local fixtures,
not physical two-PC validation. No installed node or release artifact changed.

## Unreleased: retained-history creation deduplication (2026-10-06)

Node-origin `jobs.create` now atomically checks the authenticated origin/receipt
against retained journal records before insertion. Identical normalized input
returns the original job snapshot and `admission.reused:true`, without another
runner, history mutation or implicit resume. Changed input and ambiguous legacy
receipts fail closed. Original area context is retained across node moves; a
different origin cannot collide with or read another node's receipt.

The existing journal and admission gate are reused, with no second job framework,
schema migration, permanent tombstone collection or automatic retry. Protection
survives coordinator restart only while history remains. Removing that history,
switching databases or using older coordinators ends the guarantee. Owner-local
creation and non-creation controls retain their existing semantics. This is not
an execution grant, a remote stop acknowledgement or exactly-once execution.

Validation: 201 Rust tests passed in both dashboard/default and headless feature
configurations at this checkpoint. Tests cover 32 simultaneous identical creates,
one executor call, changed-input rejection, distinct owners, immutable origin area,
reopen with uncertain work and no implicit dispatch, ambiguous legacy receipts,
quota exhaustion, history removal and shutdown. Isolated headless protocol tests
passed (`model-metadata-N0nlSE`), including concurrent repeated receipts while
inference is held and reuse after completion/cancellation. The backend is a fake
Ollama HTTP fixture, not real inference or a physical two-PC test. Shutdown/recovery
also passed (`job-shutdown-dpq8CY`). Installed nodes and release feeds are unchanged.

## Unreleased: connection-stage diagnostics (2026-10-06)

The coordinator's existing CLI/API diagnostic report now distinguishes
authenticated connections, gateway-accepted registrations and registrations
still pending. The three counts use one live connection snapshot, never the
historical route map. Remote provider and healthy-provider counts are taken
separately from the scheduler registry, excluding local adapters. No node names,
addresses, paths, capabilities, permissions or model details are added to reports.

The report explicitly warns that these separate snapshots are not an execution
readiness guarantee. Registration precedes scheduler processing; a registered
node can advertise no capabilities/models; health does not reserve capacity or
check permissions. This makes the reconnect race found on September 27 visible
without changing job admission, adding retries or requiring dashboard code.

Validation: 197 Rust workspace/all-target tests passed both with and without
dashboard support. New regressions cover the encrypted authentication/register/
disconnect lifecycle, invalid and repeated registration, empty capability
advertisements, historical-route exclusion, gateway stop and remote-vs-local
provider counts (including unhealthy and at-capacity providers).

Rebuilt headless binaries passed command/API integration with no nodes and with
a model-free registered node (`node-commands-tPLxCI`), including redaction checks.
The shutdown/recovery regression also passed (`job-shutdown-2Qi0hd`). Formatting,
JavaScript syntax, diff and backend/browser dependency checks passed. These are
isolated local-process checks, not physical two-PC validation. This is unreleased
source work, with no installed-node, permission or update-feed change.

## Unreleased: Stop and runner-retirement coordination (2026-09-27)

A concurrent regression reproduced a Stop request leaving a job in `stopping`
after its last runner exited. Stop previously sampled runner presence separately
from saving its state, while runner cleanup checkpointed interruption separately
from removing that runner. Either gap could leave nobody to settle the request.

Stop's presence check/checkpoint and runner cleanup/removal now use the existing
admission gate, consistently locking runner state before the journal. No remote
call or await is performed under this gate. Stop before execution starts still
prevents dispatch; already-claimed work may finish, with its results retained and
dependent steps cancelled. An uncertain runner exit remains `interrupted` for
review, not a promise of confirmed remote cancellation. Repeating Stop on finished
history remains an error without rewriting the saved result.

This builds on the unreleased shutdown-admission fix below. It adds no execution
lease, remote cancellation, schema/wire change or media feature. No installed
node, release, permission, model or update feed is changed.

Validation: 194 Rust workspace/all-target tests passed with and without dashboard
support. The new race regression failed before the fix and then passed 20
consecutive standalone runs (512 raced retirements per run). Additional tests
verify Stop before a resumed runner's first poll, retention of a finished claimed
step, cancellation of its dependents, and unchanged history after a rejected
second Stop. Formatting and backend/browser boundary checks passed.

The first local-process shutdown run (`job-shutdown-zBtmmz`) exposed a separate
fixture readiness gap: its new job failed with no HTTP provider available after
socket reconnection. Authentication is counted before registration reaches the
scheduler. The harness now waits for the exact healthy HTTP provider before
submitting new work, records readiness, and saves terminal failures immediately
instead of waiting for a success-only timeout. It never retries a failed job.
Three corrected runs passed (`job-shutdown-aszVTz`, `job-shutdown-zFa6UY`,
`job-shutdown-6p7EqW`); each observed socket reconnection before provider readiness.

Rebuilt headless node commands (`node-commands-Dw037G`) and model/job controls
(`model-metadata-B2xIky`) passed. Model tests use a fake Ollama backend, not real
inference. JavaScript syntax, diff and documentation-link checks passed. No new
installer, physical two-PC deployment or remote-stop guarantee is claimed.

## Unreleased: shutdown-safe job admission (2026-09-26)

Backend development resumed after the documentation-only pause. A regression
against the unchanged alpha.6 engine reproduced a rejected enqueue leaving a
new pending job in the journal: persistence happened before the shutdown check.
New-job persistence, resume checkpointing and runner registration now share a
single admission/closing gate. Shutdown closes that gate before notifying and
draining runners, including jobs not yet polled. Failed admission creates no
runner guard, and missing-executor rejection saves no new job on either path.

This is in-process coordination, not durable command deduplication, remote
execution leases, remote cancellation or exactly-once effects. No schema/wire
change, model download, installed-node change or release is included. The prior
presence/media design remains planned; no UI feature work was resumed.

Validation: 191 Rust workspace/all-target tests passed with and without dashboard
support. Six new cases cover rejected enqueue/run admission, missing executors,
unchanged rejected-resume checkpoints, shutdown before first poll, concurrent
submission/shutdown, and failed quota admission followed by a successful retry.
The concurrent test also passed 30 consecutive standalone runs. The original
rejected-enqueue regression failed against the unchanged engine before the fix.

Rebuilt headless binaries passed local-process shutdown/recovery
(`job-shutdown-vXIWhf`), node commands (`node-commands-frrGFw`), and model/job
protocol regression (`model-metadata-MzTiFh`). The latter uses a fake Ollama
backend, not real model inference. Formatting, diff, documentation-link and
backend/browser boundary checks passed. No physical two-PC deployment or new
installer validation is claimed for this unreleased increment.

## 2026-09-22 documentation-only direction: presence and media

Recorded the owner's [presence and supervised media requirements](PRESENCE-AND-MEDIA.md):
fixed virtual audio input/output, user-preferred microphone/TTS mixing and output
routing, optional assistant participation, reusable lightweight presence for
welcoming/locating/handoff, and eef-approved peer or coordinator-relayed sessions.
The design includes concurrent resource use, bounded bandwidth, local sensing,
authorization expiry and explicit privacy/automation preferences.

All remain planned. Development was paused at that checkpoint; no runtime code,
installed node, configuration, permission, release, model or update feed changes
accompanied that documentation. Alpha.6's actual validation remains recorded below.

## v0.4.0a6 release checkpoint

Alpha.6 packages the shutdown-order and command-response fixes documented below.
Those checkpoints describe their original pre-release validation, not alpha.6
availability. See [release notes](RELEASE-0.4.0a6.md) for final artifact and live
deployment evidence. Automatic-update feeds remain paused; no self-development
agent, permission expansion or model installation is introduced.

The alpha.6 optimized regressions and both installer validation suites passed.
The local coordinator is upgraded with configuration, database and startup choice
preserved. The physical two-PC in-flight interruption test now passes against an
existing alpha.5 node: interrupted checkpoint, unsafe-resume refusal, no observed
replay, and no late-response state change. The historical pre-release notes below
are retained as the validation sequence, not the current deployment state.

The release is published as a prerelease with two hash-verified installer assets.
The physical node was then updated from alpha.5 to alpha.6 through one exact-
artifact CLI request and a separate approved restart. Its staged binary passed
an on-node Defender scan, stable identity/configuration/permissions were preserved,
and all five version-matched probes passed. Both live automatic feeds remain
paused. This validates a successful explicit update, not crash-safe update
receipts, rollback or model workloads.
The physical interruption and durable-job persistence regressions also passed
again with both roles on alpha.6; test-owned history was saved and then removed.

## Post-alpha.5 interrupted-job shutdown ordering

Live two-PC tests on installed alpha.5 verified successful and failed remote
read jobs, bounded safe retries, subsequent healthy work, and persistence of
full stored job results across coordinator restart without redispatch.

A separate in-flight process test exposed a shutdown race: the gateway closed
before the job engine checkpointed interruption, so its synthetic "node gateway
stopped" response could mark an uncertain remote action as failed. The action
was not retried, but its state was misleading. Shutdown now interrupts and
drains job runners before stopping the gateway. This does not cancel remote
effects or establish exactly-once execution.

`tools/test-job-shutdown.mjs` reproduces the problem with the published alpha.5
binaries using an isolated held HTTP request, without shell commands or personal
settings. The rebuilt headless source passes interruption, unsafe-resume refusal,
no replay, late-response isolation and subsequent healthy-work checks. The
installed alpha.5 applications and published installers are unchanged; the fix
requires a future build. Private live-test records remain outside the repository.

Validation: 185 Rust tests passed with and without dashboard support. The new
process regression failed against the published alpha.5 binaries and passed
four consecutive times against rebuilt headless binaries. Existing node-command
and explicit-update suites, formatting and backend/browser boundary checks passed.
Live test histories were removed only after their evidence was saved; the real
network remains on alpha.5 with no active test jobs or changed permissions.

## Post-alpha.5 command compatibility diagnostics

The physical update test found an empty HTTP 404 when a new restart CLI contacts
an older coordinator without that endpoint. The CLI now explains the possible
coordinator-version mismatch instead of exposing a JSON EOF error. Malformed
responses include HTTP status and unconfirmed-outcome guidance. No fallback,
retry, permission change or new command endpoint is introduced. This source
change is not in the already-published alpha.5 installers.

Validation: 185 Rust tests passed with and without dashboard support, plus
formatting and backend/browser boundary checks. A rebuilt headless CLI issued a
read-only model-list request to the real older coordinator and reported the
actionable HTTP 404 error with exit status 1, without fallback or retry.

## v0.4.0a5 release checkpoint

Alpha.5 includes the explicit-update correction below and a paused-feed response
that contains no artifact. Both public feeds are withdrawn while all releases
are prereleases. New clients report `feed_paused`; older clients fail closed.
See [release notes](RELEASE-0.4.0a5.md) for build and deployment evidence.
The following explicit-update checkpoint describes source validation before
alpha.5 packaging; its historical "unreleased" label is no longer its availability.

## Unreleased explicit remote update correction

- `eef node update` selects an exact version/HTTPS artifact/hash/size, with
  per-request prerelease consent. The distinct authenticated node action honors
  remote-update approval, checks current owner revocation again before activation,
  preserves stable-only automatic feeds and does not need process/filesystem grants.
- A shared installation lock prevents concurrent explicit/feed installs; newer
  pending selections are preserved. Bundle product/version and artifact integrity
  are verified. `eef node update-status` reads the actual installed selector.
  Restart remains a separate approved command. No command or automatic fallback
  can silently opt old nodes into prereleases.
- The fix is not inside published alpha.4. No published installer, installed
  node, stable manifest or teacher-submission repository is changed by this source
  increment. See [command and recovery limits](COMMANDS.md#explicit-remote-updates).
- Validation checkpoint 2026-09-20: all 183 Rust tests passed with and without
  dashboard support. Tests cover strict one-shot consent, URL/hash/size validation,
  downgrade/pending selection refusal, installation locking, corrupt selectors,
  artifact integrity, product/version matching, activation-time revocation and
  unchanged configuration. Stable-feed tests still reject prereleases even when
  a manifest includes opt-in fields. Payload fixtures are never executed.
- `explicit-updates-fx10vh` passed real local command/transport denial and
  permission revocation with headless binaries; mock coordinator replies cover
  exact confirmation, lost replies, older nodes and no replay/fallback. No real
  release download or installation was performed by this process suite.
  `node-commands-YnBFtD`, formatting, JavaScript syntax and backend/browser
  dependency checks passed. An earlier dashboard-enabled command run also passed
  (`explicit-updates-B2o0VA`).

## v0.4.0a4 release checkpoint

The following development checkpoints through owner-selected request preview
are included in v0.4.0a4. Their historical "unreleased" labels describe their
original validation dates, not alpha.4 availability. See the
[release notes](RELEASE-0.4.0a4.md) for packaging and deployment evidence.
No default interpreter is approved and preview never dispatches work.

## Unreleased owner-selected request preview

- `eefn requests preview --text TEXT --json` now uses exactly one applied model
  with `llm.infer` and the explicit `request_interpreter` role. It uses the shared
  strict proposal contract, retains original input, requires reported completion,
  and always reports no dispatch/no execution authority. No job, permission,
  default model, download or coordinator submission is created.
- The service has one-preview capacity, a 20-second deadline and a 512-token
  output limit. A weak runtime binding is invalidated on node restart so old
  results cannot become current proposals. Missing/ambiguous roles, invalid or
  partial results and unavailable backends fail without fallback. CLI discovery,
  target/correlation checks, origin guard and no-replay behavior work without UI
  or an eef connection. External providers may continue compute after disconnect.
- Validation checkpoint 2026-09-20: 178 Rust tests passed with and without
  dashboard support. `request-preview-nFGNN7` passed paused-node CLI preview,
  original text retention, invalid/incomplete rejection, role checks, exact target,
  origin guard, busy admission, timeout/capacity release, restart invalidation,
  lost-reply/no-retry and old-endpoint/no-fallback checks. `model-startup-8ieqHk`
  additionally passed llama.cpp preview and model lifecycle regressions.
  `model-metadata-Qv24TM` and `model-downloads-Fy8QLw` passed existing model/job,
  response-boundary, approval and transfer regressions. All process backends were
  synthetic, not a real interpreter quality or physical two-PC acceptance claim.
- Automatic chat interpretation, interactive clarification/approval, eef context
  validation and execution grants remain planned. No release, installed node or
  teacher-submission snapshot changed. See [usage](COMMANDS.md#request-preview-development)
  and [contract limits](INTERPRETATION.md).

## Unreleased bounded inference response handling

- Ollama and llama.cpp now share bounded chat normalization: 4 MiB backend JSON
  limit for declared and chunked bodies, rejection of missing/non-text completions
  and provider errors, plus additive `finish_reason` / `completion_complete`
  metadata. Missing or unknown completion evidence stays unknown. A valid result
  never grants tool execution and requests are not automatically retried.
- Validation on 2026-09-19: 176 Rust tests passed with and without dashboard
  support. `model-startup-uO7sIk` checked completed/partial/missing llama.cpp fixture
  responses over the real node connection along with startup/crash regressions.
  `model-metadata-sn1HSi` checked complete/partial/unknown Ollama fixture responses,
  missing content, declared/chunked overflow, stalled-body timeout with no replay,
  and existing model/job/approval behavior. `model-downloads-tW5Y1e` passed transfer
  regressions. Source boundary, formatting and diff checks passed.
- Fake backend acceptance only for this increment. No interpreter was enabled,
  no additional model weights were fetched, and no installed node or release was
  changed. See [response contract](NODE_MODELS.md#inference-response-bounds-development).

## Unreleased interpretation contract foundation

- Added a shared typed Rust proposal parser/prompt. Original input is preserved;
  version/type/byte/collection limits, mandatory nullable fields, duplicates,
  unknown fields, capability context and clarification consistency are checked.
  Every accepted proposal remains untrusted and requires review or clarification;
  it cannot provide execution authority, origin identity or target/grant fields.
- This is not integrated into chat, command submission, eef planning or live
  interpretation. No model role/default or automatic actions were enabled. The
  test-only stdin example is not packaged; the CPU harness's `contract` profile
  uses that native parser rather than duplicating validation in JavaScript.
- Validation on 2026-09-19: 173 Rust tests passed with and without dashboard
  support. Process suites passed in `model-startup-BRHv2I`,
  `model-downloads-YMYajE` and `model-metadata-ITt7MW`. Real CPU contract evaluation
  in `model-benchmark-gmKt3L` completed: 6/12 outputs were structurally accepted,
  0/12 matched both expected intent and clarification. All accepted reports
  retained original text and `execution_authorized: false`. The candidate remains
  unapproved; schema validation is not semantic accuracy or a safety proof.
- See [contract and remaining integration](INTERPRETATION.md) and
  [candidate evaluation](MODEL-CANDIDATE-EVALUATION.md). No additional weights
  were downloaded for this increment; installed nodes and teacher snapshot stayed
  unchanged.

## Unreleased lightweight-model CPU evaluation

- Added an opt-in bounded CPU benchmark that verifies an existing catalog
  artifact and runs fixed synthetic classification inputs without executing
  actions or changing node configuration. It records runtime identity, startup,
  Windows peak working set, latency and strict output-schema/expected-intent counts.
- On 2026-09-19 the pinned 491,400,032-byte candidate was downloaded once into
  ignored `.validation/model-artifacts/` and its SHA-256 verified. Real CPU runs
  completed in `model-benchmark-MYTDGw` and `model-benchmark-5uqQZo`: baseline
  4/12 expected classifications, detailed prompt 9/12. No default was approved.
  See [method, evidence, upstream license references and limits](MODEL-CANDIDATE-EVALUATION.md).
- This is one-PC runtime feasibility, not physical two-PC acceptance or a
  security evaluation. Installed nodes, stable update feeds and teacher snapshot
  remain unchanged. The reusable development model cache uses about 469 MiB.

## Unreleased post-startup model process monitoring

- A runtime-scoped monitor checks the owned GGUF group once per second after
  readiness. An observed exit, missing owned process or process-status error
  withdraws group availability and stops remaining owned model children. Node
  commands remain available; saved selections are retained and retry requires
  explicit restart. No work is replayed and no automatic respawn is performed.
- Existing authenticated registration refresh propagates the error without an
  intentional reconnect. Local model/capability status also updates with the
  connection paused or unreachable. Runtime exits are not startup issue codes.
  Detection and propagation are not instantaneous; ongoing HTTP health, hangs,
  successful inference, per-slot recovery and resource usage remain unmeasured.
- Validation on 2026-09-19: 167 Rust workspace/all-target tests passed with and
  without dashboard support. `.validation/model-startup-c2Vj4K` killed a ready
  fixture child and verified unavailable/error metadata, surviving-sibling
  cleanup, command availability, unchanged connection/runtime identity, explicit
  restart recovery and paused-connection failure reporting. Existing loading
  and restart-cleanup checks also passed. `.validation/model-downloads-ltpT2Z`
  and `.validation/model-metadata-QbhXFk` passed transfer/receipt/approval and
  model/job regressions. The backend/browser boundary check and formatting passed.
- These are isolated fake-backend process tests, not real inference or physical
  two-PC acceptance. No model weights, release, installed node, stable update
  policy or teacher-submission snapshot was changed.

## Unreleased model install preflight

- `eefn models install-plan --model ID` inspects the provider, source/license
  metadata, versioned GGUF artifact contract, local disk snapshot, cache candidate
  and active-download state without fetching weights or changing node state.
- Installation uses the same artifact validator before admitting a transfer.
  Invalid/ambiguous catalog entries and known disk failures leave prior receipts
  untouched. Cache reuse checks exact size as well as digest. Existing remote
  approval/configuration admission checks and transfer-time limits remain in force.
- Explicit llama.cpp selection no longer contacts Ollama to decide its backend.
  Ollama plans do not mislabel GGUF size/hash as provider metadata. License review,
  runtime compatibility and default-model/bootstrap policy remain unverified or
  planned; no model artifact, installed node or release was changed.
- Validation on 2026-09-13: 165 Rust tests passed with and without dashboard support,
  including unsafe/incomplete artifact metadata, insufficient/unknown space,
  cache size/digest semantics, duplicate catalog IDs and preservation of prior
  receipts after failed admission. Isolated `model-downloads-LaQNkt` verified
  read-only CLI preflight, provider-specific unknowns, active-transfer blocking,
  no Ollama request for explicit GGUF, and rejection after a catalog change.
  `model-metadata-7fbTQb` and `model-startup-0rIH0b` passed the existing model/job,
  approval, receipt and startup regressions. Evidence is under `.validation/`;
  fake backends only, no real inference or physical multi-node acceptance.

## Unreleased command-based model installation

- `eefn models installed`, `inspect`, `install`, `download-status` and
  `cancel-download` use a typed local command service backed by the existing model
  installer. They need a running node but no browser, eef connection or model.
- CLI install attempts carry a pre-send UUID. Lost replies remain unknown and
  are never automatically replayed. Exact-ID status/cancellation cannot target
  a newer transfer; the currently retained ID cannot be admitted twice.
  Only the latest in-memory transfer is retained, not a durable receipt ledger.
- Selection commands remain compatible. Installation does not select/load a
  model, enable permissions or restart the node. No default model, bootstrap
  policy, UI changes, release or physical-node deployment is included here.
- Validation on 2026-09-13: 161 Rust tests passed with and without dashboard support.
  Isolated `.validation/model-downloads-lkTc15` passed installed-model inspection,
  explicit admission, progress after CLI exit, exact-ID cancellation, one lost
  reply recovered by receipt, refusal of duplicate/stale IDs and no legacy API
  fallback. `.validation/model-metadata-Cq58tM` and `model-startup-vW9fZA` passed
  the existing model/job/approval and nonblocking-startup regressions. Fake local
  backends only, no real model downloads/inference or physical two-PC claim.
  Validation disabled debug symbols and incremental compilation to limit disk
  growth; no installed application, default update feed or global Git identity
  was changed.

## Unreleased nonblocking local model startup

- GGUF group startup no longer holds up node registration, heartbeats, jobs or
  restart commands. A scoped loader is cancelled with the runtime and cleans up
  partially started children. Startup failure retains owner selections.
- Loading/error/unloaded groups remain visible with unavailable metadata; both
  capability advertisement and direct inference refuse non-ready groups.
  Readiness refreshes the existing authenticated registration without reconnect.
  eef preserves unchanged capability in-flight counts, limits and measured load
  atomically while replacing the advertised capability snapshot.
- No default model, interpreter, inference weights, peer transport, UI changes,
  installer changes or physical-node deployment are included in this increment.
  Group readiness is not ongoing health monitoring or per-slot lifecycle control.
- Validation on 2026-09-13: 157 Rust workspace tests passed, including the
  dashboard-free build and duplicate-capability refresh/accounting regression.
  The initial default-feature pass also passed all 157 tests. Final API-only
  process fixtures passed in `.validation/model-startup-Rt9wAe` and
  `.validation/model-metadata-2tkVvQ`: registration/commands while health is gated,
  restart cleanup of loading and ready children, readiness refresh without a
  reconnect, paused-connection loading/readiness, invalid/missing optional runtime
  isolation, job/receipt recovery and approval checks. Fake backends only, not
  physical two-PC inference. Source boundary, formatting and diff checks passed.

## v0.4.0a3 release preparation

This opt-in alpha packages the backend checkpoints below. Stable update feeds
remain unchanged. Both roles now reject prerelease feed updates at check and
installation time; a changed manifest cannot bypass the installation guard.
See [release scope and limits](RELEASE-0.4.0a3.md).

## Unreleased optional runtime startup isolation

- Failed llama.cpp startup now cleans up the local model group and continues
  node registration without advertising that group. Missing Python or failed
  plugin inspection withholds affected capabilities rather than disabling the
  core connection. Owner settings remain unchanged; no silent model substitution.
- Status and diagnostics expose bounded `startup_issues` codes, without raw
  exception text or paths. This is a startup snapshot, not continuous health.
  Nonblocking model loading and individual slot recovery remain future work.
- All 153 Rust tests passed both with and without dashboard features on
  2026-09-13. Isolated `.validation/model-metadata-rIcvW6` verified connected job
  commands and system ping despite missing model/Python runtimes, plus approved
  remote restart and recovery. It also passed receipt-loss and authorization
  revocation checks. No physical model/hardware test or deployment is implied.
- Command/discovery, first-run and browser-copy regressions passed:
  `.validation/node-commands-oRA9UM`, `.validation/peer-discovery-UfZBLg`,
  `.validation/first-run-Zbjo2h`. No model download or installed-node change.

## Unreleased job receipt recovery

- The node CLI generates an operation receipt before sending. Updated eef stores
  it in the authenticated job origin context while keeping transport reply IDs
  independent. `eefn jobs find --operation-id UUID` searches only that origin's
  retained creation history, filtering before the bounded result page.
- Lookup does not replay work or deduplicate submissions; an empty match is not
  proof that an uncertain request was never accepted. It is not a control-command
  receipt ledger. See [command recovery semantics](COMMANDS.md).
- All 152 Rust tests passed on 2026-09-13, including persistence/reopen, filtering
  beyond the first 100 jobs, origin scoping and independently correlated replies.
  Isolated `.validation/model-metadata-bnagjD` deliberately dropped the local
  creation reply, verified exactly one submission and recovered the saved job
  using the CLI receipt. It also passed the earlier model/auth/job/restart checks.
- A read-only installed-coordinator check still showed two connected nodes,
  two registered models and no pending restart. Those v0.4.0a2 installations were
  not updated; new-code execution used a fake backend, not physical inference.

## Unreleased remote authorization race fixes

- Legacy remote configuration writes now read, authorize and save under the
  same lock as local commands. They preserve concurrent owner changes and
  cannot restore revoked management approval. Denied writes remain proposals.
- Remote model installs recheck approval at download admission after backend
  inspection, and reject changed model configuration. Approval revocation does
  not retroactively cancel already admitted work; explicit cancellation remains
  available. No new model source or automatic download was added.
- All 150 Rust tests passed on 2026-09-13. The isolated process regression
  `.validation/model-metadata-E9N5Nq` revoked permission during fake backend
  discovery and verified that no pull started, then checked denied remote saves.
  No model weights, installed apps, physical node settings or releases changed.

## Unreleased backend/browser separation checkpoint

- Browser assets are optional in both crates; both executables support `--no-ui`.
  Node HTTP routes moved to `api.rs`, with core status/configuration, connection,
  proposal, startup and update operations owned by `NodeService`. Browser files
  contain presentation routes/native picker only. A source dependency guard
  checks that runtime modules do not import the browser/HTTP adapters.
- Added `eefn connection show/pause/resume/pair-local`. Pausing the outgoing eef
  connection does not disable the local command API. Connection config edits
  serialize with model edits, preserving unrelated saved settings.
- Saved `dashboard.ui_enabled` / `web.ui_enabled` preferences hide just the
  browser, without changing legacy listener enablement. The node adapter can
  change its browser gate without rebinding its command listener. CLI `--no-ui`
  remains an override; no-dashboard builds cannot enable browser assets.
- 148 default-feature Rust tests passed on 2026-09-12, including browser-gate
  and configuration validation. Saved-preference integration passed in
  `.validation/model-metadata-S3J9GL`: both roles' commands worked with UI hidden,
  node UI enable/disable preserved the command endpoint, and connection controls,
  models, jobs and restarts passed against an isolated fake HTTP backend.
- The earlier no-dashboard build passed 146 Rust tests and process integration
  (`.validation/model-metadata-2i2Vce`); all 148 tests also passed without dashboard
  features on 2026-09-13 after the saved-preference follow-up. This is not real inference or physical
  two-PC acceptance. No installed app, model, release feed or signing status was
  changed. See [boundary and remaining scope](BACKEND-BOUNDARY.md).
- Follow-up command/discovery, first-run/job and browser-copy regressions passed
  on 2026-09-13 (`.validation/node-commands-6qd4MR`,
  `.validation/peer-discovery-yOxtQ3`, `.validation/first-run-RPsvjj`).

## Unreleased node-origin job commands

- Added `eefn jobs list/get/output/pause/resume/stop/remove/generate-text` and
  guarded typed `/api/commands/jobs`. The runtime service uses the running node's
  existing submission connection and actual API discovery; no second node,
  browser controller, local LM or remote-management permission is required.
- eef preserves authenticated origin ownership and existing durable lifecycle
  rules. Creation acknowledges a job, not completed work; pause/stop report
  intermediate states. Commands distinguish known-not-sent from rejected or
  uncertain mutations and never automatically resubmit after a lost reply.
- Explicit output inspection returns bounded text-model content only, while
  ordinary status remains redacted. It uses the same origin check as controls;
  it does not export file contents, media, parameters or another origin's results.
- 144 Rust tests passed on 2026-09-12. Isolated integration evidence:
  `.validation/model-metadata-YCa5L1` verified origin scoping, text output,
  pause/resume without repeated execution, stop and finished-history removal,
  alongside remote model selection and restart tests. The backend was a fake
  local HTTP service, not real inference or a physical two-PC test.
- Command and discovery regressions passed (`.validation/node-commands-9NIgvh`,
  `.validation/peer-discovery-ltgV03`), as did first-run/job persistence and
  browser-copy regressions (`.validation/first-run-cZdAMC`). No installed app, release artifact or
  model was changed or downloaded. UI development remains paused.

## Unreleased coordinator-to-node model commands

- eef now exposes `node models` using the same typed model-selection operations
  and CLI adapter as eefn. Mutations require node-local management approval,
  rechecked under the config lock. Inspection remains read-only. No implicit
  downloads, loads, restarts or legacy full-config save fallback.
- Requests are sent once; uncertain replies are explicitly unconfirmed. Remote
  GGUF/projector paths are validated on the target node, not the coordinator.
- 140 Rust tests passed on 2026-09-12. Isolated integration evidence:
  `.validation/model-metadata-FyzHyP`; old-node refusal/compatibility:
  `.validation/model-metadata-r6gwng`. Command, discovery, first-run/job and
  browser-copy regressions passed (`.validation/node-commands-gHb7T0`,
  `.validation/peer-discovery-lez654`, `.validation/first-run-6iYR9q`).
- A read-only check of the installed coordinator still reported two connected
  nodes and no pending restart. These installed v0.4.0a2 apps were not changed;
  the new feature tests used isolated processes and a fake backend, not real
  inference. No release or automatic telemetry upload was performed.

## Unreleased explicit model-role routing checkpoint

- Added bounded, read-only `eef models route` and its guarded API. It previews
  connected candidates by capability/role/node/backend/model without inference,
  permission changes, readiness claims or reservations.
- Existing routing enforces explicit `model_role` and backend constraints even
  during tier fallback. Existing durable jobs support `generate_text` and
  `analyze_image`; automatic interpretation/planning remains pending.
- 135 Rust tests passed on 2026-09-12. Isolated integration evidence:
  `.validation/model-metadata-y8lWNI`. A fake backend verified exact role dispatch,
  missing-role job failure without fallback, and no inference during preview.
  This is not real inference or a physical two-PC test. Installed apps and
  published releases remain unchanged.

## Unreleased local restart and API discovery checkpoint

- Added `eefn restart` with local-owner node/runtime preconditions, one send,
  bounded completion observation and explicit uncertain outcomes. It shares the
  node core restart operation with existing browser/approved remote controls.
  Completion is a new initialized runtime, not a workload/model/reconnection claim.
- A bounded per-config local API marker records the actual bound endpoint.
  Network/model/input commands and restart polling follow it instead of pending
  port settings. It is identity-checked and loopback-only, with old-node fallback
  only when the marker is absent. No remote listener was added.
- 133 Rust tests passed on 2026-09-12. Isolated process testing verified restart
  and API port migration (`.validation/model-metadata-YyzqX8`); command and
  discovery tests passed (`.validation/node-commands-g9t1Vl`,
  `.validation/peer-discovery-QXwoD4`), as did first-run/job/browser regressions
  (`.validation/first-run-ezjgWB`). No real model download or release deployment.

## Unreleased node model-selection commands

- Added shared node `models show/select-ollama/select-gguf/hints/provider/remove`
  commands and the guarded local owner API. Offline commands use the instance lock;
  running commands use the existing node service and configuration lock. No JSON
  editing, model download or automatic restart is required to save a selection.
- Extended existing backend selections with optional capability restrictions and
  role labels, projected into metadata and enforced by updated node executors.
  Unsupported capabilities are rejected; an empty capability list disables that
  model's inference operations. Role-based scheduling is still pending.
- Saved selections and registered models remain distinct. No-op edits avoid writes;
  corrupt/missing config, wrong targets and invalid hints are rejected. Removal
  affects selection only, not model files. GGUF ports can be allocated internally.
- 130 Rust tests passed on 2026-09-12. Evidence:
  `.validation/model-metadata-3wV2vO`, `.validation/node-commands-YJoF6P`,
  `.validation/first-run-lVU6xZ`, `.validation/peer-discovery-sDhh29`;
  browser copying/focus checks also passed. Tests use isolated configs and a fake
  backend, not real inference. Published apps/feeds and the real network were not
  changed. See [commands and downgrade caveat](COMMANDS.md).

## Unreleased versioned model metadata checkpoint

- Added a shared, bounded `model_metadata` registration schema: multiple
  capabilities/input/output modalities, optional roles, lifecycle, availability
  and resource estimates. New Ollama/GGUF advertisements preserve legacy fields.
  Unknown values remain unknown; model names never infer capabilities.
- Registration validates the entire model snapshot before replacing it, including
  empty snapshots. Other nodes and load metrics are preserved. Duplicate identities
  and malformed/unsupported metadata are rejected, not silently downgraded.
- Inventory and scoped peer discovery carry validated metadata. Existing text/vision
  routing filters declared capabilities, input/output support and unavailable/error/
  loading state. Backend-specific failures no longer poison another backend's model;
  updated nodes enforce an explicitly requested backend without silent fallback.
- General owner configuration for non-text/vision models, role-based planning,
  default LM, resource-aware admission, lifecycle controllers and leases remain
  pending. See [contract and compatibility](MODEL-METADATA.md). No UI changes.
- 124 Rust tests passed. Isolated fake-backend protocol tests passed with both
  development binaries (`.validation/model-metadata-wnlYlL`) and the published older
  node (`.validation/model-metadata-G5SVAH`), using separate temporary configs.
  They verify registration, CLI/inventory, stable identity, model-list clearing,
  and new-node backend enforcement. These are not real inference or two-PC tests.
- Command integration (`.validation/node-commands-uOMOCv`) and scoped discovery
  (`.validation/peer-discovery-rxQzSI`), first-run/job persistence
  (`.validation/first-run-OQ15vZ`), and dashboard copying/focus regressions passed.
  Validation recorded on 2026-09-12. Published
  installers/feeds and both real installed apps remain unchanged; no model was
  downloaded. No signing or Microsoft clearance is claimed for this checkpoint.
  Both real nodes remained connected; installed executable hashes were unchanged.

## Unreleased model-inventory and approved restart checkpoint

- After the owner enabled local remote management, the physical second-PC node
  acknowledged restart and reconnected under the same stable ID with a new runtime
  ID. Evidence: `.validation/live-discovery-QGI8x0/results.json`. This closes the
  positive remote-restart gate left pending in the earlier checkpoint below.
- Added `eef models list` and guarded GET `/api/commands/models`: bounded pages of
  registered models, node/capability filters, distinct node/backend/model identity,
  and registration freshness. Unknown roles, lifecycle and resource estimates are
  null; paths, addresses and secrets are omitted. No backend scan/load/download.
- This is a read-only legacy normalization slice. General multi-capability model
  configuration and registration, role selection, and scheduling changes remain
  pending; published v0.4.0a2 nodes remain compatible. No visual UI work.
- 113 Rust tests passed, including model normalization, redaction, empty inventory,
  identity conflicts, paging and response limits. Command, peer-discovery,
  first-run and browser copying/focus regression checks passed.

Final inventory checkpoint evidence (2026-09-12 local time):
`.validation/node-commands-SzT9ir`, `.validation/peer-discovery-vsS9dj`,
`.validation/first-run-VTll5F`, and
`.validation/live-discovery-3S9iBX/results.json`. The live run used two physical
PCs and published v0.4.0a2 nodes. Inventory reported two advertised models on the
local node and an empty model list on the connected second-PC node. Discovery
grant/revoke, two coordinator restarts, and approved remote node restart passed;
all ten remote pings passed at 2.82-6.14 ms. No inference or model download ran.
The development coordinator SHA-256 was
`18a9a4189cc0711a5a60296448325e427ff398b9bc245baac500f96e9548aefc`.
Its local Defender scan passed with engine `1.1.26080.3`, definitions
`1.459.158.0`; this is not Microsoft clearance or a signing claim.
The original discovery policy and published coordinator executable were restored
(hash verified); both nodes reconnected with no pending coordinator restart.
No release assets, feeds or remote node binaries were changed.

## Unreleased command/restart follow-up

- Added coordinator-owner `discovery show/grant/revoke` and `restart` commands,
  backed by shared core services and guarded local APIs. Exact, directional
  disclosure only; saved/applied policy and restart completion remain distinct.
- Serialized saved-config edits preserve unrelated pending settings, reject
  corrupt/missing configuration and keep no-op grants from rewriting files.
- Added `eef node restart --node ID`, using the existing node-owner management
  approval. Bounded completion checks require the same stable node ID and a new
  runtime ID. Lost replies/timeouts are uncertain, not automatic restart retries.
- Bounded outbound request queue waits and cleaned up cancelled response waits.
  These changes are in the coordinator's shared transport; no new wire protocol.
- 109 Rust tests passed. Physical testing confirmed real two-node
  registration, grant/revoke behavior, reconnect after two coordinator restarts,
  and 10/10 remote pings. The remote node's restart permission was off: denial
  passed; positive physical remote restart was confirmed in the subsequent checkpoint above.
- Published v0.4.0a2 installers/feeds are unchanged. No UI redesign, permission
  widening, model downloads or signing claim. See [commands](COMMANDS.md).

Final follow-up evidence (2026-09-11): `.validation/peer-discovery-21turW`,
`.validation/node-commands-BUeKRY`, `.validation/first-run-LrJf2O`, and
`.validation/live-discovery-wIG53K/results.json`. The live run used two physical
PCs with published v0.4.0a2 nodes and a locally built development coordinator
(SHA-256 `8fadfbfd78a64be8e3f6d8658ed4b7a8aa9ac909abf4217919cb51abdd379eda`).
Its local Defender scan passed with engine `1.1.26080.3`, definitions
`1.459.158.0`; no Microsoft clearance is implied. The final ten remote ping
samples passed at 3.00-5.78 ms. Reconnect/grant/revoke and denied remote restart
passed; no actual second-PC node restart was sent without local approval.
After restoration, both nodes reconnected, no pending restart remained, the
original self-only discovery policy was applied, and the published executable's
hash matched its backup. No release assets or test network secrets were published.

## v0.4.0a2 diagnostic alpha

Workspace version `0.4.0-alpha.2` packages the command/service and scoped-discovery
increments below, plus minimal local diagnostics, authenticated ping/latency
probes and explicit-address private pairing codes. See
[release scope](RELEASE-0.4.0a2.md) and [two-PC testing](TWO_PC_TEST.md).
98 Rust tests and final packaged command/discovery/first-run/browser and installer
validation passed; hashes and scan details are in the release notes. Physical
connectivity was subsequently confirmed; full workload acceptance remains pending.
MSI, default LM, independent peer credentials and leases are not
claimed by this test release. Diagnostic reports are local, not automatic uploads.

## Active direction (2026-09-11)

[Command-first core roadmap](ROADMAP-CORE.md) supersedes the original milestone
order. UI polish is paused. Shared command services, identity/address separation,
coordinator advertisements, general model lists, a default lightweight node LM,
structured interpretation, authorized workloads and local/peer execution are
the next increments. Most are still planned extensions, not completed features.
The published v0.4.0a implementation below remains the baseline; its installers
still do not supply/download a model.

Implementation packaged in v0.4.0a2: shared `NodeService` state/model operations, network
show/set commands, API-only `--no-ui`, validated independent node/coordinator
advertisements and eef node-view propagation. 91 Rust tests and command/browser
integration passed; see [commands and limitations](COMMANDS.md). Peer-address
distribution is now implemented as exact owner-scoped pull discovery with
monotonic freshness and bounded sanitized pages (`network peers`). Discovery
does not authorize direct communication. Leases, general model metadata,
default LM and MSI remain pending. The discovery follow-up passed 97 Rust tests
and a two-logical-node command integration test; physical acceptance is pending.

## v0.4.0a alpha scope

The earlier workspace was `0.4.0-alpha.1`, presented as **0.4.0a**. The owner approved
shipping this reduced alpha scope and deferring the remaining features.
See [RELEASE-0.4.0a.md](RELEASE-0.4.0a.md) and [ROADMAP-0.4.0.md](ROADMAP-0.4.0.md)
for the historical prerequisites and seven milestones. They are not all
implemented; development now covers the reliability prerequisite and an
origin/area/resource-routing, model management, and durable one-shot job
implementations with automated acceptance checks.

- Node-first browser and CLI input over the running node's authenticated
  connection; bounded pending requests, no submission replay after disconnect.
- Encrypted eef reachability probe before authentication/registration, without
  creating a node record. Older eef's encrypted auth denial is accepted only as
  service reachability; a fresh socket still requires normal authentication.
- Persistent Stop/Resume connection controls. Stop waiting for a reply is
  explicitly distinct from cancelling work already running on other nodes.
- Mutating/unknown tasks no longer retry automatically unless their caller
  explicitly sets `constraints.retry_safe`; read-only retry behavior remains.
- Feature-wide permission switches, retaining default denial and old scoped
  configurations. Remote update installation requires its own permission and
  cannot replace the locally selected update feed.
- Compact navy/blue dashboard, node terminology, stable DOM updates that preserve
  selection and editing, and decorative icons excluded from accessible names.
- Bounded inbound frame reads, random authentication nonces, atomic live identity
  reservation, and response matching against the authenticated executor.
- Update extraction checks unpacked size against free space, stages new files,
  and refuses to delete an already installed version. No fixed 5 GB reserve.
- Optional signing build hooks and certificate-aware payload framing. No public
  certificate has been configured and no signed release has been produced.
- Authenticated submission-origin snapshots retained through goals, tasks,
  inference transport, events, replies and bounded SQLite conversation history.
  Compatible metadata registration and additive history migration.
- Hierarchical node/resource areas, node-qualified stable resource IDs, owner
  adapter bindings and locality-aware routing after suitability/freshness checks.
  Explicit unavailable resources fail without falling back to another resource.
- Node location/resource forms, also available through eef remote configuration.
  Resource creation is independent of permission grants and hardware activation.
- Remote-save now explicitly includes validated metadata; remote status returns
  applied areas/resources and last-request diagnostics. Tests cover both proposal
  approval and trusted remote management without changing identity or grants.
- Model selection inspects Ollama's reported capabilities on demand. Unknown
  capabilities require an explicit owner choice; embedding-only models are not
  offered as text generation. Selected vision models can also serve text requests.
- Model-service metadata is bounded to 4 MiB; progress lines to 64 KiB and 4096
  layers. Progress retains layer counts during verification. Cancellation has its
  own terminal state and optional job-ID matching; it is not an installation error.
- GGUF downloads recheck remaining disk space during transfer, verify existing
  files before reuse, and preserve damaged files/indexes instead of overwriting
  them. The UI distinguishes node-drive free space from unknown Ollama storage.
- Update manifests are capped at 1 MiB and artifacts at 512 MiB, with optional
  exact `size_bytes`, hexadecimal checksums, and streamed bounds even without
  Content-Length. Artifacts are still buffered in memory within that limit.

- SQLite-backed one-shot job definitions, attempts, results, origin and executor
  assignments. Checkpoints precede dispatch and dependent steps. A local database
  ownership lock prevents two coordinators opening the same job journal.
- Interrupted jobs do not execute on startup. Explicit resume retains completed
  steps and refuses uncertain non-idempotent actions. Pause/Stop finish the current
  claimed batch; they do not acknowledge remote cancellation or undo effects.
- Jobs history, step details and Pause/Resume/Stop controls in the node app over
  its existing authenticated connection. Nodes see/control only their own origin
  jobs; the loopback eef owner API can manage all jobs. Finished history removal
  is explicit. UI responses omit raw parameters, file contents and media results.
- Shutdown joins node submissions and interrupts active runners before reopening
  the journal. Cancellation drops scheduler capacity guards. Runtime instance IDs
  let integration checks distinguish the old instance from a completed restart.
- State-dependent recovery headroom within the logical job budget keeps safe
  interruption/stop/removal available even after lowering the quota. Older
  development journals migrate additively, including partial migration recovery.
  Dashboard forms configure history count and MiB budget; Jobs shows effective
  network usage. Physical disk exhaustion and corruption still fail closed.
- eef configuration forms load saved preferences, not stale running settings,
  while status keeps reporting applied settings until restart. Subsequent saves
  preserve a redacted saved network key rather than reverting to the running key.

Known remaining boundaries: real two-PC acceptance, remote-task cancellation
acknowledgements, verified Ollama-server storage reporting,
physical resource acceptance, recurring jobs and controlled migration,
media relay/correlation, Wi-Fi and
Bluetooth controls, mesh/ESP-NOW, distributed optimization, and coordinator
consensus/replication/fencing are not completed by this slice. Defender reports
against v0.3.2 remain unresolved; passing development tests do not clear them.

This file distinguishes working behavior from planned architecture. It prevents
the open-source project from presenting an unsafe approximation as complete.

## UX/UI changes in 0.3.2

- Graphical per-user installer with folder picker, startup/launch choices,
  extraction progress, and a completion screen. No administrator bypass.
- Home, Devices, Models, Permissions, Network, Settings, and Advanced pages;
  form-based common settings, explicit save/apply/restart, and mobile layout.
- Persistent generated device ID, detected hostname, single-instance launch,
  and same-account local eef pairing in either app launch order.
- Live connection/retry/error states and applied permissions; Windows hardware
  metadata is detected without opening the camera or recording audio.
- Owner-requested model downloads, progress/cancel, hash-verified GGUF catalog,
  and Ollama-first selection. No model is included or downloaded on installation.
- Device configuration through eef's authenticated node transport. Owners
  approve proposals locally unless they explicitly allow remote management;
  remote requests cannot grant themselves that permission or replace device ID.
- Restart controls for both roles; optional automatic restart after saving
  device settings. An installed update is handed off when Restart is used.
- Local dashboards reject cross-site browser requests and non-loopback Host
  headers. They are local controls, not remotely exposed management servers.
- The old fixed 5 GB floor is removed. Payload space checks remain.

This is not completion of the entire proposed UX/architecture roadmap.
Automatic LAN discovery, per-camera/microphone selection, richer voice/provider
forms, persistent offline-device history, and a larger curated model catalog
remain future work. Offline history currently lasts for the eef session.
Detection is not proof a media permission or driver works; live recording,
vision inference, Wake-on-LAN, and two-PC failover require device-specific tests.

## Maintenance changes in 0.3.1

- Hash-locked Windows Python runtime dependencies and retained vendor checksums.
- Component and installer Defender scan gates, dependency provenance, and
  per-file bundle inventories; see [ANTIVIRUS.md](ANTIVIRUS.md) for the
  original detection and the limits of the new passing scans.
- Fewer bundled llama.cpp executables, explicit installer launch consent,
  quiet-upgrade startup preservation, and clearer Windows version metadata.
- Isolated installation/upgrade regression coverage for both installers.

This maintenance release does not implement the proposed 0.4 architecture
roadmap or establish that the 0.3.0 detection was a false positive.

## Implemented in 0.3.0

- Rust coordinator and PC node executables in one workspace.
- Normal `node -> eef -> selected node(s) -> eef -> originating node` requests.
- Authenticated, encrypted node transport with configurable endpoints and
  priority-ordered reconnect/failover across the configured endpoint list.
- Live capability/model registration and load, latency, capacity, hardware,
  permission, modality, and constraint-aware routing.
- Dependency-aware task plans, concurrent ready subtasks, timeouts, retries,
  cancellation state, structured results, and node reassignment on retry.
- Structured identity, mutable, working, event, conversation, and task state.
- Default-deny node policies for scoped filesystem access, exact allowlisted
  process execution, application control, host/method-limited HTTP, configured
  STT providers, Wake-on-LAN, microphone, audio, TTS, camera, screen, and input
  control.
- Filesystem roots are canonicalized and junction/symlink escapes are rejected;
  public HTTP destinations are DNS-checked and pinned with redirects disabled.
- Owner-selected Ollama and llama.cpp models; no coordinator model and no model
  in the node bundle.
- Optional isolated Python plugin sidecars using the bundled CPython runtime.
- Configurable `off`, `prompt`, and `auto` verified updates for both programs,
  with version handoff and rollback.
- Local eef and eefn dashboards for full configuration, capability permission
  switches, and optional startup.
- Two self-extracting Windows installers with per-user defaults, config
  preservation, generated coordinator secret, and a 5 GB storage floor.
- Standalone eefn operation with zero coordinators; eef only becomes
  operational when at least one node connects.

## Not yet complete

- Automatic coordinator discovery, quorum election, replicated coordinator
  state, and partition-safe split-brain prevention. Configured node priorities
  already provide deterministic failover when the preferred eef disconnects.
- A separately authenticated eefn peer mesh that remains online when every eef
  coordinator is unavailable.
- Transport plugins beyond TCP. The protocol is not coupled to a VPN vendor,
  but the pluggable transport interface is still future work.
- Recurring jobs, data dependencies for ongoing media workflows, remote execution
  fencing/deduplication, and controlled migration. One-shot interrupted graphs
  are retained locally and require explicit safe resume.
- Signed release manifests. Updates currently require HTTPS plus an exact
  artifact SHA-256.

Reliable coordinator election cannot guarantee both availability and a single
leader during arbitrary network partitions without quorum. The intended next
milestone is a fixed-membership, majority-lease coordinator cluster with a
durable term/vote log, followed by state replication. The mesh is a separate
node role and must not silently promote ordinary nodes into coordinators.
