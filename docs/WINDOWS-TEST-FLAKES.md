# Windows CI flakes seen in December 2026

Three tests each failed once on the slow Windows CI runners and passed when
only that job was re-run. None was in code the slice 3 work touched. No test
is skipped or weakened; this page records what each failure says and what a
fix would need.

| Test | Run, job | What failed |
| --- | --- | --- |
| `interpreter_recovery_tests.rs` `retained_interpreter_recovery_applies_all_stages_offline_once_without_refunding_or_execution` | 48990922012 (windows dashboard) | The interpreter exchange did not return a completed result. The test did not say what it returned. |
| `workload_full_native_tests.rs` `real_camera_commands_origin_tls_completion_stop_and_reconnect_share_durable_evidence` | 49006088208, job 150733901915 (windows headless) | After Stop, the grant's availability was `unconfirmed` instead of `owned_process_tree_empty`. |
| `python_vision_native_tests.rs` `owned_private_vision_paces_consumer_and_witnesses_root_and_descendant_before_reuse` | 49014494967, job 150761287468 (windows headless) | "Owned process lifetime handle coverage is incomplete (total=4, held=3, active=0); exit unconfirmed". |

## The process-exit proof (the last two)

eefn proves that a capture or workload process tree has exited by holding a
handle to every process that was ever in its job object, then checking that
the job's lifetime process count equals the number of handles held. It
collects handles by listing the job's members every 10 ms while the root
runs, and again on Stop. A process that starts and exits between two
listings is never held, so the counts differ and eefn reports the exit as
**unconfirmed**. That is the safe direction (it never claims an exit it did
not see), but on a slow runner a short-lived process in the tree (for example
a helper Python or the console host starting) can fall between listings.

The vision failure shows exactly this: 4 processes ever in the job, 3 held.
The camera failure's `unconfirmed` availability is the same outcome seen
through the stop status.

This is not a fixed-sleep test problem, so waiting longer in the test would
not fix it. Possible fixes, each a change to fail-closed security code that
needs review:

1. Have the job object report each new process as it is created (a job
   completion port with `JOB_OBJECT_MSG_NEW_PROCESS`) and open a handle from a
   dedicated thread immediately. This narrows the gap but a process can still
   exit before the handle is opened.
2. Accept a process that is gone as proven exited when the job's own
   accounting already shows it as exited and no live member is unaccounted
   for. This changes what counts as proof and must be argued carefully.
3. Leave the proof as it is and make the test fixtures keep every descendant
   alive until it is held (the approach commit 84994ef used for the proxy
   fixture). This fixes the tests only; real work could still report
   `unconfirmed` on a slow PC.

## Diagnostics added

The interpreter recovery test and the camera stop-status test now print what
they received when they fail, so the next failure can be diagnosed from the
CI log.
