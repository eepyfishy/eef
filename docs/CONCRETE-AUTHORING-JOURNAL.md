# Concrete authoring journal phases

Development implementation; full changed-source verification is pending.
This extends the existing journal and admission machinery, not a second job or
authorization system. Explicit requests and typed audio, microphone and camera
authoring share these journal phases without depending on dashboard handlers.

The first retained-review lookup uses four dedicated native read slots and at
most 32 async observers, independent of general historical reads and mutation
queues. Concurrent lookups with the same authenticated origin and operation ID
share only one in-flight historical snapshot and its original deadline. Every
caller still validates its own immutable input and typed source afterward.
Origin areas remain those in the original record, including after a node moves.
The query retains whole-history corruption/ambiguity validation; it does not
silently filter damaged unrelated rows out of admission.

There is no completed-result cache or shared authorization. The entry is retired
when native work ends, before another admission can see its slot as occupied.
Once the last observer leaves, that flight cannot acquire new observers or
perform a later queued query. A subsequent caller may request a new read only
after the original work actually retires. Expiry/cancellation does not release
actual native capacity or the exact journal early. Idle workers and metadata
maps retain no store; delivered snapshots contain metadata, not file ownership.

Fresh concrete review persistence uses two separate native slots and existing
checked journal admission. It rechecks caller currency and coordinator closing
after acquiring storage, without holding active admission across disk waits.
It reuses the raw-input atomic write-entry fence: observation closure before
entry prohibits a late write, while a write already entered into SQLite can
finish after observation. That latter outcome remains unconfirmed and must be
inspected using the original operation receipt. It cannot become a definite
refusal, replacement operation or implicit retry. Origin reply compatibility
preserves bounded uncertainty without adding a new protocol frame.

After fresh compilation, a separate native snapshot read starts after the
checkpoint. It cannot join a first-lookup snapshot begun before that write.
Already-compiled duplicate receipts still build their views from their one
validated retained snapshot, preserving the existing eight-way receipt and
no-additional-inference requirements under general-reader pressure.

Each native journal phase has a five-second observation bound. This is not a
five-second bound on the complete authoring workflow: existing provider and
transport bounds remain separate. No grant, lease, execution, permission,
source-event limit or protocol deadline is extended. This removes the targeted
journal waits from async workers; it does not establish total CPU responsiveness
or remove all other synchronous interpreter, policy or issuance paths.

Nine new Rust cases cover bounded shared reads with saturated general readers,
current-thread timers and the actual concrete-authoring entrypoint, per-caller
conflicts and separate origins, corruption, immutable flight deadlines, abandoned
reads and file retirement, closing and independent admissions, a real blocked
SQLite write that commits once after uncertain observation, write-entry fencing,
and a fresh post-checkpoint snapshot. Existing native receipt load, source
lifecycle, no-replay and complete source/command gates remain required unchanged.
These cases are implemented, not yet compiled or accepted. Packages, physical
two-PC/media, real-model quality and stable release acceptance remain separate.
