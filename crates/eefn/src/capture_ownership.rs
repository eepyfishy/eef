//! Separate node-owned camera/microphone reservations, held through observed Windows job exit.
//! This excludes our competing sources, not other applications or device drivers.
use anyhow::{Result, bail, ensure};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

pub(crate) const EXIT_OBSERVATION_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);

/// This reservation cannot distinguish an active source from a quarantined exit.
/// Neither condition permits another capture or a claim that effects stopped.
#[derive(Debug)]
pub(crate) struct Unavailable(&'static str);
impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} source is busy or its previous exit is unconfirmed",
            self.0
        )
    }
}
impl std::error::Error for Unavailable {}

#[derive(Clone)]
pub(crate) struct Pool(Arc<Semaphore>, &'static str);
impl Default for Pool {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(1)), "Microphone")
    }
}
impl Pool {
    pub(crate) fn camera() -> Self {
        Self(Arc::new(Semaphore::new(1)), "Camera")
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(crate) fn reserve(&self) -> Result<Reservation> {
        let permit = self
            .0
            .clone()
            .try_acquire_owned()
            .map_err(|_| Unavailable(self.1))?;
        Ok(Reservation(permit, None))
    }
}

// Unarmed reservations have started no process and release normally on Drop.
pub(crate) struct Reservation(OwnedSemaphorePermit, Option<ExitReporter>);

struct ExitReporter {
    stop: watch::Receiver<bool>,
    reply: oneshot::Sender<CancelledExit>,
}

/// Created only by this capture's cleanup after the owned tree is observed to
/// have exited. Holds metadata only and cannot keep OS handles alive.
pub(crate) struct CancelledExit(crate::process_stop::Observation);
impl CancelledExit {
    pub(crate) fn into_observation(self) -> crate::process_stop::Observation {
        self.0
    }
}
struct Quarantined(Option<OwnedSemaphorePermit>);
impl Quarantined {
    fn release_after_observation(mut self) {
        drop(self.0.take());
    }
}
impl Drop for Quarantined {
    fn drop(&mut self) {
        // An aborted cleanup observer must not optimistically free this source.
        if let Some(permit) = self.0.take() {
            permit.forget();
        }
    }
}
pub(crate) struct OwnedCapture {
    tree: Arc<crate::process_lifetime::ProcessTree>,
    reservation: Option<Quarantined>,
    cancelled_exit: Option<ExitReporter>,
}
impl Reservation {
    pub(crate) fn observe_cancelled_exit(
        mut self,
        stop: watch::Receiver<bool>,
    ) -> (Self, oneshot::Receiver<CancelledExit>) {
        let (send, receive) = oneshot::channel();
        self.1 = Some(ExitReporter { stop, reply: send });
        (self, receive)
    }

    pub(crate) fn bind(self, tree: Arc<crate::process_lifetime::ProcessTree>) -> OwnedCapture {
        OwnedCapture {
            tree,
            reservation: Some(Quarantined(Some(self.0))),
            cancelled_exit: self.1,
        }
    }
}
impl OwnedCapture {
    /// A witness for another job, or an already released capture, cannot release
    /// this reservation. Only process_lifetime can construct the local witness.
    pub(crate) fn observed_exit(
        &mut self,
        exit: &crate::process_lifetime::ObservedExit,
    ) -> Result<()> {
        ensure!(
            exit.belongs_to(&self.tree),
            "Source exit belongs to another owned job"
        );
        self.reservation
            .take()
            .ok_or_else(|| anyhow::anyhow!("Source reservation already retired"))?
            .release_after_observation();
        Ok(())
    }
    pub(crate) async fn retire(&mut self) -> Result<()> {
        if self.reservation.is_none() {
            return Ok(());
        }
        #[cfg(windows)]
        {
            // Cleanup observes already-retired authority. This never extends a
            // source's execution deadline or permits further source work.
            let exit = self
                .tree
                .terminate_and_witness_until(tokio::time::Instant::now() + EXIT_OBSERVATION_BUDGET)
                .await?;
            self.observed_exit(&exit)?;
            Ok(())
        }
        #[cfg(not(windows))]
        bail!("Owned capture tree observation is unsupported on this platform")
    }
}
impl Drop for OwnedCapture {
    fn drop(&mut self) {
        let Some(reservation) = self.reservation.take() else {
            return;
        };
        let cancelled_exit = self
            .cancelled_exit
            .take()
            .filter(|reporter| *reporter.stop.borrow())
            .map(|reporter| reporter.reply);
        #[cfg(windows)]
        {
            // Synchronous termination request precedes any final journal write.
            let _ = self.tree.request_termination();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let tree = self.tree.clone();
                runtime.spawn(async move {
                    if tree
                        .observe_owned_exit_until(
                            tokio::time::Instant::now() + EXIT_OBSERVATION_BUDGET,
                        )
                        .await
                        .is_ok()
                    {
                        reservation.release_after_observation();
                        if let Some(sender) = cancelled_exit {
                            let _ = sender
                                .send(CancelledExit(crate::process_stop::Observation::observed()));
                        }
                    }
                    // Failure, task abort and runtime shutdown quarantine it.
                });
            }
            // Without a runtime the reservation is quarantined on Drop.
        }
        #[cfg(not(windows))]
        drop((reservation, cancelled_exit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn camera_and_microphone_reservations_are_independent_but_camera_aliases_are_exclusive() {
        let microphone = Pool::default();
        let camera = Pool::camera();
        let alias = camera.clone();
        assert!(camera.same(&alias));
        assert!(!camera.same(&microphone));
        let camera_owner = camera.reserve().unwrap();
        let microphone_owner = microphone.reserve().unwrap();
        assert!(
            alias
                .reserve()
                .err()
                .unwrap()
                .to_string()
                .starts_with("Camera source is busy")
        );
        assert!(
            microphone
                .reserve()
                .err()
                .unwrap()
                .to_string()
                .starts_with("Microphone source is busy")
        );
        drop(camera_owner);
        assert!(alias.reserve().is_ok());
        assert!(microphone.reserve().is_err());
        drop(microphone_owner);
        assert!(microphone.reserve().is_ok());
    }
    #[test]
    fn aliases_and_clones_share_one_reservation_until_unarmed_drop() {
        let pool = Pool::default();
        let alias = pool.clone();
        assert!(pool.same(&alias));
        assert!(!pool.same(&Pool::default()));
        let reservation = pool.reserve().unwrap();
        assert!(
            alias
                .reserve()
                .err()
                .unwrap()
                .downcast_ref::<Unavailable>()
                .is_some()
        );
        drop(reservation);
        assert!(alias.reserve().is_ok());
    }
    #[test]
    fn abandoned_armed_observation_keeps_resource_quarantined() {
        let pool = Pool::default();
        let reservation = pool.reserve().unwrap();
        drop(Quarantined(Some(reservation.0)));
        assert!(pool.reserve().is_err());
    }
    #[test]
    fn positive_exit_observation_releases_exact_reservation() {
        let pool = Pool::default();
        let reservation = pool.reserve().unwrap();
        Quarantined(Some(reservation.0)).release_after_observation();
        assert!(pool.reserve().is_ok());
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn cancelled_capture_reservation_waits_for_held_root_and_descendant_exit() {
        use crate::process_lifetime::{
            spawn,
            tests::{Processes, args},
        };
        let dir = tempfile::tempdir().unwrap();
        let pool = Pool::default();
        let reservation = pool.reserve().unwrap();
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(args("loop", dir.path()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut child, tree) = spawn(&mut command).unwrap();
        let capture = reservation.bind(Arc::new(tree));
        let processes = Processes::observe(dir.path()).await;
        processes.alive();
        assert!(pool.reserve().is_err());
        drop(capture);
        // spawn() never polls its cleanup task synchronously. A kill request
        // alone must not release this permit, even if the processes exit fast.
        assert!(pool.reserve().is_err());
        let _next = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(next) = pool.reserve() {
                    assert!(
                        processes.exited_now(),
                        "Both held process handles must be signalled before reuse"
                    );
                    break next;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        child.wait().await.unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn exit_witness_cannot_release_another_capture_or_be_reused() {
        use crate::process_lifetime::{
            spawn,
            tests::{Processes, args},
        };
        let first_dir = tempfile::tempdir().unwrap();
        let second_dir = tempfile::tempdir().unwrap();
        let mut first_command = tokio::process::Command::new(std::env::current_exe().unwrap());
        first_command
            .args(args("loop", first_dir.path()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut second_command = tokio::process::Command::new(std::env::current_exe().unwrap());
        second_command
            .args(args("loop", second_dir.path()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut first_child, first_tree) = spawn(&mut first_command).unwrap();
        let (mut second_child, second_tree) = spawn(&mut second_command).unwrap();
        let first_tree = Arc::new(first_tree);
        let second_tree = Arc::new(second_tree);
        let first_pool = Pool::default();
        let second_pool = Pool::default();
        let mut first = first_pool.reserve().unwrap().bind(first_tree.clone());
        let mut second = second_pool.reserve().unwrap().bind(second_tree.clone());
        let first_processes = Processes::observe(first_dir.path()).await;
        let second_processes = Processes::observe(second_dir.path()).await;
        first_processes.alive();
        second_processes.alive();
        let first_exit = first_tree
            .terminate_and_witness_until(
                tokio::time::Instant::now() + std::time::Duration::from_secs(3),
            )
            .await
            .unwrap();
        assert!(first_processes.exited_now());
        assert!(first_exit.belongs_to(&first_tree));
        assert!(!first_exit.belongs_to(&second_tree));
        assert!(second.observed_exit(&first_exit).is_err());
        assert!(second_pool.reserve().is_err());
        second_processes.alive();
        first.observed_exit(&first_exit).unwrap();
        assert!(first_pool.reserve().is_ok());
        assert!(first.observed_exit(&first_exit).is_err());
        second.retire().await.unwrap();
        assert!(second_processes.exited_now());
        assert!(second_pool.reserve().is_ok());
        first_child.wait().await.unwrap();
        second_child.wait().await.unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn expired_exit_observation_cannot_mint_evidence_or_release_a_live_capture() {
        use crate::process_lifetime::{
            spawn,
            tests::{Processes, args},
        };
        let dir = tempfile::tempdir().unwrap();
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(args("loop", dir.path()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut child, tree) = spawn(&mut command).unwrap();
        let tree = Arc::new(tree);
        let pool = Pool::default();
        let mut capture = pool.reserve().unwrap().bind(tree.clone());
        let processes = Processes::observe(dir.path()).await;
        processes.alive();
        assert!(
            tree.terminate_and_witness_until(tokio::time::Instant::now())
                .await
                .is_err()
        );
        processes.alive();
        assert!(pool.reserve().is_err());
        capture.retire().await.unwrap();
        assert!(processes.exited_now());
        assert!(pool.reserve().is_ok());
        child.wait().await.unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn short_lived_descendants_are_held_and_witnessed_through_the_job_port() {
        use crate::process_lifetime::{spawn, tests::args};
        let dir = tempfile::tempdir().unwrap();
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(args("burst-children", dir.path()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut child, tree) = spawn(&mut command).unwrap();
        let tree = Arc::new(tree);
        let pool = Pool::default();
        let capture = pool.reserve().unwrap().bind(tree.clone());
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !dir.path().join("child-finished").is_file() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // Nothing listed the job while the helpers ran; only the port saw them.
        // Before the port, this witness failed with "coverage is incomplete".
        tree.terminate_and_witness_until(
            tokio::time::Instant::now() + std::time::Duration::from_secs(10),
        )
        .await
        .unwrap();
        child.wait().await.unwrap();
        drop(capture);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn missed_descendant_handle_cannot_be_replaced_by_empty_job_accounting() {
        use crate::process_lifetime::{spawn, tests::args};
        let dir = tempfile::tempdir().unwrap();
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(args("missed-child", dir.path()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Without the member watcher nobody holds the short-lived child, which
        // is the case this test guards: it must stay unconfirmed.
        crate::process_lifetime::UNWATCHED.with(|unwatched| unwatched.set(true));
        let spawned = spawn(&mut command);
        crate::process_lifetime::UNWATCHED.with(|unwatched| unwatched.set(false));
        let (mut child, tree) = spawned.unwrap();
        let tree = Arc::new(tree);
        let pool = Pool::default();
        let capture = pool.reserve().unwrap().bind(tree.clone());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !dir.path().join("child-finished").is_file() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let error = tree
            .terminate_and_witness_until(
                tokio::time::Instant::now() + std::time::Duration::from_secs(3),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("coverage is incomplete"));
        child.wait().await.unwrap();
        assert!(pool.reserve().is_err());
        drop(capture);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            pool.reserve().is_err(),
            "Unobserved lifetime membership must stay quarantined"
        );
    }
}
