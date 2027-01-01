//! Global cache maintenance and process memory feedback.
use super::{Project, Published, process::Runtime, retire::Retired};
use crate::contracts::{DiagnosticItem, FrozenWorld, PreviewSnapshot};
use crossbeam_channel::Receiver;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use sysinfo::{MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const RECOVERY: Duration = Duration::from_secs(10);
static CHILD_PID: AtomicU32 = AtomicU32::new(0);

/// Register the live language server, or clear its PID when it exits.
/// Registration is valid even before the compiler runtime starts.
pub fn register_child_pid(pid: Option<u32>) {
    let pid = pid.filter(|&p| p != std::process::id()).unwrap_or(0);
    if CHILD_PID.swap(pid, Ordering::Relaxed) != pid {
        super::process::request_memory_sample();
    }
}

/// Limit the preview cache to half of available RAM with a 192 MiB floor,
/// always honoring smaller user budgets.
pub fn adaptive_preview_budget_mib(configured_mib: u32, available_bytes: u64) -> u32 {
    u64::from(configured_mib).min((available_bytes >> 21).max(192)) as u32
}

fn sample_rss(sys: &mut System, child: u32) -> Option<u64> {
    let own = std::process::id();
    let pids = [Pid::from_u32(own), Pid::from_u32(child)];
    let targets = if child == 0 || child == own {
        &pids[..1]
    } else {
        &pids[..]
    };
    // sysinfo retains handles for PIDs outside the refreshed set. Discard
    // obsolete handles on server replacement, never on ordinary samples.
    if sys.processes().keys().any(|pid| !targets.contains(pid)) {
        *sys = System::new().ok()?;
    }
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(targets),
        true,
        ProcessRefreshKind::nothing().without_tasks().with_memory(),
    );
    let own = sys.process(targets[0])?.memory();
    let child = targets
        .get(1)
        .and_then(|&pid| sys.process(pid))
        .map_or(0, |p| p.memory());
    Some(own.saturating_add(child))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

/// Read from the app when updating its preview/export admission policy.
/// Never raise a lower user budget to the indicated ceiling.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryStatus {
    pub rss_bytes: Option<u64>,
    /// Host RAM available at the last maintenance sample.
    pub available_bytes: u64,
    pub pressure: Pressure,
    pub compile_paused: bool,
    pub last_eviction: Option<(usize, Duration)>,
}
impl MemoryStatus {
    pub fn preview_budget(self, configured_bytes: u64) -> u64 {
        if self.pressure == Pressure::Normal {
            configured_bytes
        } else {
            configured_bytes.min(192 << 20)
        }
    }
    pub fn allow_export(self) -> bool {
        self.pressure != Pressure::Critical
    }
    pub fn allow_prefetch(self) -> bool {
        self.pressure != Pressure::Critical
    }
    pub fn allow_thumbnails(self) -> bool {
        self.pressure == Pressure::Normal
    }
}

struct Policy {
    soft: u64,
    warning: u64,
    critical: u64,
    recover: u64,
    normal: u64,
    status: MemoryStatus,
    alert: Pressure,
    above: bool,
    below_critical: Option<Instant>,
    below_warning: Option<Instant>,
}

impl Policy {
    // Unavailable RAM information falls back to the small-machine limits.
    fn for_ram(total: u64) -> Self {
        let warning_bytes = (total / 6).clamp(1280 << 20, 3072 << 20);
        let critical_bytes = (total / 4).clamp(1792 << 20, 4608 << 20);
        Self {
            soft: (total / 12).clamp(320 << 20, 768 << 20),
            warning: warning_bytes,
            critical: critical_bytes,
            recover: critical_bytes * 5 / 6,
            normal: warning_bytes * 17 / 20,
            status: MemoryStatus::default(),
            alert: Pressure::Normal,
            above: false,
            below_critical: None,
            below_warning: None,
        }
    }

    fn finish(&self) -> usize {
        match self.status.pressure {
            Pressure::Normal if self.status.rss_bytes.is_some_and(|n| n >= self.soft) => 2,
            Pressure::Normal => 10,
            Pressure::Warning => 1,
            Pressure::Critical => 0,
        }
    }

    // Confirm a first high sample or a pending hysteresis transition once.
    // Stable pressure levels do not need an RSS clock.
    fn next_check(&self, now: Instant) -> Option<Instant> {
        match self.status.pressure {
            Pressure::Normal if self.above => Some(now + Duration::from_secs(1)),
            Pressure::Normal => None,
            Pressure::Warning => self.below_warning.map(|since| since + RECOVERY),
            Pressure::Critical if !self.status.compile_paused && self.critical() => {
                Some(now + Duration::from_secs(1))
            }
            Pressure::Critical => self.below_critical.map(|since| since + RECOVERY),
        }
    }

    fn critical(&self) -> bool {
        self.alert == Pressure::Critical
            || self.status.rss_bytes.is_some_and(|n| n >= self.critical)
    }

    fn sample(&mut self, now: Instant, rss: Option<u64>, idle: bool) -> Option<usize> {
        let crossed_soft = rss.is_some_and(|n| n >= self.soft)
            && self.status.rss_bytes.is_none_or(|n| n < self.soft);
        self.status.rss_bytes = rss;
        let high = rss.is_some_and(|n| n >= self.warning);
        let warning = self.alert == Pressure::Warning || (high && self.above);
        self.above = high;
        self.update(now, warning, idle).or_else(|| {
            (idle && crossed_soft && self.status.pressure == Pressure::Normal)
                .then_some(self.finish())
        })
    }

    #[cfg(test)]
    fn alert(&mut self, now: Instant, alert: Pressure, idle: bool) -> Option<usize> {
        self.alert = alert;
        self.update(now, alert == Pressure::Warning, idle)
    }

    fn update(&mut self, now: Instant, warning: bool, idle: bool) -> Option<usize> {
        fn sustained(since: &mut Option<Instant>, ok: bool, now: Instant) -> bool {
            if !ok {
                *since = None;
                return false;
            }
            now.duration_since(*since.get_or_insert(now)) >= RECOVERY
        }
        let critical = self.critical();
        let state = &mut self.status;
        let recover = sustained(
            &mut self.below_critical,
            self.alert != Pressure::Critical && state.rss_bytes.is_some_and(|n| n < self.recover),
            now,
        );
        let normal = sustained(
            &mut self.below_warning,
            self.alert == Pressure::Normal && state.rss_bytes.is_some_and(|n| n < self.normal),
            now,
        );
        if critical {
            if state.pressure != Pressure::Critical {
                state.pressure = Pressure::Critical;
                return Some(0);
            }
            state.compile_paused = true;
        } else if normal {
            state.pressure = Pressure::Normal;
            state.compile_paused = false;
        } else if (state.pressure == Pressure::Critical && recover)
            || (state.pressure == Pressure::Normal && warning)
        {
            state.pressure = Pressure::Warning;
            state.compile_paused = false;
            return idle.then_some(1);
        }
        None
    }
}

pub(super) enum Event {
    Open,
    Close,
    Finished,
    Sample,
    Evict,
    #[cfg(test)]
    Alert(Pressure),
    Retire(Arc<Published>),
    Overlay {
        snapshot: Option<Arc<PreviewSnapshot>>,
        diagnostics: Arc<[DiagnosticItem]>,
    },
    World(Arc<dyn FrozenWorld>),
    Project(Arc<Project>),
    Release(Box<dyn Send>),
}

pub(super) fn maintain(runtime: Arc<Runtime>, events: Receiver<Event>) {
    let mut sys = System::new();
    let total = sys.as_mut().map_or(0, |sys| {
        sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        sys.total_memory()
    });
    let mut policy = Policy::for_ram(total);
    let mut retired = Retired::default();
    let mut projects = 0usize;
    let mut closing = false;
    let mut next = None;
    loop {
        // Only outstanding Arc leases need a retirement sweep. Sweeping
        // alone never triggers RSS sampling or comemo eviction.
        let sweep = (!retired.is_empty()).then(|| Instant::now() + Duration::from_millis(100));
        let event = match next.into_iter().chain(sweep).min() {
            Some(deadline) => events.recv_deadline(deadline).ok(),
            None => events.recv().ok(),
        };
        let now = Instant::now();
        let idle = !runtime.busy();
        let mut age = None;
        let previous_pressure = policy.status.pressure;
        let opened = matches!(event, Some(Event::Open));
        let finished = matches!(event, Some(Event::Finished));
        let sample = matches!(
            event,
            Some(Event::Open | Event::Finished | Event::Sample | Event::Evict)
        ) || next.is_some_and(|deadline| now >= deadline);
        match event {
            Some(Event::Open) => {
                projects += 1;
                closing = false;
            }
            Some(Event::Close) => {
                projects -= 1;
                closing = projects == 0;
            }
            Some(Event::Evict) => age = Some(runtime.take_evict_age()),
            Some(Event::Finished | Event::Sample) => {}
            #[cfg(test)]
            Some(Event::Alert(alert)) => {
                age = policy.alert(now, alert, idle);
                next = policy.next_check(now);
            }
            Some(Event::Retire(p)) => retired.publication(&p),
            Some(Event::Overlay {
                snapshot,
                diagnostics,
            }) => {
                if let Some(snapshot) = &snapshot {
                    retired.snapshot(snapshot);
                }
                retired.diagnostics(&diagnostics);
            }
            Some(Event::World(world)) => retired.world(&world),
            Some(Event::Project(project)) => retired.project(&project),
            Some(Event::Release(data)) => drop(data),
            None => {}
        }
        if projects == 0 {
            next = None;
        } else if sample {
            let rss = sys.as_mut().ok().and_then(|sys| {
                let rss = sample_rss(sys, CHILD_PID.load(Ordering::Relaxed));
                sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
                policy.status.available_bytes = sys.available_memory();
                rss
            });
            let transition = policy.sample(now, rss, idle);
            next = policy.next_check(now);
            age = age.into_iter().chain(transition).min();
        }
        if finished || age.is_some() {
            let limit = policy.finish();
            age = Some(age.unwrap_or(limit).min(limit));
        }
        // Admission and UI state must be visible before potentially costly drops.
        runtime.update_memory(policy.status);
        // A new project or a completed compile can replenish the cache
        // even when the pressure level has not changed.
        if opened || finished || previous_pressure != policy.status.pressure {
            match policy.status.pressure {
                Pressure::Normal => {}
                // Keep room for two maximum-size (8 MiB) assets per project.
                Pressure::Warning => runtime.trim_binary_assets(16 << 20),
                Pressure::Critical => runtime.trim_binary_assets(0),
            }
        }
        retired.sweep();
        if closing && retired.typst_drained() {
            closing = false;
            age = Some(0);
        }
        if let Some(age) = age {
            let start = Instant::now();
            typst::comemo::evict(age);
            policy.status.last_eviction = Some((age, start.elapsed()));
            runtime.memory.lock().last_eviction = policy.status.last_eviction;
            tracing::debug!(age,elapsed=?start.elapsed(),"Typst cache eviction");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const GIB: u64 = 1 << 30;

    #[test]
    fn adaptive_budget_caps_half_available_ram_without_raising_user_limits() {
        for (configured, available, expected) in [
            (2048, 0, 192),
            (128, 256 << 20, 128),
            (2048, (1025 << 20) - 1, 512),
            (2048, 8 * GIB, 2048),
            (0, 32 * GIB, 0),
            (2048, u64::MAX, 2048),
        ] {
            assert_eq!(adaptive_preview_budget_mib(configured, available), expected);
        }
    }

    #[test]
    fn rss_tracks_only_the_registered_child_and_self() {
        use std::{
            io::{Read, Write},
            process::{Command, Stdio},
        };
        const CHILD: &str = "TYPEDITOR_RSS_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            std::io::stderr().write_all(b"1").unwrap();
            std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
            return;
        }
        let mut sys = System::new().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        // Wait for the child to fault in its executable before measuring RSS.
        let mut ready = [0];
        child
            .stderr
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(&ready, b"1");
        let own = Pid::from_u32(std::process::id());
        let server = Pid::from_u32(child.id());
        let measure =
            |sys: &mut System| sample_rss(sys, CHILD_PID.load(Ordering::Relaxed)).unwrap();
        register_child_pid(Some(child.id()));
        let combined = measure(&mut sys);
        let server_bytes = sys.process(server).unwrap().memory();
        assert!(server_bytes > 0);
        assert_eq!(combined, sys.process(own).unwrap().memory() + server_bytes);
        assert_eq!(sys.processes().len(), 2);
        register_child_pid(None);
        assert!(child.wait().unwrap().success());
        assert_eq!(measure(&mut sys), sys.process(own).unwrap().memory());
        assert_eq!(sys.processes().len(), 1);
        register_child_pid(Some(std::process::id()));
        assert_eq!(measure(&mut sys), sys.process(own).unwrap().memory());
    }

    #[test]
    fn stable_pressure_needs_no_periodic_samples() {
        let mut p = Policy::for_ram(8 * GIB);
        let t = Instant::now();
        p.sample(t, Some(p.soft), true);
        assert_eq!(p.next_check(t), None);
        p.sample(t, Some(p.warning), true);
        assert!(p.next_check(t).is_some());
        p.sample(t, Some(p.warning), true);
        assert_eq!(p.next_check(t), None);
        p.sample(t, Some(p.critical), true);
        assert!(p.next_check(t).is_some());
        p.sample(t, Some(p.critical), true);
        assert_eq!(p.next_check(t), None);
        p.sample(t, Some(p.normal - 1), true);
        assert_eq!(p.next_check(t), Some(t + RECOVERY));
        p.sample(t + RECOVERY, Some(p.normal - 1), true);
        assert_eq!(p.next_check(t + RECOVERY), None);
    }

    #[test]
    fn soft_watermark_only_trims_caches() {
        for (ram, soft) in [
            (0, 320 << 20),
            (8, 8 * GIB / 12),
            (16, 768 << 20),
            (32, 768 << 20),
        ] {
            let mut policy = Policy::for_ram(ram * GIB);
            let t = Instant::now();
            assert_eq!(policy.sample(t, Some(soft - 1), true), None);
            assert_eq!(policy.finish(), 10);
            assert_eq!(policy.sample(t, Some(soft), true), Some(2));
            assert_eq!(policy.sample(t, Some(soft), true), None);
            assert_eq!(policy.finish(), 2);
            assert_eq!(policy.status.pressure, Pressure::Normal);
            assert!(policy.status.allow_thumbnails());
            assert!(!policy.status.compile_paused);
            assert_eq!(policy.status.preview_budget(GIB), GIB);
            policy.sample(t, Some(soft - 1), true);
            assert_eq!(policy.finish(), 10);
        }
    }
    #[test]
    fn ram_thresholds_scale_between_floor_and_cap() {
        for (ram, warning, critical) in [
            (0, 1280 << 20, 1792 << 20),
            (8, 8 * GIB / 6, 2 * GIB),
            (16, 16 * GIB / 6, 4 * GIB),
            (32, 3 * GIB, 4608 << 20),
            (64, 3 * GIB, 4608 << 20),
            (256, 3 * GIB, 4608 << 20),
        ] {
            let p = Policy::for_ram(ram * GIB);
            assert_eq!((p.warning, p.critical), (warning, critical));
            assert_eq!((p.normal, p.recover), (warning * 17 / 20, critical * 5 / 6));
        }
    }

    #[test]
    fn scaled_pressure_recovers_only_below_each_watermark() {
        let mut p = Policy::for_ram(64 * GIB);
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        p.sample(t, Some(2 * GIB), true);
        p.sample(at(1), Some(2 * GIB), true);
        assert_eq!(p.status.pressure, Pressure::Normal);
        assert_eq!(p.sample(at(2), Some(4 * GIB), true), None);
        assert_eq!(p.sample(at(3), Some(4 * GIB), true), Some(1));
        assert_eq!(p.sample(at(4), Some(6 * GIB), true), Some(0));
        p.sample(at(5), Some(6 * GIB), true);
        p.sample(at(6), Some(p.recover), true);
        p.sample(at(16), Some(p.recover), true);
        assert!(p.status.compile_paused);
        p.sample(at(17), Some(p.recover - 1), true);
        assert_eq!(p.sample(at(27), Some(p.recover - 1), true), Some(1));
        assert!(!p.status.compile_paused);
        p.sample(at(28), Some(p.normal), true);
        p.sample(at(38), Some(p.normal), true);
        assert_eq!(p.status.pressure, Pressure::Warning);
        p.sample(at(39), Some(p.normal - 1), true);
        p.sample(at(49), Some(p.normal - 1), true);
        assert_eq!(p.status.pressure, Pressure::Normal);
    }

    #[test]
    fn memory_hysteresis_and_once_per_transition() {
        let mut p = Policy::for_ram(8 * GIB);
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        assert_eq!(p.finish(), 10);
        assert_eq!(p.sample(t, Some(p.warning), true), Some(2));
        assert_eq!(p.sample(at(1), Some(p.warning), true), Some(1));
        assert_eq!(p.finish(), 1);
        assert_eq!(p.status.preview_budget(256 << 20), 192 << 20);
        assert_eq!(p.sample(at(2), Some(3 * GIB), false), Some(0));
        assert!(!p.status.compile_paused);
        assert_eq!(p.sample(at(3), Some(3 * GIB), true), None);
        assert!(p.status.compile_paused);
        assert!(!p.status.allow_export());
        assert_eq!(p.finish(), 0);
        p.sample(at(4), Some(p.warning), true);
        p.sample(at(13), Some(p.warning), true);
        assert!(p.status.compile_paused);
        assert_eq!(p.sample(at(14), Some(p.warning), true), Some(1));
        assert!(!p.status.compile_paused);
        p.sample(at(15), Some(GIB), true);
        p.alert(at(22), Pressure::Warning, true);
        p.alert(at(23), Pressure::Normal, true);
        p.sample(at(32), Some(GIB), true);
        assert_eq!(p.finish(), 1);
        p.sample(at(33), Some(GIB), true);
        assert_eq!(p.status.pressure, Pressure::Normal);
        assert_eq!(p.finish(), 2);
        assert_eq!(p.alert(at(34), Pressure::Critical, true), Some(0));
    }
}
