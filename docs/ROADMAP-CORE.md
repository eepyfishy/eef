# Command-first core roadmap

Owner direction: 2026-09-11. Baseline: published `v0.4.0a`
(`0.4.0-alpha.1`). This is the active roadmap, superseding the sequencing and
future model-install policy in [the original tracker](ROADMAP-0.4.0.md).
It distinguishes planned scope from the development checkpoints below.
Keep the working Rust workspace; extend it incrementally, with migrations and
tests. No rewrite, new release, or model download is implied by this document.

Owner clarification, 2026-11-08: **eef means eve's extensible framework**. Keep it
lightweight and usable independently of eve, while allowing users to expand it
with their chosen capabilities. eve is the main motivation and intended flagship
application. Current v0.4 work improves the existing core's reliability; assistant
behavior and model availability must not become dependencies of core uptime,
management or recovery. The modular-engine, optional-assistant and new-dashboard
vision in `docs/future/` remains gated on stable v0.4 and explicit v0.5 design
authorization. Reading those drafts does not activate that work.

The subsequent owner-requested two-PC test release is tracked separately in
[v0.4.0a2](RELEASE-0.4.0a2.md), internal version `0.4.0-alpha.2`. It packages the
completed increments and explicit diagnostics, not the full roadmap.

## v0.5 evaluation list

The owner requested that OpenClaw, OpenTela, HTCondor, Kalavai, BOINC and Ray remain
under consideration for v0.5. See [related projects and evaluation questions](V0.5-CONSIDERATIONS.md).
No integration or replacement is selected; this does not add dependencies or
change the current stable v0.4.0 implementation and acceptance requirements.

## Direction and policy changes

### Scope moved to v0.5 (owner 2026-12-05)

On 2026-12-05 (08:53 UTC, owner decision relayed by the coordinator session) the owner
chose "Move both to 0.5" for these source features, which are therefore not v0.4.0
requirements:

- automatic role-based model picking by the planner (increment 3); explicit owner role
  constraints and route inspection stay as implemented;
- continuous pipelines and acknowledged strong Stop for the local runtime (increment 7);
- with them, live model-state refresh and the full model lifecycle (increment 10); shared
  Ollama state stays reported as unknown.

v0.4.0 keeps every other requirement in this roadmap, including the physical gates in
[TWO_PC_TEST.md](TWO_PC_TEST.md): measured resource budgets, startup costs and Stop
behaviour on real hardware are still recorded there for the implemented scope.

### Default assistant, setup customization and models (owner 2026-12-02)

Owner: "eef should choose eve as default but eef should have a small algorithm or
lm to customize by what users want it to do or to be", then "i feel like openai
api is good enough for setup bc i told codex that therell be option to install
llms based on the users setup / i like things modular / i like to think of eef as
minecraft and eve as create mod", and "but id recommend eef with eve bc its eve's
extensible framework / literal full name of eef".

For v0.4 this means: no bundled default model and no default in the model
manifest. eef stays usable without any assistant or model. Planned v0.4 items,
one increment each:

- Deterministic first-run profile presets (`eefn profile`): a versioned preset
  table compiled into eefn that proposes the exact existing owner commands
  (the owner reviews and runs them), never granting anything implicitly, with no
  model. See [profile presets](PROFILE-PRESETS.md).
- A generic, display-only [assistant slot](ASSISTANT-SLOT.md): "eef = eve's
  extensible framework; recommended: eef with eve". eve stays a separate optional
  module; eef never installs or runs it.
- An optional owner-configured OpenAI-compatible chat provider used only to
  suggest one preset: off by default, API key from a named environment variable
  (as for speech-to-text), the exact prompt and data approved before any
  non-loopback send, and the reply validated to one preset that the owner still
  approves.
- A read-only report of catalog models that fit the PC's measured memory, CPU and
  disk, with no install or default.

Owner decision, 2026-12-02 13:56 UTC (owner's words: "i think free gpt api is
enough"; relayed in the project conversation as a decision on this gate): the
stable gate "default model quality/bootstrap" narrows to owner-selected models
only. Opt-in setup and use must work safely; there is no default-model quality
bar and no bundled default. Implementation requirement recorded with it: the
optional provider must work with any OpenAI-compatible endpoint, including
free-tier keys, and report rate or quota limits as "provider limit reached, use
the manual preset choice", never a crash or a silent retry loop.

Installing LLMs based on the user's setup maps to the v0.5 module system
(hardware-matched install plans as optional modules), not to v0.4. The
display-only assistant slot does not activate the optional-assistant vision above.
The stable gate "default model quality/bootstrap" below is read as narrowed to
owner-selected models, per the owner decision above.

The alpha.8 checkpoint at `f74943b` passes the full four-job source matrix and
matching local installer/wizard/interruption checks. Its real installed
coordinator passes registration, six authenticated pings and empty-store job
inspection across restart with the physical alpha.6 node. This remains older-node
compatibility; matching alpha.8 permissions/workloads, updater/firewall lifecycle
and stable v0.4.0 acceptance remain open. See [the checkpoint](STATUS.md) and
[alpha.8 scope](RELEASE-0.4.0a8.md).

Development [EXE setup rollback](EXE-SETUP-ROLLBACK.md) now covers ordinary
failures across payloads, settings preparation, update selection and shortcuts
under the shared setup/update lock. Checkpoint `afc2f2f` passes
[all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/45783765642),
including 1,964 Windows/headless Rust tests, 39 native command suites and retained
extra gates. Matching Windows packages pass fresh/alpha.6 upgrades, complete
inventories, native wizard flows, normal packaged-process interruption/retry and
installed command-based private enrollment on one PC. Deep-folder staging and
recovery pass two reproduced regressions and the original failing destination.
Matching clients refuse package mutations until pending setup recovers.
Newer development applications also inspect pending setup before service startup,
allowing validated committed cleanup with a warning. Matching `4f97604` packages
now pass their own four-job hosted matrix, deep Python imports, fresh/alpha.6
upgrades, full native wizard flows and interrupted-payload startup refusal followed
by ordinary installer recovery. The verifier-only `c46274b` matrix also passes.
The real local coordinator passes scoped connectivity/reconnect checks against
the older physical alpha.6 node; typed permission inspection remains unconfirmed.
This is not matching-candidate two-PC acceptance and does not protect already
running or older binaries. See [current evidence](STATUS.md) and
[startup scope](EXE-SETUP-ROLLBACK.md#service-startup-during-pending-setup-development).
Physical acceptance, owner-selected model bootstrap (narrowed 2026-12-02),
power-loss/disk-full and other filesystems, signing/Defender and the remaining
stable-release gates stay open. MSI is experimental and not a v0.4 gate; see
[installation direction](#installation-direction-msi).

One-shot stop persistence passes scoped source acceptance at `117c750` in
[run 44318762717](https://github.com/eepyfishy/eef/actions/runs/44318762717):
1,879 Windows/headless Rust tests plus one ignored test, all 37 native suites and
retained extra gates. Existing bounded native journal services keep the delivery
driver's reads and writes off the async worker. Cancellation retains actual
storage capacity; the first stop attempt is latched before persistence so another
job's notification cannot retry it. The original grant/session and intent-only
receipt semantics remain. The subsequent public owner/origin Stop intent path
uses its own bounded native worker. Owner schedule Stop now has a separate
worker increment at `1f8226a`, with 1,948 local workspace tests and all four hosted
jobs passing, including all 40 native suites. Basic public job inspection also
uses the existing bounded journal reader at `65cae5e`; 1,951 local workspace
tests and all four hosted jobs pass, including all 40 native suites.
Other synchronous callers, general shared-lock
responsiveness, strong stop and physical/release gates stay open.
See [scope and evidence](GRANT-STOP.md#bounded-coordinator-delivery-persistence-development).

Optional Python job CPU ceilings pass scoped source acceptance at `cfea8cc` in
[run 44311686952](https://github.com/eepyfishy/eef/actions/runs/44311686952):
1,872 Windows/headless Rust tests plus one ignored test, all 37 native suites and
retained extra gates. Owner commands preserve consent, saved/applied settings,
legacy default digests and explicit restart. Actual Windows root/descendant jobs
report the cap configured before process start. This is one finite CPU-budget
increment, not aggregate node quotas, reserved capacity, GPU control, adaptive
reclamation, physical acceptance or the full resource milestone. See
[the Python budget contract](PYTHON-BRIDGE.md#optional-cpu-rate-ceiling-development).

The bounded local-vision checkpoint `2f9ad02` passes all four hosted jobs in
[run 44098166237](https://github.com/eepyfishy/eef/actions/runs/44098166237):
1,848 Windows/headless Rust tests plus one ignored test, all 37 native suites
and the retained extra gates. Shipping commands cover explicit camera/model
review, owner approval, local event-triggered analysis, completed text delivery
and pending stop evidence without replay. Interrupted result reads remain
unconfirmed even when a node retained completed evidence. This accepts synthetic
command behavior, not real model/device quality or stable release readiness.
Same-node input/executor restart also passes synthetic hosted acceptance at
`a875b15` in [run 44134810348](https://github.com/eepyfishy/eef/actions/runs/44134810348).
The model-free, camera-denied distinct-input-node workflow and readable result
commands also pass all four hosted jobs at `fe3a642` in
[run 44141704685](https://github.com/eepyfishy/eef/actions/runs/44141704685).
This requires explicit directional disclosure and separate source/job approval;
it is still simulated device/model evidence. Lost replies also pass both layouts
at `7f31139` in [run 44148059639](https://github.com/eepyfishy/eef/actions/runs/44148059639):
one request, retained uncertainty and no implicit capture/inference replay.
Owned llama.cpp vision completion and process-exit uncertainty also pass scoped
synthetic acceptance at `fbd45b8`/`f9dc49a`. The optional node-local exchange
ceiling passes at `9b6dfa5` in
[run 44157667334](https://github.com/eepyfishy/eef/actions/runs/44157667334),
with 1,852 Windows/headless Rust tests, all 37 native suites and retained extras.
This caps managed exchanges, not provider-side physical inference or resources.
Basic full-gate model placement and read-only busy/missing-route explanations
pass scoped hosted acceptance at `214b6aa` in
[run 44235567267](https://github.com/eepyfishy/eef/actions/runs/44235567267),
with 1,856 Windows/headless Rust tests, all 37 native suites and retained extras.
These node-reported exchange hints preserve admitted interpreter continuations;
they do not measure or allocate physical resources. Measured placement,
general continuous/relay and physical
resource/stop, onboarding, installer and security gates remain open. See
[current vision boundaries](LOCAL-EVENT-VISION.md).

The command-owned media checkpoint `cf07f93` passes the complete
[four-job hosted run](https://github.com/eepyfishy/eef/actions/runs/42456081625):
Windows/headless ran 1,605 Rust tests plus one ignored test, all 36 native command
suites and the original extra gates. Shipping camera commands pass owner approval,
origin execution, exact durable event checksums, stop/restart uncertainty and
separately approved reuse without replay. The Rust camera/microphone lifecycle
fixtures and actual command-default journal admission pass with simulated devices.
The original one-MiB parser, managed first-run and private help checks also pass.
Earlier unconfirmed microphone and camera failures retain unproven causes.
See [current status](STATUS.md) for exact evidence and retained failures. This is
development-source acceptance; physical media/two-PC, VLM triggers, relays/quotas,
model quality/onboarding, general continuous/strong-stop, mesh/optimization/cluster
and installer/security/stable-release requirements remain open.

The [conditional-stage increment](CONDITIONAL-PIPELINES.md) is in development as
an event-gating prerequisite. It keeps finite grant/permission/deadline rules,
reserves every possible provider and reports explicit skips instead of running
heavy analysis on a false condition. Twelve added focused tests, both 1,229-test
local modes, all 38 native cases and separate cached-CPU/browser checks pass;
the exact `25475b3` [four-job hosted run](https://github.com/eepyfishy/eef/actions/runs/40599793148)
also passes, including 32 native suites, connection-close and firewall mock gates.
Independent source/artifact/journal audits pass. It does not replace the continuous
sessions, listening controls, detectors, event transport or resource gates below.

A [deferred-script MSI failure](MSI-ROLLBACK-VALIDATION.md#deferred-script-failure-experiment-2026-10-29)
reproduces stranded registration after publication without an immediate Type 19
fault. All five synthetic payload/inventory files and component markers roll back;
ordinary exact uninstall removes the remaining test registration, with owner data
preserved. The underlying cause and production MSI recovery gate remain open.
Do not change privileges, weaken late-failure coverage or reinterpret this cleanup
as successful automatic rollback.

The [owned-process stop observation](PROCESS-STOP-OBSERVATION.md) increment passes
development acceptance at `dd6ae21`. It retains the original grant
deadline while observing a direct Windows process tree after exact stop intent,
with read-only command status and explicit coverage gaps. It does not close
general strong-stop, continuous-work, resource or physical acceptance gates.
Both 1,217-test local modes, 38 local native cases, separate CPU/browser checks
and the exact [four-job hosted run](https://github.com/eepyfishy/eef/actions/runs/40556221544)
pass independent reconciliation. A native audio stack-overflow failure remains
retained; the tested boxed-dispatch mitigation does not prove its exact call site.

A separate [post-finalize MSI experiment](MSI-ROLLBACK-VALIDATION.md#post-finalize-removal-experiment-2026-10-28)
still leaves a failed candidate registered, even though old-product removal never
runs. Nine observed old payload hashes return, but registration rollback fails.
Separate ordinary uninstalls clean only that experiment; no public recipe or
security policy changes, and installer recovery remains an open release gate.

The [one-shot setup model check](SETUP-MODEL-CHECKS.md) is a new development
increment toward separately consented automatic setup verification. Immutable
exact-model consent waits in the backend and uses the existing review/grant
service once; neither a dashboard nor a client-side poll loop controls it.
Waiting cancellation is distinct from stopping admitted inference. Checkpoint
`00e3c3d` passes local/native/CPU/browser and hosted acceptance; approved model
quality/defaults, complete onboarding,
continuous work/strong stop, physical and installer requirements stay open.

The [bounded native-start deadline follow-up](NATIVE-START-DEADLINES.md) narrows
start behavior using the existing absolute lease and local budget. It does not
renew authority, widen limits or replace stop/receipt guarantees. Checkpoint
`a356aa7` passes both 1,178-test local modes, 37 local native cases, separate cached
CPU/browser checks and the exact
[four-job hosted run](https://github.com/eepyfishy/eef/actions/runs/40480350717),
including 31+1 Windows native cases. Independent source/binary/journal checks
retain an observer's failed fixed poll count without replaying application work.
This does not close default-model, automatic onboarding, strong stop/continuous,
physical, installer, signing/Defender or stable-release requirements.

A separate [late transactional removal experiment](MSI-ROLLBACK-VALIDATION.md#late-transactional-removal-experiment-2026-10-27)
reproduces the failed MSI registration rollback after real writes and old-product
removal. Five synthetic payload/inventory files and five component values remain
after explicit registration-only cleanup. Public packaging and security policy
are unchanged; sequencing alone is not an accepted recovery fix.

The combined reliability checkpoint `f50a5a1` passes
[all four hosted jobs](https://github.com/eepyfishy/eef/actions/runs/40408873600),
31+1 hosted Windows native cases, both 1,171-test local Rust modes, 37 local native
cases, cached native CPU mechanics and separate browser regressions. Independent
reconciliation retains earlier failures and separates a successful authoring
pipeline from its failed optional log collector without replaying work.
This accepts that exact development source, not a stable release, approved model,
automatic onboarding, physical operation, MSI rollback or firewall/signing/Defender
lifecycle. Remaining implementation and acceptance scope below is unchanged.

The [one-call schedule definition index](SCHEDULE-DEFINITION-READS.md) reduces
duplicate reads without caching authority across calls or writes. Existing
corruption/compiler/generation checks and all launch/settlement/deadline gates
remain. Fresh validation must still establish the full recurring path; the
previous fixture with completed jobs but an unsettled schedule stays failed.

The [process-local Windows thread lookup](WINDOWS-OWNED-THREAD.md) addresses
measured overhead before bounded Python execution. It keeps suspended creation,
job assignment, complete single-owned-thread verification and checked resume,
without a whole-PC walk or uncontained fallback. Native/full/hosted acceptance
remains pending; earlier failed pipeline and pressure checks remain failures.

The [owned-launch journal follow-up](SCHEDULE-LAUNCH-JOURNAL.md) removes a periodic
observation that cannot act while its launch callback is pending. It returns no
authority and leaves clock fences, durable admission and validated settlement
intact. Held-journal evidence and a separately retained recurring-job failure
motivate fresh validation; no deadline, retry, permission or release gate is
relaxed, and no broad fairness or physical reliability is claimed.

The [grant cleanup clock follow-up](GRANT-CLEANUP-CLOCK.md) makes synthetic
in-flight ordering deterministic while retaining real-clock expired-before-start
refusal and native tree cleanup. Production deadlines/authority are not renewed
or widened. Its focused/full/native/hosted validation remains separate.
The preceding `73252fe` passes all four hosted jobs, 31+1 hosted native cases,
both local full Rust modes and 37 local native cases. This accepts that exact
development checkpoint, not the subsequent clock change, earlier failure causes,
model/default, physical, installer or stable-release gates.

The [Python startup observations](PYTHON-STARTUP-DIAGNOSTICS.md) retain typed
failure categories and bounded plugin counters for command-first diagnosis.
Original deadlines and fixture checks remain intact. The preceding `5b48055`
passes local full Rust/native/CPU/browser checks, but its hosted Windows bundled
plugin failure remains unexplained and failed; later diagnostics cannot erase
that result. No release, physical, installer, model or other gate is closed.

The [managed Python cache follow-up](PYTHON-PAYLOAD-CACHES.md) addresses a reproduced
import side effect without deleting caches or weakening inventory checks. Shared
isolated UTF-8/no-bytecode commands, no-bytecode build probes and a read-only
staging guard pass focused checks; full regression/hosted acceptance is separate.
It does not recertify old cached runtimes or close installer recovery/release gates.

The [property-order diagnostic](experiments/interpreter-property-order.md) completes
eighty controlled requests with identical prompt/schema semantics and frozen
grading. Reduced over-questioning/template copying does not make 29/40 labels or
poorly grounded questions suitable for a default. No interpreter/default policy
changes follow. `32d2c02` separately passes four hosted jobs, 31+1 hosted native
cases, both full Rust modes, 37 local native cases, cached native CPU and browser
acceptance; that checkpoint does not verify the subsequent Python follow-up or
remove any model, physical, continuous-workload, MSI or other remaining requirement.

The [service-startup reliability follow-up](SERVICE-STARTUP.md) fixes a controlled
reproduction of a service returning success without starting while an offline
command holds its instance lock. Separate service ownership preserves command
exclusion, bounded waiting, explicit persistent-contention failure and update
handoff. Seven focused tests and real executable contention/timeout checks pass
for both roles. Full regression and fresh hosted acceptance remain separate;
the preceding hosted node-output failure stays failed. No model/default,
permission, release/feed, installed-node or remaining acceptance requirement is
changed or reduced.

The [pre-preparation model-check intent follow-up](MODEL-VERIFICATION.md#pre-preparation-intent-follow-up-in-development)
addresses a reproduced gap where an unconfirmed preparation with no saved source
could be retried into authority under the same owner operation. Immutable intent
is now committed before that request, under shared storage quotas; reuse is
inspection only even after restart or finished-job removal. Eighteen focused
tests, both full 1,146-test Rust modes and thirty-three native cases pass against
frozen sources/artifacts, with independent read-only reconciliation. Real-CPU
and browser follow-ups remain separate.
This is an explicit-check reliability prerequisite, not automatic health consent
or completion of model/default/physical/release requirements. The preceding
`8509ecd` separately passes all four hosted jobs and thirty main Windows suites
plus one distinct connection-order case in
[run 40225259104](https://github.com/eepyfishy/eef/actions/runs/40225259104).

A fresh read-only physical-node checkpoint on 2026-10-26 observes the same stable
node registering and confirms management consent, no selected models and installed
`0.4.0-alpha.6`. The isolated diagnostic coordinator is subsequently retired;
no workload, update, remote restart or permission mutation is sent. Installed
configuration and eleven accepted application/helper artifact hashes are unchanged.
The [status record](STATUS.md#read-only-physical-node-checkpoint-2026-10-26)
retains separate cleanup-guard and missing-native-exit observations. This is not
private-pairing/current-protocol or physical-workload acceptance; compatible
upgrade and supported private enrollment remain prerequisites, not bypasses.

The [node-output fixture follow-up](TRANSPORT-OUTPUT.md#fixture-registration-ownership-follow-up-2026-10-26)
reproduces and corrects ownership based on TCP arrival rather than authenticated
registration. It preserves all deadlines and no-replay/settings/runtime checks,
adds whitelisted failure observations and confirms prompt spawn-failure diagnosis.
Fifteen pure cases and both native paths pass locally with unchanged application
artifacts. CI keeps thirty main suites plus one distinct forced-prefix-closure
case; fresh hosted acceptance remains separate. The prior `2a66c47` hosted run
remains failed at node output despite passing Rust/MSI checks; missing old hosted
observations prevent proving that failure's exact cause. No runtime/model policy,
release/feed or user-installation change, and no reduction of remaining gates.

The [post-write MSI rollback probe](MSI-ROLLBACK-VALIDATION.md) now exposes a
registration recovery failure despite restored payload/owner hashes. Exact
source/logs and fresh API observations are retained; no permission/security
workaround or success reinterpretation is used. Generated products are cleaned
through separate normal uninstalls, not an automatic action replay. Failed-upgrade
recovery remains a release blocker, alongside real application/migration/locked-
file, onboarding/quality, second-PC and other gates below. The preceding `eb3f4ef`
passes its four-job/thirty-native hosted run
[40219615827](https://github.com/eepyfishy/eef/actions/runs/40219615827), which is
ordinary-path evidence, not verification of the new failed-upgrade scenario.

The [native MSI upgrade recipe](MSI-UPGRADE-POLICY.md) now authors and independently
inspects older-product removal and newer-product refusal scoped to role/namespace.
Both roles pass non-installing authoring with six version boundaries and 24
negative recipes per role. An explicit standard-user synthetic lifecycle and
independent read-only audit pass ten native operations, including both upgrades,
both pre-transaction downgrade refusals, same-package reinstall and owner-data-
preserving uninstall. These tests execute no real app payload and do not close
current-application upgrade/rollback, EXE/updater migration, locked files, normal
setup UI/startup, approved model onboarding, second-PC or signing/Defender gates.
Application source remains `7df79a1`, whose four-job/thirty-native hosted run
[40206970109](https://github.com/eepyfishy/eef/actions/runs/40206970109) passes.
Fresh hosted verification of the new packaging recipe remains separate and pending.
There is no release, remote-node update, model/default or automatic-update change.

The [Windows live-reader follow-up](ATOMIC-SETTINGS.md#windows-live-reader-follow-up-in-development)
corrects both an imprecise repair-readiness observation and a separately
reproduced atomic replacement collision with ordinary readers. Complete staging
and one native rename preserve old snapshots, delete-sharing/read-only refusals
and existing authorization; no replay, copy fallback or security bypass is added.
Both full local Rust modes pass 1,138 tests plus one ignored each. Thirty-two
native suites, five extra distinct receipt fixtures and the unchanged browser
regression pass against frozen source/artifact hashes. A separate actual-source
stress check passes 5,000 publications with complete reads; the cached real-CPU
owner workflow and independent read-only reconciliation pass too. A standalone
harness loader failure is retained and corrected using only its process-local
compiler-runtime search path. New hosted acceptance remains separate and pending.
The failed `fcd559f` hosted run is retained,
not accepted overall. Installed-version MSI fencing, actual upgrade/migration,
approved automatic model onboarding, second-PC, signing/Defender and remaining
core requirements below stay open; no release or installed-node update is made.

The locally verified [MSI version policy](MSI-VERSION-POLICY.md) now enforces
source/numeric version consistency in planning and authoring, with an independent
PowerShell inspector, explicit unverified legacy diagnostics and overflow refusal.
Thirteen pure cases enumerate 48,640 ordinals; the thirty-five-case planner,
six native policy boundaries and thirteen rejected recipes per role pass against
unchanged evaluated packaging sources. Application code and prerelease update
blocking are unchanged. This defines/verifies an encoding protocol, not an actual
installed-product upgrade, migration, production-identity or release approval.
Hosted verification of this new increment remains separate. The preceding
documentation-only `75bf6a7` passes all four hosted jobs and thirty native suites
in [run 40196510127](https://github.com/eepyfishy/eef/actions/runs/40196510127).

The [development MSI lifecycle](MSI-PACKAGING.md#current-application-lifecycle-checkpoint-2026-10-25-development-only)
now verifies current `f9951af` applications in separate standard-user per-user
packages: standalone node startup, default registration, explicit private pairing,
command-owned permissions, restart, bundled runtime probes, cold relaunch,
missing-file repair and owner-data-preserving uninstall. All six native actions
and independent final-state reads pass after a retained cross-drive preparation
failure is corrected without replaying installations or workloads. `f9951af`
also passes all four hosted jobs, thirty native Windows suites, planner, native
authoring and naming checks in
[run 40194073272](https://github.com/eepyfishy/eef/actions/runs/40194073272).
These guarded developer artifacts do not close normal installer UI/startup,
production identity/version/migration/rollback, approved model onboarding,
physical second-PC, signing/Defender or stable-release gates.

The [backend first-run increment](FIRST-RUN-INITIALIZATION.md) creates missing
coordinator settings independently of a dashboard or installer custom action and
anchors both roles' managed default settings to their persistent installation.
Existing owner bytes and credentials are preserved. Corrected full Rust modes
(1,132 plus one ignored each), all thirty-two native suites, cached real-CPU and
the unchanged browser regression pass after a native package-setup timeout exposed
costly repeated debug-build file hashing. No test deadline or authorization check
is relaxed. The standalone read-only MSI planner has thirty-four separate local
cases and its own CI step. Published `4ea7964` passes all four hosted jobs,
thirty Windows native suites and the planner step in
[run 40176167808](https://github.com/eepyfishy/eef/actions/runs/40176167808).
Later MSI authoring work needs its own acceptance. This is not
complete private/model onboarding or MSI release acceptance.

The optional [Granite 1B candidate screen](MODEL-CANDIDATE-EVALUATION.md#granite-40-1b-candidate-2026-10-25-not-default-approved)
rejects default candidacy despite verified download and real CPU lifecycle:
fixed production suites match only 11/20 and 6/20 labels, question all clear
inputs and copy twenty-five example goals. The optional manual catalog choice
does not change any default, prompt, schema, validator or permission. Both full
Rust modes (1,107 plus one ignored each) and eight focused native suites pass
against unchanged hashes and the actual evaluated apps. Published `c1668d8`
also passes all four hosted jobs and the exact twenty-nine-suite native dispatch
in [run 40146881809](https://github.com/eepyfishy/eef/actions/runs/40146881809).
That does not verify later first-run edits. Approved semantic quality,
automatic bootstrap and release gates remain
open; adding a model option is not a replacement for those requirements.

The [Windows command-entrypoint follow-up](WINDOWS-COMMAND-ENTRYPOINTS.md) is
locally verified after the real-node preflight exposed missing PowerShell I/O/
exit observations. Console commands retain their receipts and selected child
status; background-service console ownership is separate. Published `1babe4f`
passes its complete four-job/28-native hosted run, and physical legacy-node
read/control/restart passes without config/permission/model changes. The older
remote node still needs upgrade/private pairing before current reviewed-workload
acceptance. None of this closes full onboarding/model quality or release gates.
The shell correction passes both full modes (1,107 tests plus one ignored each),
all thirty-one native suites and an independent cached real-CPU regression with
unchanged evaluated source/artifact hashes. Published `6aa2ade` also passes all
four hosted jobs and the exact twenty-nine-suite native dispatch in
[run 40145011857](https://github.com/eepyfishy/eef/actions/runs/40145011857).
That does not accept later catalog/source edits. Legacy one-shot flags are
commands, never service launches.

The locally accepted backend-selected model-check follow-up has both full Rust
modes passing 1,104 tests plus one ignored each, all thirty native suites and a
separate cached real-CPU regression against unchanged evaluated hashes. CLI start submits
one owner command; eef reads retained history before resolving fresh node setup
and consent. Typed readiness guidance does not choose a default, mutate setup,
restart or automatically infer. Shared setup/approval guidance is preserved.
This closes a client/backend ownership gap, not automatic onboarding, interpreter
quality, physical or stable-release acceptance. Hosted acceptance remains separate.

The in-development [explicit model check](MODEL-VERIFICATION.md) adds a typed
owner command over node-authored fixed input, ordinary approval and durable
execution grants. It does not give nodes coordinator-owner authority. Receipt
reuse is history inspection, not approval renewal or inference replay. Returned
text is mechanical evidence, not an approved default, interpretation quality or
automatic first-run health. Final coordinator evidence must remain inspectable
without a connected node. Both full feature modes pass 1,099 tests plus one
existing ignored profiler each, and all thirty native suites and the separate
cached real CPU regression pass against unchanged evaluated hashes. Published
`a6752ad` also passes all four hosted jobs and the twenty-eight configured native
suites in exact order. Subsequent backend-selected/readiness edits and
stable-release acceptance remain separate. This
increment does not close steps 4-5 or the broader physical/release gates below.

[Remote installation maintenance policy](PACKAGE-POLICY-CONTROL.md) adds separate
local consent without making the dashboard a controller or granting remote
repair approval. The combined [coordinator retirement](COORDINATOR-RETIREMENT.md)
increment passes both full Rust feature modes (1,089 tests plus one ignored each)
and all twenty-nine native suites against unchanged source/artifact hashes.
Runtime/revision/digest fences and alpha automation exclusion remain. Hosted CI,
dependency health, interpreter quality and release gates remain separate.

The [attempt-specific setup stop](MODEL-SETUP-STOP.md) adds an exact
owner control without disabling saved automation, changing selection or retrying
uncertainty. The combined [execution/reply ownership checkpoint](REPLY-OWNERSHIP.md)
passes both full Rust feature modes (1,073 tests plus one ignored each) and all
twenty-eight native suites. It retains earlier capacity/stop-fixture failures and
does not close automatic
setup-to-inference health, approved default/model quality or release acceptance.

eef is the control plane: it validates requests, plans, authorizes, and observes
work. eefn is the node runtime: it interprets natural language when available,
enforces permissions, executes authorized workloads, and reports results.
Authorized nodes may exchange data directly; eef need not relay every payload.

Pause visual UI development. Prioritize reliable commands, diagnostics,
automation, networking, execution, and model handling. UI changes are limited
to exposing/testing core features, truthful status, security, and accessibility
fixes. Preserve the existing compact UI and copying/editing regressions.

Normal future PC node setup will supply or automatically obtain a replaceable,
CPU-capable lightweight LM. This **supersedes the earlier requirement that new
nodes never obtain a model**. Published v0.4.0a installers still contain/download
no model; do not retroactively change their documentation or artifacts.
eef itself still needs no local LM. GPU/CUDA is optional, never a core dependency.

## Commands own behavior; UI is a client

[Shared setup/model guidance](SETUP-MODEL-GUIDANCE.md) is locally validated: the node
and eef observe the existing setup backend, so retained installation/approval
state is not mistaken for a need to choose another interpreter. The check never
drives setup, grants permissions, infers, restarts or retries work. Owned bounded
read workers preserve responsive controls. Both full feature modes pass 1,058
tests plus one ignored each; fresh apps/helpers and all twenty-five native suites
pass with unchanged source/native hashes. The doctor hashing follow-up keeps
all identity checks and timing bounds. The independently published CI baseline
is green; it does not verify this subsequent backend checkpoint. Full onboarding/default/
model quality and physical/release gates remain open.

The timer's [single-view observation](AUTOMATION-SCHEDULES.md#single-view-timer-observation-2026-10-23)
reduces duplicate read/lock work and distinguishes lock wait from validation in
slow diagnostics. Both full Rust feature modes pass 1,045 tests plus one ignored
each, and all twenty-four native suites pass sequentially. It does not prove the
cause/fix of earlier intermittent stalls, relax execution bounds or close loaded/
physical scheduler and full release acceptance.

[Selected-package runtime diagnostics](PACKAGE-DOCTOR.md) are implemented, unreleased:
default inspection and explicit local owner probes check stock executable/import
behavior without running the selected app, changing config or depending on a
dashboard. Broken selection blocks old-root runtime fallback. This is not live
service/inference health, automatic recovery or complete onboarding acceptance;
the final checkpoint above includes the doctor, both full feature modes and all
twenty-four native suites. A prior sequential timeout and unknown occurrence
remain retained, not replayed or erased by later passes. Latency investigation,
physical and release gates remain open; successful package probes do not
establish scheduler reliability.

The [decision-first interpreter feasibility screen](experiments/interpreter-decision-first.md)
fails the semantic bar despite forty valid reduced decisions: 12/20 and 11/20
labels, with eleven required clarifications missed. No production integration or
default approval is made. This evidence rules out that candidate, not the full
model-quality/bootstrap requirement; production interpreter/default behavior is unchanged.

[Missing-package-file maintenance](PACKAGE-SETUP.md) adds default-off
local commands and a lightweight service supervisor support prompt approval or
distinctly consented one-attempt auto repair, pinned to the exact managed build
and public source. Original policy intent and per-attempt leases survive opt-out
or interruption; prerelease automation is blocked. This is not dependency health,
automatic restart/model setup, remote policy management or stable acceptance.
Both full feature modes pass 1,029 tests plus one ignored each; headless apps/
examples build and twenty-two native suites pass against unchanged source and
app/helper hashes. Stable-context fixtures are not real stable publisher/package
repair or physical release acceptance. CI stays local and unpublished.

[Packaged public source lookup](PACKAGED-REPAIR-SOURCES.md) lets publisher-enabled
bundles use `repair --check` / `repair --approve UUID` without owner URLs, hashes
or JSON. Current-bundle-only hints expose the public publisher for review, never
borrow old/pending sources, and are fenced across metadata and final publication
checks. Optional paired publisher templates add inventoried hints and final-hash
descriptor sidecars without hardcoding a repository or granting automatic repair.
Both full modes pass 1,008 tests plus one ignored each; twenty-one native suites
pass with unchanged app/helper hashes. Full packaging/HTTPS, physical, signature/
Defender, model/default and automatic-controller/health gates remain open.

[Exact-build source proposals](REPAIR-SOURCES.md) remove manual package SHA/size
entry from local eef/eefn repair: check an owner-selected HTTPS descriptor, then
approve the retained source/build/slot-bound UUID. No source/token is retained,
no publisher is hardcoded, and existing admission/no-replay checks still own the
artifact boundary. Offline inspection separates proposals from approval/history.
Both full feature modes pass 1,002 tests plus one ignored each, and twenty native
suites pass against unchanged apps/helpers after a Python fixture startup/deadline
assumption was corrected with explicit post-start process-retirement evidence.
These are source proposals, not automatic discovery/repair, remote source planning,
publisher-signature, successful packaged HTTPS, physical or stable acceptance.

[Durable repair receipts](REPAIR-RECEIPTS.md) add bounded admission-before-I/O,
non-replayable operation IDs and OS-lease-based interruption observations to
local/approved remote repair. Offline status describes the invoked executable,
not an uninspected service's restart or health state; damaged selectors do not
hide available receipts. Both full feature modes pass 990 tests plus one ignored
each, and nineteen native suites pass against unchanged apps/helpers. CI remains
a local draft at the owner's request. This closes a repair evidence gap, not
automatic repair, runtime-health, physical or release acceptance.

[Explicit package repair](PACKAGE-REPAIR.md) stages verified same-build Windows
bundles without overwriting loaded files, settings or models. Offline
status/rollback and approved remote node repair are command/backend-owned;
ordinary restart selects the physical generation, while model-only activation
does not. Both full feature modes pass 981 tests plus one ignored each, and
eighteen native suites pass. This is not an automatic repair controller,
live-service health certificate, packaged HTTPS/physical two-PC test or stable
release acceptance; those gates and the model/default work remain open.

[Selected-bundle resolution](BUNDLED-COMPONENTS.md) passes both full feature modes
(971 tests plus one ignored each) and sixteen native suites after a fixture
reproduced loading an old root plugin beside a newer executable.
The backend keeps managed Python/plugins/stock llama.cpp with the running bundle,
preserves owner overrides, and adds read-only setup guidance. This is not an
automatic repair controller or default/model-quality/release acceptance.

[Atomic settings publication](ATOMIC-SETTINGS.md) passes both full feature modes
(959 tests plus one ignored each) and fifteen native suites, after regressions
reproduced `.next` clobbering, rename-denial fallback and unsafe installer secret
publication. A common helper removes settings/backup in-place overwrite fallback
without adding the node runtime to the installer. This does not close outstanding
dependency/model-quality, physical or release gates.

The [one-attempt prompt approval path](PROMPT-MODEL-APPROVAL.md) passes both full
feature modes (939 tests plus one ignored each) and fourteen native suites.
It supplies explicit durable setup consent without a dashboard or permanent move
to auto mode. Default/model-quality and full first-run acceptance remain separate.

The opt-in [scoped setup-activation path](MODEL-ACTIVATION.md) passes both full
feature modes (928 tests plus one ignored each) and fourteen native suites.
It retains a one-shot private configuration for a model-only-scope runtime restart,
refuses unrelated pending runtime changes, preserves later owner edits, and does
not piggyback a pending application version. Loading, inference quality, approved
defaults and stable-release acceptance remain separate gates.

The opt-in [backend model-setup runner](MODEL-SETUP-RUNNER.md) now has both full
feature modes passing 917 tests plus one ignored each and thirteen native suites.
It uses the existing installer/receipts, rechecks policy/runtime/model identity
around asynchronous work, preserves existing selections, prefers the configured
Ollama service in auto mode, and can configure verified CPU cache artifacts.
Interrupted attempts remain unknown rather than replaying. Old inactive
preferences are not download consent. Automatic application, an approved default,
physical-device and release acceptance remain unfinished; no UI controller is
introduced.

The [unavailable-model control fix](UNAVAILABLE-MODEL-CONTROLS.md) removes artifact
health as a prerequisite for unrelated owner saves: retained model/projector
references can remain unavailable while permission revocation and other core
controls work. Introduced references are still validated against startup's
configuration directory. Native core-work, restart, local/remote consent and
selection regressions pass. This is a reliability prerequisite for setup
automation, not model-health, bootstrap-runner or release completion.

The [bootstrap-policy foundation](MODEL-BOOTSTRAP-POLICY.md) adds shared node/eef
commands, exact owner catalog bindings and runtime/revision-fenced saves.
Absent legacy settings preserve existing setup; older/generic saves cannot erase
opt-outs or reset versions. Opaque unsupported setup metadata does not block
unrelated core owner controls. This is not the bootstrap runner, an approved
default manifest or automatic installation; those remain required next steps.

The subsequent [stop inspection commands](STOP-INSPECTION.md) separate historical
evidence from mutating cancellation. They read the original executor's retained
intent after reconnect with the same pinned issuer, without signalling work,
reconciling coordinator tracking or inventing physical-stop proof. Offline
executor inspection does not initialize or repair journals. This is an
uncertainty/diagnostic increment, not continuous-workload or release completion.
Both full feature modes pass 886 tests plus one ignored each and eight public
native suites pass. A finite-audio main-thread stack regression exposed during
verification was fixed by bounding the connection future frames; no OS stack,
permission or deadline increase was used. Physical/release gates remain open.

Existing jobs stop now has an [exact grant stop path](GRANT-STOP.md): durable
owner/origin intent, backend wakeup, one saved send attempt per scope, concurrent
peer targeting, node pre-admission consumption and accepted-grant cancellation.
Replies prove durable intent, not universal physical stop or rollback. Native
process and synthetic paired-audio cases plus six existing public suites pass;
both workspace/all-target feature modes pass 873 tests plus one ignored each.
No UI controller, permission widening or lease renewal was added. Physical and
stable-release acceptance remain open.

The shared consumed-grant outcome loop now retires its executing future before
final blocking journal I/O. A held-journal regression reproduces delayed cleanup
on the previous baseline and passes after the fix, including native parent/child
exit after permission revocation while storage stays locked. This is an adapter
cleanup prerequisite, not remotely acknowledged jobs stop, external-effect stop
or full release acceptance. Six public regression suites and both full feature
modes pass (860 tests plus one ignored each); see
[scope and evidence](PROCESS-LIFETIME.md#executor-retirement-before-final-grant-checkpoint-subsequent-increment).

Python adapter budgets now have typed local/eef show/configure commands with
saved/applied separation, runtime/digest fences and current local consent for
remote writes. An optional Windows owned-job commit ceiling covers each bridge
host and its descendants using existing native containment; defaults are
unchanged. This is not node-wide RAM/VRAM/CPU accounting or aggregate quotas.
Native allocation/descendant and public command/fault regressions pass; both
workspace/all-target modes pass 855 tests plus one ignored each. Physical and
full release acceptance remain open. See [scope and commands](PYTHON-BRIDGE.md).

Finite audio now has [JSON-free typed authoring](AUDIO-REQUESTS.md). Fresh
disclosed registrations supply unambiguous endpoint resources; immutable intent
and exact concrete choices share the existing review journal. Receipt reuse
keeps those choices after resource/disclosure changes and coordinator restart,
without fresh resolution, inference or execution. Focused/public synthetic
command and fault cases pass; both workspace/all-target feature modes pass 847
tests plus one ignored each. Physical hardware and stable-release gates remain.

Typed local/eef relay setup now creates missing resource declarations and selects
a receiver port without user JSON or port numbers. Existing bindings/settings
survive repeated setup; ambiguous/disabled/foreign resources are not substituted.
Setup never enables permissions, opens a listener or starts media/restarts.
The separate `peer-transfers` switch retains existing limits; current local
management consent gates eef writes. Public synthetic command/fault cases pass.
This is not complete first-run dependency/model setup or physical acceptance.
Finite authoring is described above. See [setup workflow and scope](RELAY-SETUP.md).

Advanced opt-in finite audio now connects the existing microphone and playback
adapters to paired consumed grants and authenticated peer transport. Public
commands pass synthetic one-PC acceptance, not finished continuous media or
physical two-PC acceptance. Review discloses both media operations; saved
permission/receive-route changes fence active work, and matching endpoint content
reports are required.
Defaults remain off; complete non-coder media workflow, strong-stop and release
gates are not complete. See
[contract and limits](PEER-TRANSPORT.md#finite-capture-to-playback-unreleased-advanced-configuration).

The Python-backed capture/extension boundary now uses bounded request/stdout/
stderr exchange, one I/O deadline and existing Windows owned-job containment.
Parent grants and pipeline stages tighten its result pipe, and failures retain
static private-output-free causes under existing uncertain consumed outcomes.
Saved/applied bridge policy remains a node setting, not work authority. See
[contract and scope](PYTHON-BRIDGE.md). This is a prerequisite correction for
resource/media integration; the audio extension above uses it for finite capture
and playback, not continuous streaming.

The opt-in native `NodeClient` peer executor now consumes exact paired grants
and owns bind/readiness/accept/connect through the existing lease/policy watcher.
The static-buffer mode requires explicitly bound finite memory sources or
verification-only receivers; the audio extension above adds opt-in app startup.
Earlier native loopback cases exercise transport and retained authority, not
public installed-node commands,
media or physical two-PC acceptance. See
[native delivery and remaining scope](PEER-TRANSPORT.md#native-finite-delivery-executor-unreleased-app-startup-remains-disabled).
Continuous producer/sink integration, joint recovery, strong stop, aggregate
supervision and the full release gates remain unfinished.

Controlled restart now awaits the existing node future and its retained owned
model cleanup. One applied deadline includes stop admission and group/root
observation, with an old-server barrier preventing replacement or version
handoff under uncertainty. Owner-directed retry checks that same barrier, never
replays inference/work or enters an automatic restart loop. See
[contract and measured scope](MODEL-SHUTDOWN.md). Abrupt death, physical resource
release, shared services, continuous pipeline stop and full release gates remain
separate requirements.
Both final all-target modes pass 745 tests plus one ignored each; public
loading/ready restart, lifecycle/policy and cached real CPU regressions pass.
No physical second-PC or default-model acceptance is implied.

Targeted owned-GGUF unload now separates pending withdrawal from observed exit.
Windows observes its exact owned job empty and reaps the root under one deadline;
errors/cancellation/late results become an unreloadable same-runtime unconfirmed
state instead of `unloaded`. Group cleanup cannot erase that fence. Exact owner
status exposes the state while registration retains a conservative legacy
busy/error view. See [contract and verification](MODEL-LIFECYCLE.md#targeted-unload-observations-unreleased).
Both all-target feature modes pass 739 tests plus one ignored each; public
lifecycle/startup/policy and cached real-CPU unload/reload regressions pass.
This does not complete ordinary group-stop observation, physical resource release,
continuous pipeline termination, shared-service control or the remaining release
acceptance requirements.

A balanced replacement for the prompt's ambiguous-only illustration fails both
backend comparisons: all eighty accepted, but 36/80 label matches versus 51/80
and eighteen required questions lost. Its source and candidate-only test are
removed; the committed prompt is restored. Removing unnecessary questions is not
acceptable if essential missing details become assumptions. See [frozen results
and restoration checks](INTERPRETER-QUALITY.md#rejected-balanced-illustrations-2026-10-18).
Next interpretation work needs stronger grounding/method/model evidence, not
repeated prompt additions or relaxed expectations. No default, bootstrap,
physical-node or release gate is closed by this rejected experiment.

The evaluator now covers both verified owned CPU GGUF and existing shared Ollama
through the same production preview and frozen cases/scorer. Both suites finish
on both: CPU remains 14/20 and 12/20, with all forty proposals unchanged; Gemma/
Ollama scores 13/20 and 12/20 and unnecessarily questions every clear case.
All eighty are structurally accepted, none is default-approved. Profile/resource
identity is kept distinct, and synthetic admission/abort/no-replay/reference
checks pass without production Rust, prompt, schema or rubric changes. See
[baseline and full scope](INTERPRETER-QUALITY.md#two-backend-frozen-case-baseline-2026-10-18-no-default-approval).
Clarification quality, bootstrap, physical and release acceptance remain open.

Incomplete completions now carry optional static, text-free causes under the
existing error code, including reasoning-only output exhaustion. Both adapters,
preview/resolution/preparation and public input/answer history regressions pass;
both suites pass 735 tests plus one ignored each. Private opt-in capture confirms
the Qwen failure consumed its cap in reasoning despite a false request hint.
Another already-installed model completes one bounded preview in 7,196 ms, but
asks an unnecessary clarification. No model-name workaround, raw reasoning
promotion, automatic retry/default selection or semantic approval follows. See
[evidence and limits](INTERPRETER-COMPLETION.md). Full model quality, bootstrap,
physical and stable-release gates remain unfinished.

Owner request commands now optionally choose a 1–120-second inference allowance;
omission preserves the 20-second default and old request shapes. The option
propagates through input/answer model stages with bounded client/workflow waits,
without changing token caps, authority, persisted identity or replay behavior.
Both suites pass 732 tests plus one ignored each, and public synthetic timing/
history regressions pass. A separate existing-Ollama preview with explicit 120
seconds returns in 39,689 ms but fails as incomplete after the provider reports
512 generated tokens. This enables slower-call inspection, not accepted model
quality or bootstrap. See [evidence and limits](INFERENCE-TIMING.md).
Reliable completion/interpretation and physical/release gates remain unfinished.

The same lifecycle worker now supports explicit shared-Ollama preparation with
owner-approved commands, applied selection/policy/runtime checks, exact installed
digest, bounded receipts and empty-message loading. `auto` follows the actual
applied engine. Shared cancellation/timeout is not forced unload or proof of
termination. Both suites pass 726 tests plus one ignored each; public synthetic
identity/authority/cancellation regressions pass. Real existing-provider
preparation completes in 12,982 ms with matching digest/context, but the one warm
preview still times out at 20,026 ms. The full fixture is failed, not model-quality
or latency acceptance. See [evidence and remaining scope](OLLAMA-PREPARATION.md).
Automatic bootstrap, reliable interpretation and physical/release gates remain.

Owner commands now save/reset a node-wide optional Ollama context window through
the existing lifecycle policy service, preserving inherited defaults and explicit
restart semantics. Both suites pass 720 tests plus one ignored each; synthetic
command/provider checks pass. A real already-installed larger Ollama model
receives the requested 4,096 context but cold loading exceeds the unchanged
20-second preview deadline. This is failed cold-start evidence, not reliable
inference or quality approval. Explicit shared-provider preparation/readiness,
the full quality comparison, bootstrap and release acceptance remain open. See
[contract and measured scope](OLLAMA-CONTEXT.md).

An optional pinned `qwen3-1.7b` manual catalog entry now has explicit public-
command download/hash and real CPU lifecycle evidence. It remains unapproved
for default use: four fixed production evaluations accept all twenty proposals
each, but match only 9/20, 7/20, 8/20 and 6/20, with widespread copied goals.
The declared alternate sampling profile is not adopted globally. One 1.11 GB
artifact is retained in isolated validation storage without copies; installed
apps/physical nodes, existing selections and default bootstrap remain unchanged.
See [provenance, scope and failed quality evidence](MODEL-CANDIDATE-EVALUATION.md#optional-qwen3-17b-candidate-2026-10-17-not-default-approved).
Better interpretation/model selection and full default/bootstrap acceptance
remain required; a structurally valid proposal is not useful intent or authority.

The next interpreter reliability increment expresses the validator's existing
clarification decisions as two complete generation alternatives: clear proposals
have no question and require known labels; questioning proposals retain uncertainty.
Both keep the same fields/limits and cannot add authority. The independent
validator and prompt are unchanged, with no repair/fallback. Both suites pass
715 tests plus one ignored each; real CPU evaluations reproduce all forty prior
parsed proposals (20 accepted per suite, 14/20 and 12/20 matches), so semantic
quality is not improved or approved. Public preview and pinned-TLS input/answer
regressions pass. New evaluation/capture records fingerprint schemas separately
from prompts, retain old report shapes and reject changed hashes/overwrites.
See [evidence and limits](INTERPRETER-QUALITY.md#generation-clarification-consistency-2026-10-17-unreleased).
Default model/bootstrap, physical and release gates remain unfinished.

A later default-interpreter experiment appended a decision checklist without
changing the schema/validator or frozen expectations. It was rejected: the two
real CPU development suites accepted 19/20 each and matched 14/20 and 11/20,
versus baseline 20/20 each and 14/20 and 12/20. Fewer literal copied goals did not
justify lost acceptance or incorrect continuous labels. The original prompt is
restored and both suites pass 714 tests plus one ignored each, with a matching
fresh prompt hash and public preview regression. See
[negative evidence and exact static appendix](INTERPRETER-QUALITY.md#rejected-decision-checklist-experiment-2026-10-17).
No prompt change or default approval is retained; model-quality/bootstrap and
release acceptance remain open.

The next first-run command increment adds explicit `--activate-backend` to
interpreter assignment and installed-GGUF selection with interpreter assignment.
It saves role and provider atomically, preserving the old provider unless asked;
no automatic load/restart or default-artifact choice follows. Exact-provider
confirmation, no-op writes, invalid/disabled targets, cache rejection and remote
approval remain enforced. Both suites pass 714 tests plus one ignored each;
public local/remote regressions and an opt-in full-size cached CPU startup/unload
pass. See [measured evidence](INTERPRETER-SETUP.md#acceptance-and-remaining-setup).
No model is downloaded/copied or inferred by these new acceptance checks, and
default quality/bootstrap, complete first-run and physical/release gates remain.

The installed-selection failure follow-up distinguishes correlated preparation
rejection from uncertain save/transport outcomes. Both CLIs generate fresh
request IDs; strict no-write reports require the exact node/command/correlation,
static cause and flags. Lost/stale/malformed reports and later save errors remain
uncertain, without replay or a deduplication claim. Both suites pass 710 tests
plus one ignored each. Fresh executable local and coordinator-mediated synthetic
cache regressions pass, including stale-rejection substitution after a real save;
see [evidence and boundaries](INSTALLED-MODEL-SELECTION.md#verified-scope).
This improves failure usability, not bootstrap, real-model quality, physical
acceptance, strong termination or release completion.

The unreleased [installed GGUF selection command](INSTALLED-MODEL-SELECTION.md)
selects a verified node-cache text artifact by ID without caller paths or ports.
Optional explicit interpreter assignment shares the existing atomic role service;
provider, unrelated settings and matching owner tuning/extensions survive. Local,
offline and approved eef-mediated commands share asynchronous verification and
snapshot/approval rechecks. Both suites pass 708 tests plus one ignored each;
synthetic-cache CLI and remote protocol fixtures pass without loading/downloading
weights or restarting. An existing 1.28 GB cache is also fully verified and
selected offline in a new test config without copying or loading weights.
This removes a setup step, not default bootstrap, model
quality, full first-run, real-model/physical or release acceptance gates.

The unreleased [interpreter rejection diagnostics](INTERPRETER-REJECTIONS.md)
preserve the owner-command error code while exposing a typed, static cause and
readable guidance for invalid proposals. Rejected text/parser excerpts are not
returned, no output is repaired or retried, and authority/validation stay unchanged.
Both suites pass 703 tests plus one ignored each; expanded public preview and
durable review/resolution regressions pass with redaction and unchanged saved
drafts. The prompt is unchanged. Better failure explanation is not semantic
quality, automatic bootstrap, physical acceptance or release completion.

The unreleased [application-context prompt increment](INTERPRETER-QUALITY.md#application-context-increment-unreleased-no-default-approval)
explains eef nodes and origin-relative references while preserving the original
ambiguity, schema and authority rules. Both suites pass 701 tests plus one ignored
each; public preview and production 2B comparisons pass their harnesses. Quality
label totals remain 14/20 and 12/20, with fewer copied sample goals and mixed
per-case changes. No expected-ambiguous case loses clarification in those runs,
but unnecessary questions and placeholder goals remain. This is factual context,
not solved interpretation, default approval, automatic bootstrap or a release.

The optional [2B interpreter baseline](MODEL-CANDIDATE-EVALUATION.md#completed-2b-baseline-evidence-not-default-approval)
now passes an explicit external verified download and same-PC real CPU lifecycle
checks without model copies or personal selection changes. Both unchanged-prompt
quality suites accept 20/20 schema outputs, but label matches are only 14/20 and
12/20; copied instructional goals occur in 16 and 14 cases. This is failed default
quality evidence, not automatic bootstrap approval, physical acceptance or a new
release. A separately tested field-description prompt regressed clarification and
both label scores; it was rejected and the previous prompt restored, with
[comparison evidence](INTERPRETER-QUALITY.md#rejected-prompt-experiment-field-descriptions-instead-of-sample-answers).

The next unreleased [model-transfer recovery increment](MODEL-TRANSFER-RECOVERY.md)
recovers interrupted pinned GGUF responses within one explicit install job,
with exact remaining-byte ranges, eight attempts, a one-hour transfer budget and
complete SHA-256 verification before publication. Both suites pass 700 tests;
local TLS recovery and existing model-command regressions pass. The optional 2B
interpreter remains experimental: external transfer, quality and default
bootstrap acceptance are not implied, and no installed app or release changes.

The next unreleased [registration receipt increment](REGISTRATION-RECEIPTS.md)
negotiates a nonce/runtime/session-bound acknowledgement over existing encrypted
framing. Setup/status distinguish accepted registration from a local write,
queue readiness and interpreter configuration. Older peers/reports stay unknown,
and receiver retirement suppresses historical accepted labels. It is neither
execution authority nor a liveness lease or complete onboarding/release gate.
Both final suites pass 698 tests; private local enrollment receipt observation,
older report/peer compatibility, blocked-output/no-replay and owner-HTTP boundary
regressions pass locally, with measured scope in the linked document.

The next unreleased [owner HTTP socket-boundary fix](OWNER-API-BOUNDARY.md)
requires real loopback TCP peer metadata before the existing Host/origin checks.
Forged headers no longer suffice on wildcard owner listeners; missing peer
metadata fails closed. The authenticated remote node gateway is unchanged.
OS-user isolation and authenticated remote owner/proxy access remain outside
this fix; a loopback check alone provides neither guarantee.
Both suites pass 694 tests. A real non-loopback IPv4 socket fixture changes the
retained forged-header HTTP 200 baseline to HTTP 403 on both apps, while local
enrollment/credential/setup regressions pass; physical/OS-user scope remains open.

The next unreleased [explicit local enrollment workflow](LOCAL-ENROLLMENT.md)
extends same-PC discovery into owner-approved private preparation, separately
consented/authentication-state-bound coordinator restart, exact applied-state
readback and file-free node pairing. It preserves paused preferences and feature
permissions, refuses different/revoked trust and does not retry writes. It does
not close default model/bootstrap, final registration observation, graphical
installer/onboarding or physical/versioned release acceptance.
Both final suites pass 693 tests; local two-node enrollment, lost-reply/no-replay
and existing credential/setup regressions pass with evidence in the linked doc.
Loopback owner controls remain distinct from the authenticated public node
gateway; network-exposed/multi-user owner-API boundary acceptance is still open.

The next unreleased [same-PC setup plan](LOCAL-SETUP-PLAN.md) provides secret-free
local coordinator discovery and port-free node-owner inspection, independently
of legacy shared-key pairing and the browser. It is read-only; private first-run
provision/apply/handoff and completed registration are not implemented by this
checkpoint and remain required. Both suites pass 687 tests; final headless local
credential/setup fixtures pass with the scoped evidence in the linked document.

The next unreleased [private invitation recovery command](NODE-CREDENTIALS.md#recover-an-existing-private-invitation-unreleased-after-alpha6)
exports existing saved exact-node trust without rotation or writes. It honors
saved revocation even before restart and feeds the existing file-free node pairing
adapter. That adapter waits on bounded read-only local-runtime initialization
before its one pairing submission, rather than failing an early startup race.
This is a resumable setup prerequisite, not automatic first-run
discovery/provisioning, completed pairing or release acceptance. Both final suites
pass 682 tests; two logical-node headless recovery/registration/finite-execution
checks pass locally. The linked credential document records both the retained
startup failure and scoped final evidence; physical acceptance remains open.

The subsequent [input-channel readiness increment](INPUT-CHANNEL-READINESS.md)
installs the local receiver before publishing Connected and separately exposes
unavailable/ready/busy queue observations in status, diagnostics and setup. No
probe, capacity reservation, extra queue or replay is introduced. This addresses
the known publication ordering, not atomic coordinator/model/workload readiness
or completion of physical/onboarding/release acceptance. Both suites pass 677
tests; headless setup/permission checks and a blocked-output reconnect regression
pass locally, with measured scope in the linked document.

The following unreleased [feature-permission commands](FEATURE-PERMISSIONS.md)
expose whole-feature allow/deny/inspection through the same node services and
current owner-approved coordinator channel. Legacy scopes/limits survive,
stale runtime/digest and revoked remote approval reject writes, and saving is
separate from applying or authorizing work. This improves command-based setup;
it does not finish first-run automation, media availability, strong Stop or
physical/versioned release acceptance. Both final suites pass 674 tests; the
headless public acceptance observes real reviewed file work and 254 ms contained
native cleanup on permission loss. A startup-wait fixture failure is retained,
and the existing connected-before-mailbox publication window remains a separate
reliability follow-up, as recorded in the linked document.

The unreleased [plain-language setup check](SETUP-CHECK.md) explains the running
node's connection, private receipt configuration, saved/applied interpreter and
pending settings through one shared command service. It uses the actual
interpretation selector, keeps unavailable observations explicit and never
infers, mutates or grants execution. It improves understanding of incomplete
setup, not automatic private pairing, verified/default bootstrap, model quality,
the setup wizard or physical/versioned release acceptance. The final suites pass
665 tests per feature mode; headless setup and existing preview regressions pass
locally, as recorded in the linked document.

The subsequent unreleased [selected-GGUF lifecycle](MODEL-LIFECYCLE.md) provides
runtime-owned per-selection load/unload/status/cancel commands through the node
and approved eef owner adapters. Exact runtime/generation receipts prevent
replay; active inference pins block unload; current owner authority and load
ownership are checked at application. The existing Windows process-tree guard
also contains GGUF children. This does not finish full lifecycle, general local
pipelines, default interpreter bootstrap or physical/versioned release acceptance.
The following [owner policy](MODEL-LIFECYCLE-POLICY.md) adds configurable eager/
manual startup, operation bounds and opt-in monotonic idle unload, preserving
default behavior and saved/applied separation through command services.
An additional owned-GGUF on-demand path loads only for the requesting operation,
hands health readiness directly to an inference pin, and retains deadline/failure
uncertainty without implicit retry. Cold availability remains distinct from
readiness. Actual resident metadata now feeds the existing warm routing score.
Shared Ollama requests now have a command-configurable retention preference
(inherit by default, bounded duration or explicit indefinite retention), separate
from owned process control. It does not imply exclusive/shared backend ownership,
observed residency or autonomous unload. Full Ollama lifecycle, broader per-model policy, measured resource admission
and startup-cost scheduling remain open. The dashboard owns none of this behavior.

The next unreleased increment adds owner thinking request hints (inherit/default,
disabled, enabled) through the same command policy, exact runtime/CAS and remote
approval checks. Saved changes apply only on explicit restart; no backend/model
name is special-cased and inference callers cannot override the owner hint.
Real CPU lifecycle acceptance passes with an optional pinned Qwen 3.5 0.8B text
artifact and disabled hint, but the unchanged interpretation rubric scores only
8/20 matches. It remains experimental, not the automatic default; stronger
quality/bootstrap and physical acceptance are still required. See [measured
results and remaining scope](INTERPRETER-QUALITY.md#qwen-35-candidate-and-thinking-request-hints-2026-10-14).

The subsequent [lightweight telemetry increment](HEARTBEAT-TELEMETRY.md) removes
unused process-table scans from node heartbeats and keeps OS queries off async
workers. Fresh public finite recurrence passes, but ordinary scheduling still
fails a later activation with confirmed stale heartbeat age and zero issued
attempts. Journal/runtime responsiveness remains an open reliability gate; no
freshness, expiry, replay or authority fence has been relaxed.

The next [owned timer checkpoint worker](AUTOMATION-SCHEDULES.md#owned-periodic-journal-worker-subsequent-increment)
keeps periodic journal processing off async workers and drains even queued
callbacks during shutdown, without replay or new execution authority. The
unchanged ordinary schedule and finite/native public regressions pass locally;
full suites pass 612 tests in each feature mode. Other journal paths, loaded-
system/physical acceptance, strong stop and the remaining roadmap stay open.

The next [owned schedule inspection increment](AUTOMATION-SCHEDULES.md#read-only-command-inspection-worker-subsequent-increment)
keeps read-only Show/List off async workers with a separate single-flight slot,
drains cancelled/queued callbacks during shutdown and reads the exact linked job
with its schedule under one validated snapshot. Fresh full suites pass **615
tests** per feature mode. Public recurrence and commit-time timing failures
remain open; unchanged failed evidence is retained. Synchronous grant-report
journaling under the shared pending-request mutex is a confirmed next code path
to address at that checkpoint, not an established complete failure cause. No release, installed
node update, UI work or relaxation of authorization/deadline fences follows.

The subsequent [owned grant-report callbacks](GRANT-REPORT-JOURNAL.md) move
durable report saves off async workers and out of the shared correlation lock.
Late ACKs are privately fenced; bounded callback/result ownership is drained
even after waiter/Stop cancellation. Full suites pass **623 tests** per feature
mode, and fresh public debug scheduling, finite recurrence and native process
checks pass locally. Fresh optimized binaries/examples and the same public
release checks also pass, as recorded in the linked report-worker document. Earlier
failures, same-session frame blocking, other synchronous paths and physical/load
acceptance remain open; no stable release or installed-node update is implied.

The next [framed-session responsiveness increment](GRANT-REPORT-JOURNAL.md#framed-session-responsiveness-follow-up-unreleased)
keeps heartbeats/control replies flowing on a node's connection during journal
saves, with one session-owned FIFO consumer, count/serialized-byte bounds and
unchanged processing-time ACK/order/lease fences. Malformed/overloaded sessions
retire uncertain; started saves remain owned. Full suites pass **631 tests** per
feature mode and fresh debug public scheduling/pipeline/native checks pass.
Optimized binaries/helper build; ordinary/native tests pass, while the pipeline
runner has another unexplained `0xc0000409` exit before any retained job.
Private phase diagnostics and a verified portable runner produce a subsequent
passing pipeline check, without proving that original crash's complete cause.
Both observations and the still-open runner/physical/load acceptance are recorded
in the linked document. Other synchronous paths,
physical/load acceptance and the complete bootstrap/media/resource/peer/cluster/
installer/security requirements remain open before stable 0.4.0.

The next [interpreter-quality investigation](INTERPRETER-QUALITY.md#further-rejected-variants-2026-10-14)
evaluates four prompt/generation-order variants through the real isolated CPU
node using the existing 1.5B artifact. None meets bootstrap quality; every
experimental production change is restored rather than approved from accepted
JSON or a partial label score. Full prompt-sequence references, matching binary
hashes and exclusive private capture improve reproducibility without inference
or execution. Restored full suites still pass **631 tests** per feature mode and
public preview/review regressions pass. Stronger quality/held-out/physical evidence
and automatic verified bootstrap remain required; no model, node or release update
is implied, and the complete roadmap scope remains unchanged.

Another definition-only prompt trial on the optional 0.8B candidate regresses to
zero matches and is restored completely. An additional case set frozen before
its first evaluation scores only 7/20 with the restored production prompt.
Known-case-set/hash checks and metadata-only reference capture tests are retained;
no model/prompt default or production behavior changes. These [negative results](INTERPRETER-QUALITY.md#rejected-definition-only-prompt-and-additional-cases-2026-10-14)
do not close interpreter/bootstrap or independent physical acceptance.

A subsequent [formatting-only diagnostic](INTERPRETER-QUALITY.md#formatting-only-backend-diagnostic-2026-10-14)
uses the shared bounded prompt/schema reference and an isolated node-owned CPU
runtime, without generation or a coordinator. It confirms preserved reference
text and thinking-prefix changes in the pinned backend, but is not actual-wire
capture, semantic quality or remote attestation. Both feature modes pass 639
tests and the public preview regression passes. Controlled sampling/candidate
evaluation is still needed; no default or installed-node change is implied.

The next unreleased increment exposes bounded owner interpreter sampling through
the same policy commands and runtime/revision fences. Integer-thousandth storage
keeps old default digests exact; optional hints are applied only to interpretation,
clarification and method preparation after explicit restart, not generic work.
Headless approval/saved-applied/reset checks pass, but a real sampled profile
scores only 4/20 original and 5/20 additional matches and is not made default.
See [measured scope and remaining gates](INTERPRETER-QUALITY.md#owner-interpreter-sampling-and-rejected-sampled-profile-2026-10-14).
Per-model overrides and full bootstrap/physical acceptance remain open.

A following [owned-GGUF memory ceiling](MODEL-MEMORY-LIMITS.md) adds optional
Windows job-commit enforcement before model code resumes, bounded owner commands
and honest saved/runtime registration fields. Native descendant allocation tests
and real CPU error/reset/restart acceptance pass locally. This is not working-set
RAM, VRAM, shared-Ollama control, aggregate resource admission or physical-network
acceptance; the full resource/lifecycle/bootstrap/release gates remain open.

The next [owned-job accounting increment](OWNED-JOB-ACCOUNTING.md) reports native
Windows job ceiling/peak commit, process count and cumulative CPU ticks through
existing lifecycle status. Missing, unsupported and failed observations stay
explicit, and samples are not routing/admission authority or current RAM/VRAM
measurements. Old snapshots remain compatible; complete measured admission,
cross-platform and physical/bootstrap/release requirements remain open. Both
feature-mode suites pass 660 tests; public lifecycle and cached real CPU-model
checks pass locally, with detailed scoped evidence in the linked document.

The unreleased [explicit result recovery](RESULT-RECOVERY.md) increment reconciles
an idle interrupted reviewed attempt from exact retained completed evidence,
preserving original uncertainty/ACKs and preventing implicit continuation. It
extends the existing durable job system, not a parallel runtime. Read-only result
inspection remains unchanged. Automatic reconciliation, full safe continuation,
strong termination and automatic continuation remain open; localhost tests
do not replace physical acceptance or complete the roadmap.

The next unreleased [execution boundary](EXECUTION-BOUNDARY.md) makes reviewed
grants mandatory in the public eef core and on the node's ordinary RPC receiver.
It retires legacy workload admission/dispatch/resume, moves `--ask` and node
HTTP input to durable review, and migrates text-job creation to review/compilation.
No second node runtime, model/RPC fallback or configuration opt-out is introduced.
The following checkpoints cover client/regression migration and initial automatic
source-bound preparation. Answer workflows and physical acceptance remain open;
this is not finished first-time automation.

The following unreleased [client acceptance checkpoint](CLIENT-ACCEPTANCE.md)
migrates model-management, browser and real-model regressions to reviewed grants.
It fixes last-workload diagnostics and adds actionable interpreter setup guidance,
without a visual UI redesign or automatic role selection. It exposes two
remaining onboarding requirements: owner-pinned grant pairing and interpreter-role
configuration must become a usable non-coder command/client flow. Passing these
fixtures with explicit setup is not completion of that requirement or stable 0.4.0.

The next unreleased [input workflow](INPUT-WORKFLOW.md) shares normal CLI/HTTP
input with a runtime-owned preparation policy. Fresh configurations can prepare
eligible one-shot requests awaiting approval; older missing policies remain
review-only. It preserves complete source lineage and separate receipts, fails
busy without queueing, and prevents implicit continuation after uncertainty or
runtime change. Reusing input only inspects origin-owned history. Owner approval,
execution, answer-triggered workflows, durable automation and reusable bounded
approvals are not supplied by preparation policy; the full release scope remains.

The subsequent [answer workflow](ANSWER-WORKFLOW.md) adds a separate applied
resolution policy and explicit target/revision input through shared node commands.
eef records new answers' exact source revision/digest atomically; legacy unknown
evidence stays unknown. Bounded resolution/preparation keeps original history and
awaits approval, while partial/reused receipts cannot trigger implicit continuation.
This covers initial answer triggers, not durable automation definitions, reusable
approval policy, general planning, complete onboarding or physical acceptance.

The next [explicit interpreter setup](INTERPRETER-SETUP.md) increment lets the
owner move only the interpreter role to one existing selection atomically through
node or approved coordinator commands. Other roles/restrictions survive, saved
and applied models stay separate, and no model/provider is chosen automatically.
This removes multi-write hint editing, not the default bootstrap/quality or
friendly private pairing requirements. Complete non-coder setup remains open.

The next [production interpreter evaluation](INTERPRETER-QUALITY.md) adds a fixed
twenty-case semantic rubric through the actual node preview path, plus bounded
backend JSON generation hints. The tested CPU candidate accepts 10/20 proposals
but matches only 3/20 semantic expectations; it remains unapproved as a default.
Formatting hints never replace independent validation, approval or execution
policy. This is quality evidence, not completion of bootstrap or automation.

The follow-up adds an optional exact-artifact 1.5B manual catalog choice and
command-driven real download/inference evidence. It accepts 18/20 proposals and
matches 12/20 labels, but inspection finds copied placeholder goals/questions;
two value-free prompt experiments regress semantic labels and are reverted.
Neither candidate is approved as a default. The production harness now records
a shared-prompt reference hash. Automatic bootstrap, held-out faithful-language
evaluation and physical resource acceptance remain open; no UI, installed node
or release/feed mutation occurs.

The subsequent [file-free private pairing input](NODE-CREDENTIALS.md#file-free-invitation-input-unreleased-after-alpha6)
adds a shared exact-node/runtime command for private API bodies and bounded piped
CLI input. It preserves identity, permissions, models and paused preference,
separates saved/restart-requested from completion, and rejects unconfirmed replies
without fallback/replay or secret echo. Existing file pairing remains compatible.
This removes an intermediate invitation file for clients/automation, not owner
provisioning, automatic private same-PC pairing, bootstrap or complete non-coder
onboarding. UI assets and installed nodes are unchanged.

The subsequent [local-model CPU settings](MODEL-CPU-THREADS.md) provide per-model
bounded worker configuration through the shared node/approved coordinator
commands. Saving preserves roles/files/provider and differs from applying;
reselection cannot silently clear the count. The launcher configures generation
and prompt workers together and passes explicit zero GPU layers for the CPU
choice. These are backend settings, not CPU-percent/RAM quotas or full workload
budgets. Default bootstrap, native termination, measured physical resource limits
and all other release gates remain open.

The subsequent [bounded node output](TRANSPORT-OUTPUT.md) increment applies one
existing-session write guard to ordinary replies, heartbeats and all remaining
node frames. Failed/partial output retires the connection before another frame
can append; reconnection does not replay mutations, grants or submissions.
Outgoing encoded frames obey the existing receiver limit. Real TCP fault and
actual headless-node command fixtures cover retirement/reconnection, not native
stop, physical two-PC behavior, the intermittent busy reply or automation.

The next [durable automation definition](AUTOMATION-DEFINITIONS.md) increment
adds exact compiled-source authoring/inspection/removal through shared node
commands, inside the existing job journal and quotas. Definitions stay disabled;
compact removal receipts prevent creation-ID reuse from recreating them. Source
snapshot retention is not reusable approval, current executor readiness or a
timer. Bounded owner authorization, atomic occurrence admission, safe triggering,
overlap/restart/missed-trigger handling and full physical execution remain open.

The follow-up adds an `eef automations` local-owner CLI adapter for the same
disabled-definition service, preserving node-origin lineage and exact receipts.
Lost/corrupt/negative writes are inspected rather than replayed; this is command
coverage, not reusable authorization or scheduling. A separate checkpoint
diagnostic increment preserves bounded private coordinator rejection text while
keeping possible writes uncertain. The prior intermittent preparation failure
remains unproven; successful reruns are not treated as its fix.

The next [reusable owner-approval checkpoint](AUTOMATION-APPROVALS.md) retains
fixed scopes, current issuer/runtime identity, expiry, generation, run/grant and
aggregate duration/result bounds. It adds owner commands and shared storage
accounting with reserved revocation headroom. Superseded, revoked, removed or
old-runtime policies cannot silently become current. Exact receipt reuse is
inspection, not renewal. This stage does not consume budgets or admit/approve
occurrences; atomic independently compiled-job delegation, every-issuance fences,
safe triggering/overlap/restart behavior and full physical execution remain open.

The subsequent [explicit occurrence reservation](AUTOMATION-OCCURRENCES.md)
connects reusable approval to independently compiled matching jobs in one
transaction. Retained reservations consume run and worst-case duration/result
allowances without refund. Current policy authority is checked at start and
every grant issuance under the journal/admission gates. Existing durable grants,
node enforcement and explicit recovery remain the only execution path. Original
source history is not copied or rewritten; overlapping/uncertain previous work
cannot silently create replacement occurrences. This adds manual owner admission,
not timers, automatic job creation, terminal archiving, strong native termination,
measured full resource quotas or completed recurring automation.

The subsequent explicit terminal archive command atomically retains validated
completed or unissued-cancelled evidence and removes the live job. Budget
consumption, immutable reservation history and original request tombstones remain;
restart or lost responses cannot recreate work. It shares count/byte accounting
and refuses stale, damaged, future or unresolved evidence. Full snapshots are
bounded to 2 MiB; payload compaction, automated retention and partial-work
resolution remain open. This improves the durable lifecycle foundation, without
claiming timer activation or the full recurring-automation milestone.

The next [durable trigger foundation](AUTOMATION-TRIGGERS.md) adds internal
schedule/cursor/claim state in the same journal, with preallocated fresh request/
reservation/execution IDs, atomic due claims, fixed-delay/no-catch-up semantics,
restart interruption and stop/issuance authority fences. Terminal resolution uses
actual retained or archived occurrence proof; missing work remains uncertain.
Shared quotas include stop/interruption headroom. Public enable/stop adapters,
the runtime timer task and fresh ordinary request/compile/reserve/dispatch bridge
remain unimplemented: no timer or automatic job is enabled by this checkpoint.
Monotonic suspend/clock detection, partial-claim recovery, physical execution
acceptance and the full recurring-automation milestone remain open.

The following internal fresh-admission bridge creates ordinary explicit requests
and uses existing compilation/reservation/execution, with a durable one-shot
launch marker and current origin/provider checks. Late source admission or
compilation is fenced after stop/policy change; stale callbacks cannot interrupt
successor claims. Actual retained unapproved cancellation can resolve partial
admission without inventing reservation or completion evidence. Public owner
adapters, runtime timer integration and native scheduled-workflow acceptance are
still absent; this service is not publicly activated and does not complete the
recurring-automation milestone. See [bridge limits/evidence](AUTOMATION-TRIGGERS.md#internal-fresh-admission-bridge-subsequent-increment).

The subsequent [automatic schedule increment](AUTOMATION-SCHEDULES.md) connects
guarded owner enable/stop/inspection to a bounded runtime timer task and fresh
ordinary compilation/reservation/execution. Local native checks demonstrate three
automatic system-information jobs, one activation under concurrency, stop after
completion, revocation/no-next-run, restart/no-rearm and uncertain reply reuse.
Original source evidence and permanent policy budgets remain. This is fixed-input
one-template scheduling, not general semantic automation or completed durable/
continuous workloads. Partial-source/no-work recovery, full resource/native-stop
and physical acceptance, peer/media/cluster, bootstrap/non-coder onboarding and
installer/signing gates remain open. UI work remains paused.

The subsequent proof-bound pre-launch refusal recovery adds an owner command
that resolves only actual retained backend refusals before the one-shot launch
marker. Missing jobs, partial admission and issued uncertainty remain blocked;
resolution does not re-arm, replay or refund reserved budgets. A local native
origin-disconnect/reconnect fixture proves resolution and separate fresh owner
activation. An independent bounded clock monitor also avoids treating ordinary
journal processing as a suspend gap without relaxing safety thresholds. This
advances durable automation reliability, not general continuation or stable
release acceptance. See [contract and evidence](AUTOMATION-SCHEDULES.md#explicit-pre-launch-refusal-recovery-subsequent-increment).

The following [bounded process lifetime](PROCESS-LIFETIME.md) increment contains
Windows `process.exec` descendants before resuming user code and owns readers
within the execution future. Completion/timeout/cancellation cannot intentionally
leave persistent children behind; grant uncertainty and replay refusal remain.
This advances one native lifetime boundary, not universal process sandboxing,
remote-stop acknowledgement, full physical resource enforcement, Python/model/
media lifecycle acceptance or the completed workload-runtime milestone.

The following public-path lifetime acceptance now exercises six native command
scenarios through separate origin/executor logical nodes, explicit disclosure,
source compilation, owner approval, grant issuance and retained result inspection.
Held creation-verified handles observe both root/child exit on completion,
timeout, deadline, local permission loss and either-role restart. Non-normal
results remain unknown and exact receipts do not replay. This closes a local
reviewed Windows process acceptance gap, not physical two-PC, universal native
stop/migration, full resource/pipeline/media/model or release acceptance.

The next explicit process authoring increment adds `eefn requests submit-process`
with typed literal options rather than a JSON file. It still uses the existing
review/compiler/owner approval/grant path. Native acceptance exposed a nonzero
exit incorrectly treated as successful; the node now retains an unsuccessful
completed report and eef records a failed job. Exact-grant confirmation rejects
contradictory false-success native evidence without rewriting old history.
This advances command usability and failure-aware execution, not automatic
code upgrades, universal stop acknowledgement, general pipelines or stable 0.4.0.

The 2026-10-06 unreleased diagnostic increment distinguishes authenticated
connections from gateway-accepted registration and scheduler provider counts.
It addresses the observed reconnect-before-provider race in troubleshooting;
it does not gate submissions, retry failed work or guarantee execution readiness.
See [diagnostic semantics](COMMANDS.md#diagnostics-and-private-pairing).

The unreleased [backend/browser boundary](BACKEND-BOUNDARY.md) now separates both
roles' optional browser assets from their independently operable command/API adapters.
It adds API-only startup and no-dashboard builds, node connection commands, and
independent saved browser preferences while preserving legacy listener settings.

```text
CLI / automation / dashboard -> shared typed commands -> policy + core services
natural language -> node interpreter -> validated request -> eef plan + grant
                                                          -> node execution
authorized node <---------------- bounded data ----------------> authorized node
                          status/events/results -> eef -> origin node
```

Commands are structured application operations, not arbitrary shell strings.
Natural language is an optional input adapter, not required for deterministic
commands. Both paths pass the same authorization and validation boundaries.

- Put configuration validation, model operations, connection control, job
  lifecycle, permissions and listening state in reusable Rust services. CLI,
  HTTP and UI call those services; no business rules in browser code or a
  dashboard-owned object required to operate a node.
- Keep local command/IPC services available without serving the browser UI.
  Discover the running instance through existing per-user discovery; ordinary
  commands must not need a port number or create a second node connection.
- Provide readable help/output and versioned JSON output, stable error codes,
  exit codes, correlation/operation IDs and status/event inspection. Keep logs
  separate from machine-readable stdout. Test Windows console and piped output.
- Long operations return durable IDs where applicable; command timeout or a
  closed UI does not imply remote cancellation. Report requested, acknowledged,
  stopping and stopped states distinctly. Poll/watch reconnect does not resubmit.
- Mutations require the existing local owner or approved remote authority.
  Scripts fail with `approval_required` rather than hanging for a hidden prompt.
  Reusable approvals are explicit and bounded; no blanket approval implied by
  installing the app, selecting a model, or writing an automation.
- Retain command identity/deduplication in the existing durable job journal for
  workload submissions. Do not promise exactly-once side effects. Configuration
  commands retain saved/applied separation and atomic validation.
- Initial command families: status/diagnose, connection, identity/address,
  network inspection, models, requests, jobs, permissions, listening, restart
  and updates. This names planned interfaces, not new executable syntax.

## Mapping onto v0.4.0a

Subsequent unreleased command increments now include model selections locally
and through approved eef control, explicit role-constrained text/vision routing,
and node-origin job CLI controls with bounded text-output inspection. These reuse
the existing services, submission connection and durable journal. They do not
complete automatic interpretation, model bootstrap, execution grants, direct-peer
authorization or clustered coordinator safety. See [commands](COMMANDS.md).

Job creation receipts now correlate CLI attempts with persisted origin context;
`jobs find` searches retained origin-scoped history after uncertain replies.
Reply-routing IDs are independent and no mutation is automatically replayed.
The 2026-10-06 follow-up adds atomic node-origin creation deduplication while the
original job remains in history: identical receipts/goals reuse it, conflicting
or legacy-ambiguous receipts fail closed, and interrupted work is never resumed
implicitly. This survives restart but not history removal/database replacement.
Durable request-review openings and answer/proposal receipts now reuse this same
journal, retaining original text/context and clarification history without a
runner. Other commands still have correlation only. A permanent receipt ledger, execution
grants and exactly-once effects are not claimed; see [commands](COMMANDS.md).

The 2026-09-26 unreleased reliability increment serializes job admission with
engine shutdown: new-job persistence and runner registration share the closing
gate, as does resume checkpointing. Rejected submissions cannot leave orphan
pending jobs after shutdown. This is a single-process lifecycle boundary, not
durable request deduplication, an execution grant or remote cancellation.

The 2026-09-27 follow-up places Stop's runner-presence check/checkpoint and runner
retirement under that same gate. A racing Stop cannot leave an unowned job stuck
in `stopping`; uncertain exits remain interrupted. This is still local journal/
runner coordination, not an executor acknowledgement or remote-stop guarantee.

The 2026-10-06 gateway follow-up owns and drains connection handlers and their
socket writers during shutdown, including incomplete authentication. Old identity
leases are released before restart, pending replies fail, and interrupted cleanup
can finish without overlapping gateway generations. This is transport retirement,
not cancellation of remote effects or completion of execution-lease work.

The 2026-10-09 reply-path follow-up rejects saturated response queues immediately
instead of blocking the shared event listener. Missing acknowledgements remain
uncertain; accepted work is neither rolled back nor automatically replayed.

The subsequent session-binding checkpoint ties RPC waiters, response matching,
disconnect cleanup and originating submission replies to a gateway-owned
connection generation. A replacement connection with the same node ID cannot
receive an old completion, even if it deliberately reuses a transport ID.
Waiter registration is serialized with route retirement. This is ephemeral reply
ownership, not durable execution grants, issuer epochs or node-side replay fencing.

The completed node-side admission slice bounds incoming execution futures with configurable
work/control allowances. Ping/status/approved restart have separate reserved
capacity; excess work reports not-started without reaching the executor. Normal
permission checks remain mandatory. This is an admission prerequisite for local
workloads, not a CPU/RAM budget, continuous runner, grant or remote-effect limit.

The subsequent coordinator reservation slice makes non-model provider selection
and in-flight accounting atomic. Registration retirement isolates late releases;
cached gateway receipt times no longer become fresh during reconciliation. Stale
providers and malformed known targets are rejected, and dispatch validates the
selected provider's schema. This is coordinator-local admission, not a remote
execution acknowledgement, model-route reservation, physical budget or grant.

The 2026-10-10 follow-up reconciles live registration/model/metric state after
gateway event loss. Observer loops survive broadcast gaps, report their losses,
and suspend world-condition automation when its observations may be stale.
State repair does not replay lifecycle triggers or user submissions. Full world
reconstruction and acknowledged resource-scoped execution remain future work.

The next 2026-10-10 checkpoint keeps full remote restart inspection/polling in
reserved status capacity on updated nodes, with application-time owner approval
and read-only compatibility for older node status contracts. Saturated model work
does not block this tested command path; saturated control capacity still rejects
without retry. This is app restart, not acknowledged cancellation of remote effects.

Inspected source, not just the earlier proposal:

| Concept | Existing implementation | Required extension |
| --- | --- | --- |
| Identity and configuration | `eefn/src/setup.rs`, `main.rs::FileConfig`, `client.rs::NodeClientConfig` | Preserve persisted IDs/name; add separately validated advertised endpoints and config migration. |
| Discovery and node view | `eefn/src/protocol.rs`, `server.rs::ConnectionInfo`, `client.rs`; `eef/src/runtime.rs`, `world.rs` | Current socket source address is diagnostic, not a peer listener address. Add explicit registrations, freshness and authorized lookup. |
| Origin/areas/resources | `eefn/src/context.rs::RequestContext`, `NodeMetadata`, `Resource` | Preserve server-stamped origin and private resource bindings; new hints never replace them. |
| Commands/input | `eefn/src/main.rs::Args`, `submission.rs::SubmissionMailbox`, `dashboard.rs`; `eef/src/api.rs` | Existing `--ask` and bounded authenticated submission are reusable. Extract service state and operations from HTTP/dashboard ownership. |
| Model inventory | `eefn/src/client.rs::SelectedModel`, `model_manager.rs`, `model_server.rs::ModelSlot`; `eef/src/model.rs::ModelSpec`, `ModelRegistry` | Lists already exist; generalize the text/VLM modality schema into multiple capabilities/modalities/roles, lifecycle and unknown resource metadata. |
| Planning and durable jobs | `eef/src/task.rs::Goal`, `Plan`, `Dispatcher`, `TaskEngine`; `jobs.rs::JobStore`, `AttemptJournal` | Extend existing identities, attempts and journal for grants, executor acknowledgements and continuous work. No parallel job framework. |
| Enforcement and adapters | `eefn/src/engine.rs::NodeEngine`, `NodePolicy`, `python.rs` | Check each granted operation locally; add bounded local runners and separately authorized peer sessions. |
| Model process lifetime | `eefn/src/model_server.rs::ModelServer`; `eef/src/model.rs::ModelStatus` | Existing startup launches configured GGUF slots; warm/unloaded/unavailable is not a complete measured lifecycle. Add on-demand ownership, pinning and idle unload. |

Paths above are relative to `crates/`. At the v0.4.0a baseline,
`model_manager.rs` depended on `NodeDashboard`, which also owned shared live state
and submissions. The first development checkpoint below moves that ownership
into runtime services while preserving HTTP routes and approval rules. An HTTP
API alone does not satisfy the target separation.

## Implementation order and acceptance

Command/service separation is a cross-cutting requirement from the first slice,
not a separate rewrite prerequisite. Each row must compile and remain compatible
before proceeding. "Planned" includes extensions to working baseline components.

The [2026-10-18 scheduler follow-up](AUTOMATION-SCHEDULES.md#claim-local-validation-frames-2026-10-18)
reduces repeated validation within due claims while retaining full pre/post-write
checks and exact commit fences. Ordinary one-second commands pass; older blanket
failure wording was stale. Loaded/physical timing and full release gates remain.

| Order | Increment | Acceptance boundary | State |
| --- | --- | --- | --- |
| 1 | Identity + advertised address | Local coordinator connection and different advertised address coexist; rename/address change preserves identity; command config/readback; old configs migrate. | Implemented in development; one-PC command tests passed; physical acceptance pending |
| 2 | Coordinator advertisements + network view | Authenticated, bounded, fresh node listings and coordinator hints; authorized peer lookup; no automatic trust or claimed cluster election. | Scoped pull discovery, registration metadata and freshness implemented; owner grant/revoke and restart CLI added in development; no direct peer transport claim |
| 3 | General `models[]` | Multiple multi-capability models per node/backend; normalized old selections; capability-based scheduling; unsupported metadata stays unknown. | Versioned metadata/inventory and node selection commands added in development; text/vision routing filters capabilities/state and explicit owner role constraints; route inspection available; automatic role-based planning and new executors remain planned (automatic role-based picking moved to v0.5, owner 2026-12-05) |
| 4 | Default lightweight LM | Configurable verified bootstrap; CPU inference; no manual model choice needed in normal setup; offline/disk/cancel failure leaves core usable. | In progress: verified artifact/preflight/downloads, owner-pinned backend setup automation, one-attempt prompt approval and separately consented scoped activation are implemented in development. No project default is approved; real-model semantic quality and complete default-driven first-run onboarding remain open |
| 5 | Structured request interpreter | Versioned bounded schema; original text retained; invalid/time-limited model output rejected; explicit commands work without a model. | Partial in development: strict contract, origin-owned durable history, fresh cross-node vocabulary and source-bound method/questions. Normal input and explicit-target answers follow configurable bounded preparation/resolution policy, without approval/execution or implicit continuation. Offline preview stays local. Real-model quality, bootstrap and complete non-coder setup remain required |
| 6 | Planning + execution authorization | Existing durable jobs persist plan/grant before dispatch; scope enforced by executor; observable acknowledgements; expiry/replay/ownership tests. | Partial in development: origin-scoped compile/plan inspection, source-bound preparation/questions, immutable explicit inputs, separate owner approval/execution, exact grants and durable issuance/ACK/completion, replay protection, clock-independent leases, restart-to-unknown, explicit abandonment and retained-completion reconciliation without continuation. Public core and node ordinary RPC now fence legacy workloads; text creation uses reviewed compilation. Origin and executor may differ. Bounded fixed-input automatic triggers reuse durable owner policies; general condition-driven/heavy planning, complete client/regression migration, general continuation, stronger termination, physical acceptance and cluster fencing remain required |
| 7 | Local workload runtime | Authorized bounded pipelines execute locally with progress, pause/stop acknowledgement, resource limits and safe restart reconciliation. | Partial, unreleased: explicit reviewed finite graphs execute on one fixed node under one parent grant/deadline, local data bounds and atomic child-provider reservations; bounded recurrence reuses existing frozen policies and timers. Latest finite-stage observations use existing durable receipts without resume authority. One-shot ACK/completion, read-only recovery and retained-completion reconciliation preserve no replay. Continuous pipelines and acknowledged strong stop moved to v0.5 (owner 2026-12-05); physical resource budgets remain open |
| 8 | Authorized peer data paths | Pair-specific authentication, scoped transfer limits and expiry; address knowledge alone cannot open a session. | Partial, unreleased: native mutual-TLS finite delivery, signed recipient-only material, bounded admission, fixed paired compilation/owner approval, atomic consumed grants, destination-ACK gating and joint outcomes in existing receipts/journal. Opt-in finite microphone/speaker integration, command-first relay setup and JSON-free authoring pass synthetic native fixtures. Continuous sessions, joint recovery, strong stop, aggregate quotas and physical acceptance remain open |
| 9 | Continuous workloads + listening | Local camera/audio/sensor loops, event reporting and backpressure; repeat payloads stay local; listening-off leaves services working. | Partial, unreleased: bounded microphone-energy and camera-motion sources, durable events, leases, consent, shared one-shot ownership, passive inspection, command authoring and synthetic command lifecycle pass scoped hosted acceptance. Separate vision negotiation and owner-approved bounded local VLM triggers pass synthetic completion/stop/restart, lost-reply uncertainty without replay and readable retained-result checks with distinct input/executor nodes; the input node needs no local model or capture consent, and images remain on the source node. Owned llama.cpp vision completion and process-exit uncertainty also pass synthetic command acceptance. Basic full-gate model placement and read-only route explanations pass scoped synthetic acceptance at `214b6aa`. Measured resource placement/capacity, general sensor/continuous relay workflows, stronger stop and physical acceptance remain open. See [current verification boundaries](STATUS.md) |
| 10 | Full model lifecycle + unload | Measured transitions, load cancellation, active-use pinning and configurable idle unload; scheduler considers startup cost and actual usage. | Partial, unreleased: selected owned-GGUF load/unload/status/cancel, exact runtime/generation receipts, active inference pins, scoped native lifetime, command-configurable eager/manual/on-demand startup, opt-in monotonic idle unload and shared Ollama request retention preferences. An optional owner-configured [node-local exchange ceiling](MODEL-LIFECYCLE-POLICY.md#node-local-model-request-ceiling-unreleased) passes scoped hosted acceptance at `9b6dfa5`; this does not bound physical provider-side inference or allocate resources. Full Ollama ownership/lifecycle and live model-state refresh moved to v0.5 (owner 2026-12-05); broader per-model policy, measured resources/startup costs on real backends and physical acceptance remain required |

The development increment after v0.4.0a3 runs local GGUF startup concurrently
with node registration/control, reports bounded group readiness/error metadata,
and cancels startup children on runtime restart. This is a reliability prerequisite
for bootstrap, not completion of default model selection or full lifecycle work.

A follow-up scoped process monitor now withdraws the local group after an owned
child exits following readiness and stops surviving siblings. Commands stay
available, including while disconnected, and explicit restart retries the saved
selection. This is process-exit observation, not ongoing inference/HTTP health,
automatic recovery, per-slot lifecycle control or completion of step 10.

The next command increment exposes the existing installed-model browser,
explicit model installation and exact receipt progress/cancellation through the
running node's CLI/API. It retains the current transfer service, provider policy,
verification and disk limits. The subsequent
[durable installation receipts](MODEL-INSTALL-RECEIPTS.md) preserve bounded
admission/outcome history across app replacement, without restoring byte progress
or replaying downloads. This is not automatic bootstrap. Default artifact
selection, verified bootstrap manifest policy and automatic interpreter role
binding remain planned.

Install preflight now normalizes GGUF artifact metadata into a versioned contract
shared with the installer and reports backend-specific storage/verification
limits before transfer admission. It does not select a default, perform license
review, establish runtime compatibility or authorize automatic bootstrap.

The [candidate evaluation](MODEL-CANDIDATE-EVALUATION.md) now records pinned
artifact verification and real CPU startup/memory/classification measurements.
The detailed baseline matched 9/12 synthetic cases but failed ambiguity and
instruction-override cases; no automatic default was approved. Strict model-output
validation and independent policy boundaries are required before integration.

Minimal load/readiness/error reporting is needed in steps 3-7; do not postpone
basic execution correctness until step 10. Step 10 adds complete lifecycle
control and optimization, rather than enabling the first usable inference.

## 1-2. Identity, addresses and discovery

Keep `node_id`, mutable display name, and advertised address separate. Retain
existing `device-*` IDs: the proposed `node-*` example is not grounds to reset
identity, job ownership or resources. Preserve the existing wire `name` field
through compatible mapping if the public contract calls it `display_name`.

An outgoing eef endpoint, bind/listen endpoint, observed socket source, and
advertised reachable endpoint are distinct facts. Do not turn an outgoing
connection's ephemeral source port into a peer service port. Validate IPv4,
IPv6 and hostnames, with explicit service ports where needed; an address alone
does not imply an active listener. No Radmin/Playit/Hamachi/LAN protocol modes.
Radmin is the owner's preferred PC deployment example, not a runtime dependency
or a claim that the app configures an overlay/tunnel automatically.

Support a node connecting to local eef via `127.0.0.1:51335` while advertising an
owner-selected overlay address. Never substitute that loopback address for a
remote peer endpoint. Reachability is requester/path-specific, time-bounded and
distinct from authenticated identity. Keep the existing eef pre-connect probe;
successful probing does not authorize operations.

An optional coordinator advertisement contains coordinator identity, advertised
service endpoint, reported active/standby/unknown state and freshness. It is
discovery metadata, not proof of leadership or authority to change trust roots.
Newly learned coordinators still need the existing owner-approved trust/pairing
path. Do not implement silent failover by trusting a registration string.

eef's node view includes identity/name, advertised endpoints, online/stale
status, capabilities, models and optional coordinator presence. Update it from
authenticated registration/heartbeats, bound collection sizes, expire stale
records, and define compatible defaults for older nodes. Disclose only fields
needed by the requesting authority; do not distribute PSKs, adapter paths,
tokens or an unrestricted address directory. Address updates alone must not
open connections to arbitrary targets: validate endpoint scope and use bounded,
authorized reachability checks, including DNS resolution/rebinding handling.

## 3-5. Models and interpretation

Extend the current inventory instead of inventing one fixed slot per model type.
Identify a model instance by node, backend and backend model ID; preserve useful
display names. Separate capabilities, input/output modalities, optional roles,
availability, lifecycle and known resource estimates. Examples include language,
vision, detection, OCR, STT, TTS, embedding and classification. One model can
provide several capabilities; advertising metadata does not implement a backend
or grant device access. Map legacy text/VLM selections without widening grants.

The lightweight LM is a configurable model role, not a hardcoded model ID.
Reuse a suitable owner-selected installed model where possible; otherwise use
a versioned bootstrap manifest with source, license, size, digest and runtime
requirements. Select the actual default artifact only after license review and
CPU/startup/memory/interpretation tests. Prefer existing reachable Ollama and
retain local GGUF/llama.cpp; never require CUDA or install a second provider
unnecessarily. The manifest and role binding must be replaceable.

Normal PC setup should automatically bootstrap the default with clear download
size/progress and cancellation, verified bytes and bounded disk usage. Respect
explicit offline/skip/managed-install policy. Upgrading an existing opt-out or
custom setup must not trigger a surprise model replacement. No actual model
has been selected or downloaded by this roadmap update. A missing/corrupt model
means "interpreter unavailable," not failed registration or an uncontrollable
node. Residency is configurable and subject to memory limits, not assumed free.

Preserve the original user input and attach a validated interpretation containing
input type, intent, goal, context hints, constraints, suggested capabilities,
semantic complexity, one-shot/continuous intent, and optional plan/method hints.
Treat all model output as untrusted: bound bytes/collections/time, validate
schema, reject invented identifiers/permissions, keep unknown values unknown,
and require clarification for ambiguous consequential actions. eef revalidates
against live state; hints never override authenticated origin or owner policy.
Neither natural language nor an LM-generated plan is executable shell code.
Do not present the small classifier/interpreter as a heavy reasoning model.

## 6-7. Plans, grants and deterministic execution

The unreleased origin planning increment lets the input node request eef's existing
compiler and inspect its private concrete plan through shared commands, without
using eef's owner interface or a dashboard. Candidate filtering precedes ranking
and admits only fresh self/owner-disclosed peers; default remains self-only.
Compilation retains `awaiting_approval`, never implicit approval or execution.
Explicit `requests submit`/`jobs request-text` now admit immutable caller input
directly into that reviewed compiler path, without interpretation or inference.
Failed compilation may leave a source checkpoint; exact receipts can inspect or
explicitly finish eligible partial admission without replacing its original input.
This is a grant-aware entry point, not migration of legacy task/chat/rule/RPC
execution or completion of the grant-enforced default; see [explicit requests](EXPLICIT-REQUESTS.md).
Simple parameter-free inputs have a file-free CLI adapter; explicit `requests
prepare` can now produce a source-bound one-step method or answerable clarification
using the selected interpreter. eef atomically checkpoints it against immutable
review/context; a method still awaits separate approval. Historical snapshots and
saved preparation receipts do not renew lookup/authority or require inference.
Bounded input/answer triggers now share runtime-owned services. General semantic
planning, durable automation and delegated owner approval are not claimed; see
[origin planning commands](COMMANDS.md#planning-through-the-input-node-unreleased-after-alpha6).

The latest unreleased owner approval increment saves `approved` against the exact
compiled digest/revision, original context, issuer fingerprint and explicit
expiry/execution/result limits. It rechecks fresh fixed providers and grant
support, with no model call, download, reservation or work dispatch. Exact receipt
retries inspect without renewal; restart, expiry and origin-owned cancellation do
not revive execution. Legacy runners reject these records. This completes an
explicit conditional approval slice. The subsequent execution increment durably
issues exact fixed grants and directly checkpoints matched ACK/completion in the
same job journal. Original node input can select a different approved executor;
only owner/origin can activate the retained request. Current admission reserves
provider/node/global future budgets for granted model and native work, not physical
memory or model-instance budgets. Uncertainty after restart never auto-replays,
even for read-only work. Automatic semantic planning, reconciliation and the final
non-coder request-to-execution workflow remain open; see
[commands and limits](COMMANDS.md#bounded-owner-request-approval-unreleased-after-alpha6).

The next read-only recovery increment adds origin/owner `requests receipt`, using
the exact retained issuance and the executor's same pinned issuer. Scope digests
and strict identity/timestamp metadata match; reserved controls remain available
while workload slots are full. It works across session replacement without
reviving old authority, changing the job, inferring success or authorizing replay.
This supplies recovery evidence, **not** automatic or owner-directed uncertainty
resolution, lost-output recovery or proof that external effects stopped.

The subsequent [retained-results increment](RETAINED-RESULTS.md) atomically saves
bounded terminal reports/output in the executor's existing grant journal before
completion delivery. Admission reserves that space across independent handles;
legacy migration preserves consumed history without inventing success/output.
Origin/owner `requests result` and executor-local `grants result` explicitly fetch
private evidence without changing eef tracking, renewing authority or repeating
effects, including after session replacement. Receipt/status paths stay redacted.
This advances lost-output retrieval, not safe replay, explicit coordinator journal
reconciliation, strong termination or physical release acceptance.

The explicit `requests abandon` recovery branch now permits owner/origin closure
of idle interrupted tracking, with exact revision/grant, an acknowledged effects-
may-continue flag and durable decision receipt. It preserves the unknown issued
attempt and original context under distinct `abandoned`, never success/remote Stop.
Live runners and closing admission deny; exact same-actor retries inspect; restart,
legacy runners and fresh execution commands cannot revive it. Optional history
removal is separate and does not erase node nonce protection. This is one explicit
recovery decision, not lost-output recovery, safe replay/migration or strong
executor termination. Those remaining stage 6-7 boundaries still apply.

The credential-only startup follow-up removes the unused legacy PSK requirement
when legacy authentication is explicitly disabled. No legacy key is constructed
or advertised; independent TLS identity/credential checks still apply, and owner
re-enablement requires a valid distinct legacy secret. Cold restart and two logical
node reconnects pass without a config/env legacy secret. This improves setup
reliability, not automatic pairing, credential ESP support or physical acceptance.

The 2026-10-10 unreleased [scheduling command increment](COMMANDS.md#coordinator-scheduling-limits-unreleased-after-alpha6)
adds owner-configured non-model freshness and coordinator-local global/provider/
exact-node concurrency ceilings. Atomic reservations include retired futures
in global/node budgets until release; saving policy requires explicit eef restart.
This is stage 7 admission infrastructure, not physical resource enforcement,
legacy model inference admission, remote cancellation acknowledgement or a grant.
Direct owner diagnostics/recovery remain usable when scheduling capacity is full.

The 2026-10-10 unreleased [independent credential increment](NODE-CREDENTIALS.md)
adds exact-node provisioning, pairing, rotation, revoked-ID tombstones and an
explicit legacy migration switch. Credential changes apply after coordinator
restart. The subsequent TLS increment puts credential framing inside standard,
owner-certificate-pinned TLS 1.3, with no downgrade, early data or resumption.
TLS record replay protection does not implement durable logical-command replay
state or scoped issuer-session authorization; those remain required before safe
execution grants/peer paths. This is a stage 6 prerequisite, not stage 6 completion.

eef uses the structured goal plus actual capabilities, models, freshness/load,
reachability, priority, ownership and resource limits to build the authoritative
plan. The LM may describe semantic complexity, not assert exact compute cost.
Preserve the current scheduler and extend its constraints and measured inputs.

Model-free input nodes still need a complete network interpretation path. The
[network interpreter design](NETWORK-INTERPRETER.md) records durable raw input,
explicit sharing policy and grant-backed delegation for initial interpretation,
clarification and preparation. It preserves the node origin, current discovery
scope and separate approval of resulting tool work; a management RPC cannot act
as an inference bypass. The first `requests save-input` increment now retains raw
input without a proposal or executor in development source; its complete hosted
checks passed at `4ef0935`. Saved-input interpretation/promotion and the complete delegation
service are still planned.

The unreleased attempt-assignment increment now persists at most one executor
per durable task attempt. Model assignments retain node/backend/model identity;
older missing backends remain unknown. Durable model jobs no longer traverse
providers inside one attempt; any existing policy-approved retry advances the
attempt checkpoint. Duplicate/stale assignments cannot rewrite the journal or
mark an unattempted provider unavailable. This is a local stage 6 journal
prerequisite, not node-side grant/replay enforcement or acknowledged migration.

An execution grant binds the existing job/attempt identity, issuer/session
generation, executor node, exact capabilities/resources/model or pipeline,
priority, enforceable limits, reporting policy and expiry/termination conditions.
Persist issuance before dispatch, correlate acceptance/completion to that grant,
and reject duplicate/stale attempts. Effective permission is the intersection
of eef's grant and current local node policy. Revoking local permission takes
effect without waiting for a model or a coordinator reply.

Design grants so nodes cannot forge coordinator authority using a network-wide
shared secret: use separately bound credentials/authenticated issuer sessions
and reviewed, scoped authorization. Do not improvise a new crypto construction.
Transport reuse does not mean reusing a shared PSK as a peer/lease trust root.

Pause/stop/cancel/reprioritize need executor acknowledgements and explicit safe
boundaries, not only updates to a database status. Already-completed side effects
cannot be undone. Revocation on a partition is bounded by the granted duration:
no immediate remote-stop claim while disconnected. Use monotonic execution
deadlines; reject unsafe clock/expiry conditions. Check limits within local loops
and terminate bounded child work where supported; mark unsupported guarantees.

The unreleased fresh issuer lease challenge now removes cross-PC wall-clock
comparison from grant admission/execution. Its exact scope and live-session proof
cannot renew authority; mint-time journaling, whole round-trip time and durable
claim/ACK consume one monotonic budget. Missing-mode nodes cannot receive new
grants; no fallback or implicit update is permitted. Local clock discontinuity
checks remain, and the timer margin is conservative engineering, not hardware
attestation or a hard real-time bound. See [timing contract](EXECUTION-GRANTS.md#limits-and-honest-termination).
Physical two-PC acceptance, strong termination and cluster fencing remain open.

After disconnect, permit only the already-authorized work until its bounded
expiry/policy requires stopping. After restart, do not revive old leases or
replay uncertain mutations. Reconcile persisted attempts and explicit owner
decisions using the existing recovery rules. Lost acknowledgement is not proof
that work never ran. Do not migrate active work to another executor before its
old authority is known to be stopped/expired; clustering remains a later gate.

## 8-9. Peer paths, continuous work and listening

The [owned Python streaming bridge](PYTHON-STREAMS.md) adds live bounded metadata
delivery from a trusted iterator under the existing Python process/job limits.
It is a transport building block: no ambient producer, workload admission,
listening control or coordinator event path is enabled. The complete continuous
requirements below remain open.

The [single-open microphone energy source](MICROPHONE-ENERGY.md) is a separate
iterator using blocking fixed-size reads and metadata-only RMS/hysteresis output.
It has fake-device and source/transport coverage, with no startup registration,
user command or physical capture acceptance. Connect it to the existing durable
workload lifecycle and local listening/permission controls before enabling it.

[Local listening consent](LISTENING-CONTROL.md) now has a command/API control path
and a revocation wrapper. Both local build modes and affected native command
regressions pass; exact-source hosted acceptance is pending. It provides no grant
or ambient startup path. Integrate the source with durable admission, resource
selection, ongoing permission checks and bounded event reporting before claiming
continuous listening support.

The [peer transport library foundation](PEER-TRANSPORT.md) adds recipient-only
signed credential delivery, scoped mutual TLS and bounded framed transfer.
Its follow-up finite admission binds full grant digests, uses existing consumed
receipts and issuer leases, and shares deadline/policy/cancellation handling.
The native NodeClient follow-up owns consumed socket/readiness/report handling
for explicitly supplied finite memory sources and verification-only receivers.
App startup still supplies no such producer binding or native peer command;
finite transport receipts do not claim producer/sink work.
The coordinator follow-up adds explicit fixed-pair compilation/owner approval,
one-transaction issuance, destination-ACK gating and joint scope-bound outcomes
inside the existing journal. Current native nodes still declare no compatible
delivery support; app producer/sink setup, joint recovery and physical
acceptance remain required. Ordinary reviewed jobs remain serial.
It does not enable an application path, supply work authority or replace
existing durable job/grant admission. Stateless credential opening is not
durable session replay protection. Product integration and physical/media
acceptance remain required before claiming authorized node peer sessions.

The subsequent [local pipeline structural foundation](LOCAL-PIPELINES.md) adds
strict finite graph/data-reference types sharing existing operation-shape checks.
The execution core adds a parent grant shape, serial local dataflow, existing
deadline/policy watching, retained data accounting and bounded progress.
The following command/compiler integration adds explicit finite graph submission,
whole-node eligibility/ranking, fixed stage identities and repeated approval/
dispatch checks. Latest finite-stage progress is now backed by existing consumed
receipts; interruption retains observation, never supplies a resume cursor.
Strong stop acknowledgements, continuous support,
physical resource/media/network and release acceptance are not complete.
Continue those on the existing
durable runtime; the full finite/continuous/media/peer scope below is unchanged.

Owner clarification, 2026-09-22: see [presence and supervised media sessions](PRESENCE-AND-MEDIA.md).

The owner-suggested [soundbridge audio reference](PRESENCE-AND-MEDIA.md#audio-reference-under-evaluation-soundbridge)
records a pinned source review of Windows capture, WebRTC/Opus and output routing,
including gaps for virtual devices, microphone/TTS mixing and eef-owned session
authority. No Electron dependency or integration has been selected; existing
backend, permission, resource and acceptance requirements remain in force.
eef approves and supervises sessions; payloads may use approved peer paths or a
user-selected bounded coordinator relay. This replaces the intermediate proposal
to require every packet to traverse eef, not eef's authority over the session.
Persistent virtual audio input/output, configurable microphone/TTS mixing,
independent output routing and reusable lightweight presence are planned extensions
of the existing resource/job/grant model. Presence supports welcoming, locating
and optional handoff; it grants no new permission or assumed person identity.
Account for concurrent sessions and aggregate resource/bandwidth limits. These
were recorded as documentation-only requirements, not implemented features;
existing implementation order and security prerequisites remain.

eef gives only authorized endpoints and short-lived pair/job/resource-scoped
session credentials. Both peers authenticate each other and validate direction,
scope, generation and expiry; no authorization follows merely from learning an
IP or sharing an overlay. Encrypt payloads, reject replay, bound frames/queues,
connections, transfer bytes/rate and duration. Keep control traffic responsive
under bulk load. Report transfer status/results to eef. Failed reachability
reports a clear failure or uses an explicitly allowed bounded relay, not an
unbounded fallback or public unauthenticated listener.

Extend durable jobs with local pipelines: camera -> detector -> optional VLM ->
event; microphone -> VAD -> optional STT -> interpretation/filter -> event.
Do not send every normal frame to eef. Set rate/resolution, memory/disk/CPU
budgets, event deduplication, backpressure, bounded offline buffering and privacy
retention before claiming continuous support. Add recurring triggers to the
same job/attempt system with explicit overlap, missed-trigger and restart rules.

The listening toggle means ambient input on explicitly selected nodes, **not**
eef service uptime. Default ambient capture is off and requires the local
microphone permission plus an authorized listening workload. eef may request it
through normal approved commands but cannot override local denial. Listening off
stops ambient capture/processing and releases resources; typed commands, network,
job control and other authorized work remain available. Status must expose which
node is listening. Heavy LLM/VLM residency is never required to remain reachable.

## 10. Model lifecycle

Track UNLOADED, LOADING, READY, ACTIVE, WARM_IDLE and ERROR from backend/process
observations, not desired configuration. Unknown backend state remains unknown.
Bound concurrent loads, report load failure/cancellation, and pin models while
active workloads use them. Unload eefn-owned heavy processes after configurable
idle time; do not stop a shared Ollama service or disrupt another user's active
work. Backend limitations must be explicit. Lightweight residency is optional.

Schedule using measured cold-start cost, available memory, current load and
expected workload duration. A warm slower node may win a short request while a
cold faster node may win sustained work; these are test scenarios, not hardcoded
node preferences. Enforce budgets even when estimates are absent or inaccurate.

## Acceptance and remaining scope

Every slice needs unit/protocol tests, old-config/wire migration tests and
command-driven integration without a browser or an available interpreter.
Keep baseline authentication, origin, resource privacy, permission, disk,
updater/installers and no-unsafe-replay tests. Keep existing UI smoke tests but
do not expand visual polish work. Test public commands rather than relying only
on test helpers directly accessing internal modules.

Physical multi-node gate: user command/NL on Node A -> interpretation -> eef
validation/plan/grant -> Node B load/local execution -> status/result -> Node A.
Record actual node IDs and remote execution evidence, network path, model/runtime
versions, permission decisions and measured payload/event counts. Also verify a
continuous pipeline keeps repeated payloads local while eef receives bounded
useful events. Use the [two-PC acceptance checklist](TWO_PC_TEST.md) to record
the candidate and each outcome. One-PC fixtures and mocked inference remain
separately labelled.

Negative gates: wrong/expired/replayed grants, unauthorized peer lookup/session,
permission revocation, malformed/hallucinated interpretation, LM/backend crash,
disk/memory limits, disconnect/partition, stale coordinator hints, cancelled
loads, duplicate submissions and safe job reconciliation after both-role restart.
The owner will be needed for the physical second-PC/real-media acceptance; do not
claim localhost tests satisfy it.

Wi-Fi/Bluetooth capabilities, ESP32/ESP-NOW/multi-hop, sophisticated distributed
optimization/migration and quorum-based coordinator replication/election/fencing
remain later work. Preserve them in the backlog; advertisements and endpoint
priority do not implement safe active/standby. Defender/signing investigation
remains a release gate, not UI work. Do not change published artifacts, stable
feeds or contributor/account isolation as part of this roadmap revision.

## Development checkpoint: 2026-09-11

- Extracted runtime-owned `NodeService` from dashboard state/config/remote
  management. Model manager and engine use the service; HTTP is an adapter.
  `NodeDashboard` remains a compatibility alias. Not every command family has
  been extracted/exposed yet.
- Added [network commands](COMMANDS.md), offline instance-lock protection,
  running-node commands, JSON output, and `--no-ui` API-only operation.
- Validated independent advertisements and optional coordinator hints pass
  through registration to eef's existing node view. Old configs need no rewrite;
  old node IDs remain unchanged. Saved/applied addresses differ until restart.
- 91 locked Rust tests passed. Public-command integration passed in
  `.validation/node-commands-NNknMl/`; existing browser mocks and real-process
  first-run regression passed in `.validation/first-run-PSCYYk/`. No physical
  second-PC, peer-session, default-LM or lease claim follows from these tests.
- No release, model download, installer replacement, signing or auth change.

Next: more shared commands, general model metadata and the remaining ordered
increments. Published v0.4.0a stays unchanged.

### Scoped discovery follow-up

- Added `eefn network peers` through existing authenticated submission, using
  immutable origin and exact coordinator-owned disclosure grants. Default is
  self-only, without symmetric/transitive grants or automatic coordinator trust.
- Sanitized live-connection records exclude private bindings and observed source
  endpoints. Monotonic heartbeat age removes stale addresses/model summaries;
  disconnect removes the record. Pages and policy/registration sizes are bounded.
- Grants configure disclosure, never direct execution. Policy/revocation applies
  on coordinator restart. The subsequent command checkpoint below adds owner controls.
- 97 locked Rust tests passed; command integration passed in
  `.validation/peer-discovery-lXlWL2/` and `.validation/node-commands-VEVMDV/`.
  The former runs two logical nodes on one PC, not a physical two-PC test.
- Existing first-run/browser regression passed in `.validation/first-run-IbZSxV/`;
  dashboard initialization/copy-stability mocks also passed. No visual UI work.
- Authentication still inherits the shared-PSK trust boundary; exact-ID grants
  do not isolate mutually untrusted key holders. Independent peer/issuer
  credentials remain required before direct paths or execution leases.

### Owner commands and real-network checkpoint

Unreleased follow-up adds `eef discovery show/grant/revoke`, `eef restart` and
owner-approved `eef node restart`. Configuration edits use the latest saved state
under a shared lock, preserve unrelated settings, and expose saved/applied policy.
Exact-ID disclosure still needs eef restart to apply. Node restart reports request,
acknowledgement and observed completion separately and does not replay uncertainty.
Outbound queue waits are bounded; cancelled waiters release pending correlations.

109 Rust tests passed. Live testing on the owner's two PCs confirmed registration,
temporary one-way discovery followed by revocation, automatic reconnection across
two eef restarts, and authenticated remote ping samples. The real node denied
restart without its local management approval; approved restart was validated in
isolated real-process tests at that checkpoint. After the owner enabled the local
management switch, `.validation/live-discovery-QGI8x0` also confirmed actual
second-PC restart with stable identity and a new runtime ID. No user permission
was enabled remotely. The published coordinator executable was restored after the
live development test. General model metadata remains the next ordered increment;
full workloads, direct peer transfers and independent credentials are still pending.

### Read-only model inventory foundation

The next development slice adds `eef models list`: a bounded owner view of
current registered models with node/backend/model identity, legacy capability
and input/output modality normalization, filters, node pagination and freshness.
Unknown roles, memory estimates and lifecycle remain unknown; model names do not
infer capabilities. This does not change config, backend discovery, loading or
scheduling, and does not complete step 3's general multi-capability contract.
No model is downloaded or loaded by the command. See [command scope](COMMANDS.md).

### Versioned model registration increment

The subsequent increment adds a shared bounded metadata contract to existing
registration, sanitized discovery, inventory and model routing. New Ollama/GGUF
nodes emit it alongside legacy fields. Explicit capabilities override legacy
labels; unknown metadata stays unknown. Node model snapshots replace atomically,
and backend failure state is isolated. See [contract and remaining scope](MODEL-METADATA.md).
General owner configuration for non-text/vision models, role-based scheduling,
default LM bootstrap, leases and lifecycle controllers are not yet implemented.

## Installation direction: MSI

**v0.4 decision (owner, 2026-12-01):** v0.4 stable ships the existing per-user EXE
setup as its installer and rollback owner, unchanged for users (no UAC prompt).
MSI remains experimental and is **not a v0.4 gate**. Hosted evidence shows that a
failed non-elevated per-user MSI install or upgrade restores files but leaves
Windows Installer's own registration behind, while the same failed install
elevated per-machine rolls back cleanly (runs [46561374210](https://github.com/eepyfishy/eef/actions/runs/46561374210),
[46562029234](https://github.com/eepyfishy/eef/actions/runs/46562029234) and
[46562459653](https://github.com/eepyfishy/eef/actions/runs/46562459653)). A shipping MSI would
therefore need per-machine installation with a UAC prompt for every install and
update, which is a separate future decision. See
[MSI rollback validation](MSI-ROLLBACK-VALIDATION.md#hosted-reproduction-and-isolation-2026-12-01).
The MSI tooling and its probes are retained. The text below records the original
MSI direction.

The [current packaging inspection and acceptance contract](MSI-PACKAGING.md)
records existing .NET/Windows tools, config/secret initialization and updater
selection migration requirements, and the potential WiX tooling terms requiring
owner approval. A separate native Windows Installer API/MakeCab probe now passes
text-only package authoring and controlled per-user install/repair/uninstall,
plus a separate post-write failure/rollback test, all preserving generated owner
data. No additional tooling or tooling
agreement was needed. No real eef MSI package or release is accepted.

The owner requested MSI on 2026-09-11. Add separate eef and eefn MSI packages in
a packaging increment, retaining current installers until replacements pass
acceptance. Reuse verified payloads and inventories rather than a second build
of the application. The synthetic probe is not distributable and does not prove
real payloads, migration, upgrades, rollback or two-role application behavior.

Acceptance: per-user dedicated-directory setup where supported, explicit startup
choice, stable product/upgrade identity, repair/uninstall, preserved config/models/
job data, locked-file/restart handling, old EXE-install migration, unattended
installation and truthful errors. Do not automatically delete user data on
uninstall. Test both roles together and upgrades on a second PC. Signing, hashes
and Defender checks still apply; MSI is not an antivirus or UAC bypass. Core
command work remains the immediate priority, not installer UI polish.
