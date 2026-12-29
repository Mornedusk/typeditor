//! Global cache maintenance and process memory feedback.
use super::{Project, Published, process::Runtime, retire::Retired};
use crate::contracts::FrozenWorld;
use crossbeam_channel::Receiver;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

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

#[derive(Default)]
struct Policy {
    status: MemoryStatus,
    alert: Pressure,
    above: bool,
    below_critical: Option<Instant>,
    below_warning: Option<Instant>,
}

impl Policy {
    fn finish(&self) -> Option<usize> {
        match self.status.pressure {
            Pressure::Normal => Some(5),
            Pressure::Warning => Some(2),
            Pressure::Critical => None,
        }
    }

    fn sample(&mut self, now: Instant, rss: Option<u64>, idle: bool) -> Option<usize> {
        self.status.rss_bytes = rss;
        let high = rss.is_some_and(|n| n >= 2 * GIB);
        let warning = self.alert == Pressure::Warning || (high && self.above);
        self.above = high;
        self.update(now, warning, idle)
    }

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
            self.alert == Pressure::Critical || state.rss_bytes.is_some_and(|n| n >= 3 * GIB);
        let recover = sustained(
            &mut self.below_critical,
            self.alert != Pressure::Critical && state.rss_bytes.is_some_and(|n| n < 5 * GIB / 2),
            now,
        );
        let normal = sustained(
            &mut self.below_warning,
            self.alert == Pressure::Normal
                && state
                    .rss_bytes
                    .is_some_and(|n| n.saturating_mul(10) < 17 * GIB),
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
            return idle.then_some(2);
        }
        None
    }
}

pub(super) enum Event {
    Open,
    Close,
    Finished,
    Alert(Pressure),
    Retire(Arc<Published>),
    World(Arc<dyn FrozenWorld>),
    Project(Arc<Project>),
    Release(Box<dyn Send>),
}

pub(super) fn maintain(runtime: Arc<Runtime>, events: Receiver<Event>) {
    let pid = Pid::from_u32(std::process::id());
    let mut sys = System::new();
    let mut policy = Policy::default();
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
        match event {
            Some(Event::Open) => {
                projects += 1;
                closing = false;
            }
            Some(Event::Close) => {
                projects -= 1;
                closing = projects == 0;
            }
            Some(Event::Finished) => age = policy.finish(),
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
            age = if age == Some(0) {
                age
            } else {
                transition.or_else(|| age.and_then(|_| policy.finish()))
            };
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
            tracing::debug!(age,elapsed=?start.elapsed(),"Typst cache eviction");
        }
        let paused = policy.status.compile_paused;
        let was_paused =
            std::mem::replace(&mut *runtime.memory.lock(), policy.status).compile_paused;
        if was_paused != paused {
            runtime.wake()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn memory_hysteresis_and_once_per_transition() {
        let mut p = Policy::default();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        assert_eq!(p.finish(), Some(5));
        assert_eq!(p.sample(t, Some(2 * GIB), true), None);
        assert_eq!(p.sample(at(1), Some(2 * GIB), true), Some(2));
        assert_eq!(p.finish(), Some(2));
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
        assert_eq!(p.sample(at(14), Some(2 * GIB), true), Some(2));
        assert!(!p.status.compile_paused);
        p.sample(at(15), Some(GIB), true);
        p.alert(at(22), Pressure::Warning, true);
        p.alert(at(23), Pressure::Normal, true);
        p.sample(at(32), Some(GIB), true);
        assert_eq!(p.finish(), Some(2));
        p.sample(at(33), Some(GIB), true);
        assert_eq!(p.finish(), Some(5));
        assert_eq!(p.alert(at(34), Pressure::Critical, true), Some(0));
    }
}
