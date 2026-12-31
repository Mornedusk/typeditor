//! Global cache maintenance and process memory feedback.
use super::{Project, Published, process::Runtime, retire::Retired};
use crate::contracts::FrozenWorld;
use crossbeam_channel::Receiver;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use sysinfo::{MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const GIB: u64 = 1 << 30;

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
        let warning_bytes = (total / 8).clamp(2 * GIB, 4 * GIB);
        let critical_bytes = (total / 6).clamp(3 * GIB, 6 * GIB);
        Self {
            soft: (total / 12).clamp(384 << 20, 768 << 20),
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

    fn finish(&self) -> Option<usize> {
        match self.status.pressure {
            Pressure::Normal if self.status.rss_bytes.is_some_and(|n| n >= self.soft) => Some(1),
            Pressure::Normal => Some(2),
            Pressure::Warning => Some(1),
            Pressure::Critical => None,
        }
    }

    fn sample(&mut self, now: Instant, rss: Option<u64>, idle: bool) -> Option<usize> {
        let crossed_soft = rss.is_some_and(|n| n >= self.soft)
            && self.status.rss_bytes.is_none_or(|n| n < self.soft);
        self.status.rss_bytes = rss;
        let high = rss.is_some_and(|n| n >= self.warning);
        let warning = self.alert == Pressure::Warning || (high && self.above);
        self.above = high;
        self.update(now, warning, idle).or_else(|| {
            (idle && crossed_soft && self.status.pressure == Pressure::Normal).then_some(1)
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
            now.duration_since(*since.get_or_insert(now)) >= Duration::from_secs(10)
        }
        let state = &mut self.status;
        let critical =
            self.alert == Pressure::Critical || state.rss_bytes.is_some_and(|n| n >= self.critical);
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
    Evict,
    #[cfg(test)]
    Alert(Pressure),
    Retire(Arc<Published>),
    World(Arc<dyn FrozenWorld>),
    Project(Arc<Project>),
    Release(Box<dyn Send>),
}

pub(super) fn maintain(runtime: Arc<Runtime>, events: Receiver<Event>) {
    let pid = Pid::from_u32(std::process::id());
    let mut sys = System::new();
    let total = sys.as_mut().map_or(0, |sys| {
        sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        sys.total_memory()
    });
    let mut policy = Policy::for_ram(total);
    let mut retired = Retired::default();
    let mut projects = 0usize;
    let mut closing = false;
    let mut next = Instant::now();
    loop {
        // Arc drops do not wake us. Continue reaping late leases even after
        // the last Compiler is gone, independently of the RSS sample clock.
        let event = if !retired.is_empty() {
            let sweep = Instant::now() + Duration::from_millis(100);
            events
                .recv_deadline(if projects == 0 {
                    sweep
                } else {
                    next.min(sweep)
                })
                .ok()
        } else if projects == 0 {
            events.recv().ok()
        } else {
            events.recv_deadline(next).ok()
        };
        let now = Instant::now();
        let idle = !runtime.busy();
        let mut age = None;
        let finished = matches!(event, Some(Event::Finished));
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
            Some(Event::Finished) => {}
            #[cfg(test)]
            Some(Event::Alert(alert)) => age = policy.alert(now, alert, idle),
            Some(Event::Retire(p)) => retired.publication(&p),
            Some(Event::World(world)) => retired.world(&world),
            Some(Event::Project(project)) => retired.project(&project),
            Some(Event::Release(data)) => drop(data),
            None => {}
        }
        if now >= next && projects > 0 {
            next = now + Duration::from_secs(1);
            let rss = sys.as_mut().ok().and_then(|sys| {
                let count = sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[pid]),
                    true,
                    ProcessRefreshKind::nothing().with_memory(),
                );
                sys.process(pid).filter(|_| count > 0).map(|p| p.memory())
            });
            let transition = policy.sample(now, rss, idle);
            age = age.into_iter().chain(transition).min();
        }
        if finished {
            age = age.into_iter().chain(policy.finish()).min();
        }
        // Admission and UI state must be visible before potentially costly drops.
        runtime.update_memory(policy.status);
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
    #[test]
    fn soft_watermark_only_trims_caches() {
        for (ram, soft) in [(0, 384 << 20), (8, 8 * GIB / 12), (64, 768 << 20)] {
            let mut policy = Policy::for_ram(ram * GIB);
            let t = Instant::now();
            assert_eq!(policy.sample(t, Some(soft - 1), true), None);
            assert_eq!(policy.finish(), Some(2));
            assert_eq!(policy.sample(t, Some(soft), true), Some(1));
            assert_eq!(policy.sample(t, Some(soft), true), None);
            assert_eq!(policy.finish(), Some(1));
            assert_eq!(policy.status.pressure, Pressure::Normal);
            assert!(policy.status.allow_thumbnails());
            assert!(!policy.status.compile_paused);
            assert_eq!(policy.status.preview_budget(GIB), GIB);
            policy.sample(t, Some(soft - 1), true);
            assert_eq!(policy.finish(), Some(2));
        }
    }
    #[test]
    fn ram_thresholds_scale_between_floor_and_cap() {
        for (ram, warning, critical) in [
            (0, 2 * GIB, 3 * GIB),
            (8, 2 * GIB, 3 * GIB),
            (16, 2 * GIB, 3 * GIB),
            (24, 3 * GIB, 4 * GIB),
            (32, 4 * GIB, 32 * GIB / 6),
            (64, 4 * GIB, 6 * GIB),
            (256, 4 * GIB, 6 * GIB),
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
        p.sample(t, Some(3 * GIB), true);
        p.sample(at(1), Some(3 * GIB), true);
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
        assert_eq!(p.finish(), Some(2));
        assert_eq!(p.sample(t, Some(2 * GIB), true), Some(1));
        assert_eq!(p.sample(at(1), Some(2 * GIB), true), Some(1));
        assert_eq!(p.finish(), Some(1));
        assert_eq!(p.status.preview_budget(256 << 20), 192 << 20);
        assert_eq!(p.sample(at(2), Some(3 * GIB), false), Some(0));
        assert!(!p.status.compile_paused);
        assert_eq!(p.sample(at(3), Some(3 * GIB), true), None);
        assert!(p.status.compile_paused);
        assert!(!p.status.allow_export());
        assert_eq!(p.finish(), None);
        p.sample(at(4), Some(2 * GIB), true);
        p.sample(at(13), Some(2 * GIB), true);
        assert!(p.status.compile_paused);
        assert_eq!(p.sample(at(14), Some(2 * GIB), true), Some(1));
        assert!(!p.status.compile_paused);
        p.sample(at(15), Some(GIB), true);
        p.alert(at(22), Pressure::Warning, true);
        p.alert(at(23), Pressure::Normal, true);
        p.sample(at(32), Some(GIB), true);
        assert_eq!(p.finish(), Some(1));
        p.sample(at(33), Some(GIB), true);
        assert_eq!(p.status.pressure, Pressure::Normal);
        assert_eq!(p.finish(), Some(1));
        assert_eq!(p.alert(at(34), Pressure::Critical, true), Some(0));
    }
}
