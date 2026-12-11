//! Supervision: start each installed role, restart it with backoff when it
//! exits on its own, stop retrying after repeated quick crashes, and stop it
//! cleanly on request. Platform process control sits behind [`Host`].

use std::time::{Duration, Instant};

use crate::args::RoleSpec;
use crate::startup_link::TrayRole;

/// A run at least this long counts as healthy and resets the crash count.
pub const STABLE_RUN: Duration = Duration::from_secs(60);
/// Consecutive quick exits that make the tray stop retrying.
pub const GIVE_UP_AFTER: u32 = 6;
pub const FIRST_DELAY: Duration = Duration::from_secs(1);
pub const MAX_DELAY: Duration = Duration::from_secs(30);
/// Time a clean stop may take before the tray ends the process.
pub const STOP_GRACE: Duration = Duration::from_secs(30);
/// A clean exit this soon after start may mean another instance owns the role.
const QUICK_EXIT: Duration = Duration::from_secs(15);

/// Restart delay after `failures` consecutive quick exits, or `None` to stop.
pub fn restart_delay(failures: u32) -> Option<Duration> {
    if failures == 0 || failures >= GIVE_UP_AFTER {
        return None;
    }
    let delay = FIRST_DELAY.saturating_mul(1 << (failures - 1).min(16));
    Some(delay.min(MAX_DELAY))
}

/// Plain-language reason for a process exit code.
pub fn describe_exit(code: Option<u32>) -> String {
    match code {
        None => "stopped for an unknown reason".into(),
        Some(0) => "exited on its own (exit code 0)".into(),
        Some(1) => "stopped with an error (exit code 1)".into(),
        Some(101) => "stopped after an internal error (exit code 101)".into(),
        Some(0xC000_013A) => "was interrupted (exit code 0xC000013A)".into(),
        Some(0xC000_0005) => "crashed: access violation (exit code 0xC0000005)".into(),
        Some(0xC000_00FD) => "crashed: stack overflow (exit code 0xC00000FD)".into(),
        Some(0xC000_0409) => "crashed: fast fail (exit code 0xC0000409)".into(),
        Some(code) if code >= 0xC000_0000 => format!("crashed (exit code 0x{code:08X})"),
        Some(code) => format!("stopped with exit code {code}"),
    }
}

/// Platform process control used by the supervisor.
pub trait Host {
    type Process;
    fn spawn(&mut self, spec: &RoleSpec, open_dashboard: bool) -> Result<Self::Process, String>;
    /// A running instance of this role that the tray did not start itself.
    fn find_running(&mut self, spec: &RoleSpec) -> Option<Self::Process>;
    /// `Some(exit code)` once the process has exited.
    fn exited(&mut self, process: &mut Self::Process) -> Option<Option<u32>>;
    /// Ask for the role's normal Ctrl+C shutdown. False if it cannot be asked.
    fn request_stop(&mut self, process: &mut Self::Process) -> bool;
    fn terminate(&mut self, process: &mut Self::Process);
    fn record(&mut self, line: &str);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterStop {
    Start,
    Halt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running {
        since: Instant,
        adopted: bool,
    },
    Waiting {
        until: Instant,
    },
    Stopping {
        since: Instant,
        then: AfterStop,
        forced: bool,
    },
    Stopped,
    GaveUp,
}

/// What the tray shows for one role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Running { adopted: bool },
    Restarting { in_seconds: u64 },
    Stopping,
    Stopped,
    NeedsAttention { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleView {
    pub spec: RoleSpec,
    pub status: Status,
    pub last_exit: Option<String>,
}

struct Slot<P> {
    spec: RoleSpec,
    process: Option<P>,
    phase: Phase,
    failures: u32,
    open_dashboard: bool,
    last_exit: Option<String>,
    attention: Option<String>,
}

pub struct Supervisor<H: Host> {
    pub host: H,
    slots: Vec<Slot<H::Process>>,
    quitting: bool,
    notices: Vec<(String, String)>,
}

impl<H: Host> Supervisor<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            slots: Vec::new(),
            quitting: false,
            notices: Vec::new(),
        }
    }

    /// Supervise a role; the first instance of each role wins. Returns true if
    /// the role is now supervised (newly or already).
    pub fn add(&mut self, spec: RoleSpec, open_dashboard: bool, now: Instant) -> bool {
        if self.quitting {
            return false;
        }
        if let Some(existing) = self.spec(spec.role) {
            if existing.dir != spec.dir {
                let line = format!(
                    "{} from {} was not added: the tray already runs it from {}",
                    spec.name(),
                    spec.dir.display(),
                    existing.dir.display()
                );
                self.host.record(&line);
            }
            return true;
        }
        let adopted = self.host.find_running(&spec);
        let mut slot = Slot {
            spec,
            process: None,
            phase: Phase::Stopped,
            failures: 0,
            open_dashboard,
            last_exit: None,
            attention: None,
        };
        match adopted {
            Some(process) => {
                let line = format!(
                    "{} is already running; the tray now watches it",
                    slot.spec.name()
                );
                self.host.record(&line);
                slot.process = Some(process);
                slot.phase = Phase::Running {
                    since: now,
                    adopted: true,
                };
            }
            None => Self::start(&mut self.host, &mut slot, now),
        }
        self.slots.push(slot);
        true
    }

    fn start(host: &mut H, slot: &mut Slot<H::Process>, now: Instant) {
        let open = std::mem::take(&mut slot.open_dashboard);
        match host.spawn(&slot.spec, open) {
            Ok(process) => {
                let line = format!("started {}", slot.spec.name());
                host.record(&line);
                slot.process = Some(process);
                slot.phase = Phase::Running {
                    since: now,
                    adopted: false,
                };
            }
            Err(error) => {
                let reason = format!("could not start: {error}");
                Self::failed(host, slot, reason, Duration::ZERO, now);
            }
        }
    }

    fn failed(
        host: &mut H,
        slot: &mut Slot<H::Process>,
        reason: String,
        ran_for: Duration,
        now: Instant,
    ) -> Option<(String, String)> {
        if ran_for >= STABLE_RUN {
            slot.failures = 0;
        }
        slot.failures += 1;
        slot.last_exit = Some(reason.clone());
        match restart_delay(slot.failures) {
            Some(delay) => {
                let seconds = delay.as_secs();
                let line = format!("{} {reason}; restarting in {seconds} s", slot.spec.name());
                host.record(&line);
                let until = now + delay;
                slot.phase = Phase::Waiting { until };
                None
            }
            None => {
                let attention = format!(
                    "{} {reason}. It stopped {} times in a row, so the tray stopped restarting it. Choose Restart after fixing the cause.",
                    slot.spec.name(),
                    slot.failures
                );
                host.record(&attention);
                slot.attention = Some(attention.clone());
                slot.phase = Phase::GaveUp;
                let title = format!("{} needs attention", slot.spec.name());
                Some((title, attention))
            }
        }
    }

    /// Advance timers and observe exits. Call about twice a second.
    pub fn tick(&mut self, now: Instant) {
        let quitting = self.quitting;
        for slot in &mut self.slots {
            let exit = match slot.process.as_mut() {
                Some(process) => self.host.exited(process),
                None => None,
            };
            match slot.phase {
                Phase::Running { since, adopted } => {
                    let Some(code) = exit else { continue };
                    slot.process = None;
                    let ran_for = now.saturating_duration_since(since);
                    if quitting {
                        slot.phase = Phase::Stopped;
                        continue;
                    }
                    if code == Some(0) && ran_for < QUICK_EXIT {
                        if let Some(process) = self.host.find_running(&slot.spec) {
                            let line = format!(
                                "{} handed over to an instance that is already running; the tray now watches it",
                                slot.spec.name()
                            );
                            self.host.record(&line);
                            slot.process = Some(process);
                            slot.phase = Phase::Running {
                                since: now,
                                adopted: true,
                            };
                            continue;
                        }
                    }
                    let mut reason = describe_exit(code);
                    if adopted {
                        reason.push_str(" (started outside the tray)");
                    }
                    let notice = Self::failed(&mut self.host, slot, reason, ran_for, now);
                    self.notices.extend(notice);
                }
                Phase::Waiting { until } if now >= until && !quitting => {
                    Self::start(&mut self.host, slot, now);
                }
                Phase::Stopping {
                    since,
                    then,
                    forced,
                } => {
                    if let Some(code) = exit {
                        slot.process = None;
                        let ended = if forced { "was ended" } else { "stopped" };
                        let reason = describe_exit(code);
                        let line = format!("{} {ended} ({reason})", slot.spec.name());
                        self.host.record(&line);
                        if then == AfterStop::Start && !quitting {
                            slot.failures = 0;
                            Self::start(&mut self.host, slot, now);
                        } else {
                            slot.phase = Phase::Stopped;
                        }
                    } else if !forced && now.saturating_duration_since(since) >= STOP_GRACE {
                        let line = format!(
                            "{} did not stop within {} s; ending it",
                            slot.spec.name(),
                            STOP_GRACE.as_secs()
                        );
                        self.host.record(&line);
                        if let Some(process) = slot.process.as_mut() {
                            self.host.terminate(process);
                        }
                        slot.phase = Phase::Stopping {
                            since,
                            then,
                            forced: true,
                        };
                    }
                }
                _ => {}
            }
        }
    }

    fn stop(&mut self, then: AfterStop, now: Instant) {
        for slot in &mut self.slots {
            match slot.phase {
                Phase::Running { adopted, .. } => {
                    let asked = match slot.process.as_mut() {
                        Some(process) => self.host.request_stop(process),
                        None => false,
                    };
                    if asked {
                        let line = format!("stopping {}", slot.spec.name());
                        self.host.record(&line);
                        slot.phase = Phase::Stopping {
                            since: now,
                            then,
                            forced: false,
                        };
                        continue;
                    }
                    let origin = if adopted {
                        "was started outside the tray and "
                    } else {
                        ""
                    };
                    let text = format!(
                        "{} {origin}could not be asked to stop cleanly, so it was left running. Stop it from its own window, or sign out and back in.",
                        slot.spec.name()
                    );
                    self.host.record(&text);
                    let title = format!("{} is still running", slot.spec.name());
                    self.notices.push((title, text));
                    if then == AfterStop::Halt {
                        slot.process = None;
                        slot.phase = Phase::Stopped;
                    }
                }
                Phase::Waiting { .. } | Phase::GaveUp | Phase::Stopped => {
                    if then == AfterStop::Start {
                        slot.failures = 0;
                        slot.attention = None;
                        Self::start(&mut self.host, slot, now);
                    } else {
                        slot.phase = Phase::Stopped;
                    }
                }
                Phase::Stopping { .. } => {}
            }
        }
    }

    /// Restart every role through its normal stop, and clear any give-up.
    pub fn restart(&mut self, now: Instant) {
        if self.quitting {
            return;
        }
        for slot in &mut self.slots {
            slot.attention = None;
            slot.failures = 0;
        }
        self.stop(AfterStop::Start, now);
    }

    /// Stop every role cleanly; [`Self::finished`] reports completion.
    pub fn quit(&mut self, now: Instant) {
        self.quitting = true;
        self.stop(AfterStop::Halt, now);
    }

    pub fn finished(&self) -> bool {
        let stopped = |slot: &Slot<H::Process>| slot.phase == Phase::Stopped;
        self.quitting && self.slots.iter().all(stopped)
    }

    pub fn quitting(&self) -> bool {
        self.quitting
    }

    pub fn take_notices(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.notices)
    }

    pub fn is_running(&self, role: TrayRole) -> bool {
        for slot in &self.slots {
            if slot.spec.role == role {
                return matches!(slot.phase, Phase::Running { .. });
            }
        }
        false
    }

    pub fn spec(&self, role: TrayRole) -> Option<&RoleSpec> {
        for slot in &self.slots {
            if slot.spec.role == role {
                return Some(&slot.spec);
            }
        }
        None
    }

    pub fn views(&self, now: Instant) -> Vec<RoleView> {
        let mut views = Vec::new();
        for slot in &self.slots {
            let status = match slot.phase {
                Phase::Running { adopted, .. } => Status::Running { adopted },
                Phase::Waiting { until } => {
                    let wait = until.saturating_duration_since(now);
                    Status::Restarting {
                        in_seconds: wait.as_secs(),
                    }
                }
                Phase::Stopping { .. } => Status::Stopping,
                Phase::Stopped => Status::Stopped,
                Phase::GaveUp => {
                    let reason = slot.attention.clone().unwrap_or_default();
                    Status::NeedsAttention { reason }
                }
            };
            views.push(RoleView {
                spec: slot.spec.clone(),
                status,
                last_exit: slot.last_exit.clone(),
            });
        }
        views
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[derive(Debug)]
    struct Fake {
        pid: u32,
        exit: Option<Option<u32>>,
        console: bool,
    }

    #[derive(Default)]
    struct FakeHost {
        next_pid: u32,
        spawned: Vec<(u32, bool)>,
        running_elsewhere: Option<Fake>,
        stops: Vec<u32>,
        terminated: Vec<u32>,
        fail_spawn: bool,
        log: Vec<String>,
        exits: Vec<(u32, Option<u32>)>,
    }

    impl Host for FakeHost {
        type Process = Fake;
        fn spawn(&mut self, _: &RoleSpec, open: bool) -> Result<Fake, String> {
            if self.fail_spawn {
                return Err("eefn.exe is missing".into());
            }
            self.next_pid += 1;
            self.spawned.push((self.next_pid, open));
            Ok(Fake {
                pid: self.next_pid,
                exit: None,
                console: true,
            })
        }
        fn find_running(&mut self, _: &RoleSpec) -> Option<Fake> {
            self.running_elsewhere.take()
        }
        fn exited(&mut self, process: &mut Fake) -> Option<Option<u32>> {
            if let Some(index) = self.exits.iter().position(|(pid, _)| *pid == process.pid) {
                process.exit = Some(self.exits.remove(index).1);
            }
            process.exit
        }
        fn request_stop(&mut self, process: &mut Fake) -> bool {
            self.stops.push(process.pid);
            process.console
        }
        fn terminate(&mut self, process: &mut Fake) {
            self.terminated.push(process.pid);
            self.exits.push((process.pid, Some(1)));
        }
        fn record(&mut self, line: &str) {
            self.log.push(line.into());
        }
    }

    fn node() -> RoleSpec {
        RoleSpec {
            role: TrayRole::Node,
            dir: PathBuf::from(r"C:\eefn"),
        }
    }

    fn status(supervisor: &Supervisor<FakeHost>, now: Instant) -> Status {
        supervisor.views(now)[0].status.clone()
    }

    #[test]
    fn backoff_doubles_then_gives_up() {
        let delays: Vec<_> = (1..=GIVE_UP_AFTER).map(restart_delay).collect();
        assert_eq!(delays[0], Some(Duration::from_secs(1)));
        assert_eq!(delays[1], Some(Duration::from_secs(2)));
        assert_eq!(delays[4], Some(Duration::from_secs(16)));
        assert_eq!(delays[5], None);
        assert_eq!(restart_delay(0), None);
    }

    #[test]
    fn exit_reasons_are_plain_language() {
        let internal = describe_exit(Some(101));
        assert_eq!(internal, "stopped after an internal error (exit code 101)");
        let access = describe_exit(Some(0xC000_0005));
        assert!(access.starts_with("crashed: access violation"));
        let missing = describe_exit(Some(0xC000_0135));
        assert_eq!(missing, "crashed (exit code 0xC0000135)");
        assert_eq!(describe_exit(Some(7)), "stopped with exit code 7");
        assert_eq!(describe_exit(None), "stopped for an unknown reason");
    }

    #[test]
    fn killed_node_is_restarted_after_a_delay() {
        let start = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        assert!(supervisor.add(node(), true, start));
        assert_eq!(supervisor.host.spawned, vec![(1, true)]);
        assert!(supervisor.is_running(TrayRole::Node));
        supervisor.host.exits.push((1, Some(1)));
        let later = start + Duration::from_secs(120);
        supervisor.tick(later);
        let restarting = Status::Restarting { in_seconds: 1 };
        assert_eq!(status(&supervisor, later), restarting);
        let last_exit = supervisor.views(later)[0].last_exit.clone();
        let expected = "stopped with an error (exit code 1)";
        assert_eq!(last_exit.as_deref(), Some(expected));
        supervisor.tick(later + Duration::from_millis(500));
        assert_eq!(supervisor.host.spawned.len(), 1);
        supervisor.tick(later + Duration::from_secs(1));
        assert_eq!(supervisor.host.spawned, vec![(1, true), (2, false)]);
        assert!(supervisor.is_running(TrayRole::Node));
    }

    #[test]
    fn repeated_quick_crashes_stop_retrying_until_restart() {
        let mut now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        supervisor.add(node(), false, now);
        for attempt in 1..=GIVE_UP_AFTER {
            supervisor.host.exits.push((attempt, Some(0xC000_0005)));
            now += Duration::from_secs(2);
            supervisor.tick(now);
            now += MAX_DELAY;
            supervisor.tick(now);
        }
        assert_eq!(supervisor.host.spawned.len() as u32, GIVE_UP_AFTER);
        let Status::NeedsAttention { reason } = status(&supervisor, now) else {
            panic!("expected the tray to give up");
        };
        assert!(reason.contains("access violation"));
        assert!(reason.contains("6 times in a row"));
        let notices = supervisor.take_notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].0, "eef node needs attention");
        now += Duration::from_secs(600);
        supervisor.tick(now);
        assert_eq!(supervisor.host.spawned.len() as u32, GIVE_UP_AFTER);
        supervisor.restart(now);
        assert_eq!(supervisor.host.spawned.len() as u32, GIVE_UP_AFTER + 1);
        let running = Status::Running { adopted: false };
        assert_eq!(status(&supervisor, now), running);
    }

    #[test]
    fn a_long_healthy_run_resets_the_crash_count() {
        let mut now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        supervisor.add(node(), false, now);
        for pid in 1..=20 {
            supervisor.host.exits.push((pid, Some(101)));
            now += STABLE_RUN;
            supervisor.tick(now);
            let restarting = Status::Restarting { in_seconds: 1 };
            assert_eq!(status(&supervisor, now), restarting);
            now += FIRST_DELAY;
            supervisor.tick(now);
        }
        assert_eq!(supervisor.host.spawned.len(), 21);
    }

    #[test]
    fn spawn_failures_count_as_crashes() {
        let mut now = Instant::now();
        let host = FakeHost {
            fail_spawn: true,
            ..FakeHost::default()
        };
        let mut supervisor = Supervisor::new(host);
        supervisor.add(node(), false, now);
        for _ in 0..GIVE_UP_AFTER {
            now += MAX_DELAY;
            supervisor.tick(now);
        }
        let Status::NeedsAttention { reason } = status(&supervisor, now) else {
            panic!("expected the tray to give up");
        };
        assert!(reason.contains("could not start: eefn.exe is missing"));
    }

    #[test]
    fn quit_uses_the_clean_stop_and_waits_for_exit() {
        let now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        supervisor.add(node(), false, now);
        supervisor.quit(now);
        assert_eq!(supervisor.host.stops, vec![1]);
        assert_eq!(status(&supervisor, now), Status::Stopping);
        assert!(!supervisor.finished());
        supervisor.host.exits.push((1, Some(0)));
        supervisor.tick(now + Duration::from_secs(2));
        assert!(supervisor.finished());
        assert!(supervisor.host.terminated.is_empty());
        assert_eq!(supervisor.host.spawned.len(), 1);
        assert!(!supervisor.add(node(), false, now));
    }

    #[test]
    fn a_stop_that_hangs_is_ended_after_the_grace_period() {
        let now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        supervisor.add(node(), false, now);
        supervisor.quit(now);
        supervisor.tick(now + STOP_GRACE - Duration::from_secs(1));
        assert!(supervisor.host.terminated.is_empty());
        supervisor.tick(now + STOP_GRACE);
        assert_eq!(supervisor.host.terminated, vec![1]);
        supervisor.tick(now + STOP_GRACE + Duration::from_secs(1));
        assert!(supervisor.finished());
        let log = supervisor.host.log.join("\n");
        assert!(log.contains("was ended"));
    }

    #[test]
    fn restart_stops_cleanly_then_starts_again() {
        let now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        supervisor.add(node(), false, now);
        supervisor.restart(now);
        assert_eq!(supervisor.host.stops, vec![1]);
        supervisor.host.exits.push((1, Some(0)));
        supervisor.tick(now + Duration::from_secs(1));
        assert_eq!(supervisor.host.spawned.len(), 2);
        assert!(supervisor.is_running(TrayRole::Node));
    }

    #[test]
    fn restart_brings_both_roles_back() {
        let now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        let coordinator = RoleSpec {
            role: TrayRole::Coordinator,
            dir: PathBuf::from(r"C:\eef"),
        };
        supervisor.add(coordinator, false, now);
        supervisor.add(node(), false, now);
        supervisor.restart(now);
        assert_eq!(supervisor.host.stops, vec![1, 2]);
        assert!(!supervisor.quitting());
        supervisor.host.exits.push((1, Some(0)));
        supervisor.host.exits.push((2, Some(0)));
        supervisor.tick(now + Duration::from_secs(1));
        assert_eq!(supervisor.host.spawned.len(), 4);
        assert!(supervisor.is_running(TrayRole::Coordinator));
        assert!(supervisor.is_running(TrayRole::Node));
    }

    #[test]
    fn an_existing_instance_is_watched_instead_of_started_twice() {
        let now = Instant::now();
        let host = FakeHost {
            running_elsewhere: Some(Fake {
                pid: 77,
                exit: None,
                console: false,
            }),
            ..FakeHost::default()
        };
        let mut supervisor = Supervisor::new(host);
        supervisor.add(node(), false, now);
        assert!(supervisor.host.spawned.is_empty());
        let watched = Status::Running { adopted: true };
        assert_eq!(status(&supervisor, now), watched);
        supervisor.quit(now);
        assert!(supervisor.finished());
        let notices = supervisor.take_notices();
        assert_eq!(notices[0].0, "eef node is still running");
        let text = &notices[0].1;
        assert!(text.contains("started outside the tray and could not"));
    }

    #[test]
    fn a_quick_clean_exit_hands_over_to_a_running_instance() {
        let now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        supervisor.add(node(), false, now);
        supervisor.host.running_elsewhere = Some(Fake {
            pid: 90,
            exit: None,
            console: true,
        });
        supervisor.host.exits.push((1, Some(0)));
        supervisor.tick(now + Duration::from_secs(1));
        let watched = Status::Running { adopted: true };
        assert_eq!(status(&supervisor, now), watched);
        assert_eq!(supervisor.host.spawned.len(), 1);
        supervisor.host.exits.push((90, Some(0xC000_0005)));
        let later = now + Duration::from_secs(5);
        supervisor.tick(later);
        let last = supervisor.views(later)[0].last_exit.clone().unwrap();
        assert!(last.ends_with("(started outside the tray)"));
    }

    #[test]
    fn duplicate_roles_keep_the_first_installation() {
        let now = Instant::now();
        let mut supervisor = Supervisor::new(FakeHost::default());
        supervisor.add(node(), false, now);
        let other = RoleSpec {
            role: TrayRole::Node,
            dir: PathBuf::from(r"D:\other"),
        };
        assert!(supervisor.add(other, false, now));
        assert_eq!(supervisor.views(now).len(), 1);
        assert_eq!(supervisor.spec(TrayRole::Node).unwrap().dir, node().dir);
        assert_eq!(supervisor.host.spawned.len(), 1);
    }
}
