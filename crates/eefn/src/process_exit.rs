//! Bounded owned-process handle coverage. Job accounting alone is not a process
//! wait barrier; a witness additionally needs every lifetime member represented
//! by a unique retained handle, and every such handle signalled.
use anyhow::{Context, Result, bail, ensure};
use std::{
    os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle},
    sync::{Arc, Mutex},
};
use windows_sys::Win32::{
    Foundation::{CompareObjectHandles, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        IO::{
            CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
            PostQueuedCompletionStatus,
        },
        JobObjects::{
            IsProcessInJob, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectAssociateCompletionPortInformation,
            JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
            QueryInformationJobObject, SetInformationJobObject,
        },
        Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
    },
};

const MAX_TRACKED: usize = 128;
#[derive(Default)]
pub(super) struct Tracker(Mutex<Vec<OwnedHandle>>);
#[repr(C)]
struct Members {
    assigned: u32,
    listed: u32,
    ids: [usize; MAX_TRACKED],
}
impl Tracker {
    fn hold(&self, job: HANDLE, process: OwnedHandle) -> Result<()> {
        let mut belongs = 0;
        // SAFETY: both handles are retained by their owners throughout this call.
        ensure!(
            unsafe { IsProcessInJob(process.as_raw_handle(), job, &mut belongs) } != 0
                && belongs != 0,
            "Observed process membership in the owned job is unconfirmed"
        );
        let mut held = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Owned process coverage unavailable"))?;
        if held.iter().any(|old| unsafe { CompareObjectHandles(old.as_raw_handle(), process.as_raw_handle()) } != 0) {
            return Ok(());
        }
        ensure!(
            held.len() < MAX_TRACKED,
            "Owned process handle coverage limit exceeded"
        );
        held.push(process);
        Ok(())
    }
    /// Retain the member with this PID. The PID is only a lookup hint for our
    /// exact unnamed job: membership and kernel-object identity are checked
    /// before retaining/waiting, never PID-based termination.
    fn open_and_hold(&self, job: HANDLE, pid: u32) -> Result<()> {
        // SAFETY: plain query-only open; the result is checked and wrapped once.
        let raw = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        ensure!(!raw.is_null(), "Owned process handle could not be retained");
        // SAFETY: OpenProcess returned a new owned handle, wrapped once.
        let process =
            unsafe { <OwnedHandle as std::os::windows::io::FromRawHandle>::from_raw_handle(raw) };
        self.hold(job, process)
    }
    pub(super) fn hold_root(&self, job: HANDLE, process: HANDLE) -> Result<()> {
        // SAFETY: caller holds the suspended, already assigned Child. Duplicate
        // that exact handle before user code resumes; never reopen the root PID.
        let process = unsafe { BorrowedHandle::borrow_raw(process) }
            .try_clone_to_owned()
            .context("Retain owned root process identity")?;
        self.hold(job, process)
    }
    pub(super) fn capture_members(&self, job: HANDLE) -> Result<()> {
        let mut members = Members {
            assigned: 0,
            listed: 0,
            ids: [0; MAX_TRACKED],
        };
        let mut bytes = 0;
        // SAFETY: documented variable-tail layout with fixed bounded storage.
        ensure!(
            unsafe {
                QueryInformationJobObject(
                    job,
                    JobObjectBasicProcessIdList,
                    (&mut members as *mut Members).cast(),
                    std::mem::size_of_val(&members) as u32,
                    &mut bytes,
                )
            } != 0,
            "Owned job member list unavailable or exceeds the handle coverage bound"
        );
        ensure!(
            members.assigned == members.listed
                && members.listed as usize <= MAX_TRACKED
                && bytes as usize <= std::mem::size_of_val(&members)
                && bytes as usize >= 8 + members.listed as usize * std::mem::size_of::<usize>(),
            "Incomplete owned job member list"
        );
        let mut first_error = None;
        for pid in &members.ids[..members.listed as usize] {
            let result = u32::try_from(*pid)
                .map_err(anyhow::Error::from)
                .and_then(|pid| self.open_and_hold(job, pid));
            if let Err(error) = result {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn retained_count(&self) -> Result<usize> {
        Ok(self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Owned process coverage unavailable"))?
            .len())
    }
    #[cfg(test)]
    pub(super) fn retains_process_identity(&self, process: &OwnedHandle) -> Result<bool> {
        let held = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Owned process coverage unavailable"))?;
        // SAFETY: both sides retain their handles for the complete comparison.
        Ok(held.iter().any(|old| unsafe {
            CompareObjectHandles(old.as_raw_handle(), process.as_raw_handle()) != 0
        }))
    }
    pub(super) fn observed_all(&self, job: HANDLE) -> Result<bool> {
        // A raced/missed lookup cannot be promoted into proof. The independent
        // lifetime count below must exactly match unique held identities.
        let _ = self.capture_members(job);
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let mut bytes = 0;
        ensure!(
            unsafe {
                QueryInformationJobObject(
                    job,
                    JobObjectBasicAccountingInformation,
                    (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    std::mem::size_of_val(&accounting) as u32,
                    &mut bytes,
                )
            } != 0
                && bytes as usize == std::mem::size_of_val(&accounting),
            "Owned process lifetime accounting unavailable"
        );
        let held = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Owned process coverage unavailable"))?;
        ensure!(
            accounting.TotalProcesses as usize <= MAX_TRACKED,
            "Owned process lifetime exceeds handle coverage bound"
        );
        if accounting.ActiveProcesses != 0 {
            return Ok(false);
        }
        ensure!(
            accounting.TotalProcesses as usize == held.len() && !held.is_empty(),
            "Owned process lifetime handle coverage is incomplete (total={}, held={}, active={}); exit unconfirmed",
            accounting.TotalProcesses,
            held.len(),
            accounting.ActiveProcesses
        );
        for process in held.iter() {
            match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => {}
                WAIT_TIMEOUT => return Ok(false),
                _ => bail!("Owned process exit handle observation unavailable"),
            }
        }
        Ok(true)
    }
}

const JOB_KEY: usize = 1;
const STOP_KEY: usize = usize::MAX;
/// JOB_OBJECT_MSG_NEW_PROCESS: the message's overlapped pointer is the PID.
const MESSAGE_NEW_PROCESS: u32 = 6;

/// Retains each new member as soon as Windows reports it through the job's
/// completion port, so a helper that starts and exits between two member
/// listings is still held. This only adds handles to the same coverage: the
/// proof is unchanged (every lifetime member held, every handle signalled).
/// Windows does not guarantee port delivery, so a missed message still leaves
/// coverage incomplete and the exit unconfirmed.
pub(super) struct Watcher {
    port: OwnedHandle,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Watcher {
    /// Associate before any process is assigned to the job.
    pub(super) fn start(job: &OwnedHandle, tracker: Arc<Tracker>) -> Result<Self> {
        // SAFETY: a new port not bound to any file; checked and wrapped once.
        let raw =
            unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        ensure!(!raw.is_null(), "Owned job event port unavailable");
        // SAFETY: CreateIoCompletionPort returned a new owned handle.
        let port =
            unsafe { <OwnedHandle as std::os::windows::io::FromRawHandle>::from_raw_handle(raw) };
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: JOB_KEY as *mut std::ffi::c_void,
            CompletionPort: port.as_raw_handle(),
        };
        // SAFETY: live owned job and port; correctly sized initialized input.
        ensure!(
            unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectAssociateCompletionPortInformation,
                    (&association as *const JOBOBJECT_ASSOCIATE_COMPLETION_PORT).cast(),
                    std::mem::size_of_val(&association) as u32,
                )
            } != 0,
            "Owned job event port could not be associated"
        );
        let watched_job = job
            .try_clone()
            .context("Retain owned job for its event port")?;
        let watched_port = port.try_clone().context("Retain owned job event port")?;
        let thread = std::thread::Builder::new()
            .name("eefn-job-members".into())
            .spawn(move || watch(watched_job, watched_port, tracker))
            .context("Start owned job member watcher")?;
        Ok(Self {
            port,
            thread: Some(thread),
        })
    }
}
fn watch(job: OwnedHandle, port: OwnedHandle, tracker: Arc<Tracker>) {
    loop {
        let mut message = 0u32;
        let mut key = 0usize;
        let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();
        // SAFETY: live port and out-parameters owned by this frame.
        let received = unsafe {
            GetQueuedCompletionStatus(
                port.as_raw_handle(),
                &mut message,
                &mut key,
                &mut overlapped,
                u32::MAX,
            )
        };
        if received == 0 || key == STOP_KEY {
            return;
        }
        if key == JOB_KEY && message == MESSAGE_NEW_PROCESS {
            if let Ok(pid) = u32::try_from(overlapped as usize) {
                // A failed open (already gone, PID reused outside the job) is
                // never evidence; the final accounting still decides.
                let _ = tracker.open_and_hold(job.as_raw_handle(), pid);
            }
        }
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: live port; a null overlapped carries no data.
        unsafe {
            PostQueuedCompletionStatus(self.port.as_raw_handle(), 0, STOP_KEY, std::ptr::null())
        };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
