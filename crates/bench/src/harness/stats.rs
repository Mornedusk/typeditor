use crate::contracts::{MeasurementSource, MetricSummary};
use serde::Serialize;
use std::{collections::BTreeMap, sync::mpsc, thread, time::Duration};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Debug, thiserror::Error)]
#[error("{0} timed out")]
struct Timeout(String);

#[derive(Default)]
struct Series {
    values: Vec<f64>,
    missing: u64,
    timeouts: u64,
}

#[derive(Default)]
pub(super) struct Timings(BTreeMap<String, Series>);

impl Timings {
    pub fn measure<T>(
        &mut self,
        name: &str,
        run: impl FnOnce() -> super::Result<T>,
    ) -> super::Result<T> {
        let start = std::time::Instant::now();
        let result = run();
        match &result {
            Ok(_) => self.record(name, start.elapsed().as_secs_f64() * 1000.),
            Err(e)
                if e.downcast_ref::<crossbeam_channel::RecvTimeoutError>()
                    == Some(&crossbeam_channel::RecvTimeoutError::Timeout) =>
            {
                self.timeout(name);
                return Err(Timeout(name.into()).into());
            }
            Err(e) if e.is::<Timeout>() => self.timeout(name),
            Err(_) => {}
        }
        result
    }

    pub fn plan(&mut self, name: &str, count: u64) {
        self.0.entry(name.to_owned()).or_default().missing += count;
    }

    pub fn record(&mut self, name: &str, ms: f64) {
        let series = self.0.entry(name.to_owned()).or_default();
        if ms.is_finite() && ms >= 0. {
            series.values.push(ms);
            series.missing = series.missing.saturating_sub(1);
        }
    }

    pub fn timeout(&mut self, name: &str) {
        let series = self.0.entry(name.to_owned()).or_default();
        series.timeouts += 1;
        series.missing = series.missing.saturating_sub(1);
    }

    pub fn finish(self) -> BTreeMap<String, MetricSummary> {
        self.0
            .into_iter()
            .map(|(k, mut s)| {
                s.values.sort_unstable_by(f64::total_cmp);
                let metric = MetricSummary {
                    source: MeasurementSource::Internal,
                    samples: s.values.len() as u64,
                    missing: s.missing,
                    timeouts: s.timeouts,
                    p50_ms: percentile(&s.values, 50),
                    p99_ms: percentile(&s.values, 99),
                    max_ms: s.values.last().copied(),
                };
                (k, metric)
            })
            .collect()
    }
}

// Nearest rank. Missing and timed out operations never become zero-duration samples.
fn percentile<T: Copy>(sorted: &[T], pct: usize) -> Option<T> {
    let rank = (sorted.len() * pct).div_ceil(100);
    sorted.get(rank.checked_sub(1)?).copied()
}

#[derive(Serialize)]
pub(super) struct Memory {
    source: MeasurementSource,
    samples: usize,
    missing: u64,
    p50_bytes: Option<u64>,
    p99_bytes: Option<u64>,
    peak_bytes: Option<u64>,
}

/// Include startup and shutdown readings for sub-second runs.
pub(super) fn sample_rss<T>(run: impl FnOnce() -> T) -> (T, Memory) {
    thread::scope(|scope| {
        let (stop, receive) = mpsc::channel::<()>();
        let sampler = scope.spawn(move || {
            let pid = Pid::from_u32(std::process::id());
            let mut sys = System::new();
            let mut values = Vec::new();
            let mut missing = 0;
            let mut sample = || {
                let Ok(sys) = &mut sys else {
                    missing += 1;
                    return;
                };
                let refreshed = sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[pid]),
                    true,
                    ProcessRefreshKind::nothing().with_memory(),
                );
                if let Some(process) = sys.process(pid).filter(|_| refreshed > 0) {
                    values.push(process.memory());
                } else {
                    missing += 1;
                }
            };
            sample();
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                receive.recv_timeout(Duration::from_secs(1))
            {
                sample();
            }
            sample();
            values.sort_unstable();
            Memory {
                source: MeasurementSource::Process,
                samples: values.len(),
                missing,
                p50_bytes: percentile(&values, 50),
                p99_bytes: percentile(&values, 99),
                peak_bytes: values.last().copied(),
            }
        });
        let output = run();
        drop(stop);
        (
            output,
            sampler
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_and_disjoint_failure_counts() {
        let mut timings = Timings::default();
        timings.plan("edit", 103);
        timings.plan("export", 1);
        for i in (0..100).rev() {
            timings.record("edit", i as f64);
        }
        timings.record("edit", f64::NAN);
        let timeout = timings.measure::<()>("edit", || {
            Err(crossbeam_channel::RecvTimeoutError::Timeout.into())
        });
        assert!(timeout.is_err());
        let summary = timings.finish();
        let edit = &summary["edit"];
        assert_eq!((edit.samples, edit.missing, edit.timeouts), (100, 2, 1));
        assert_eq!(
            (edit.p50_ms, edit.p99_ms, edit.max_ms),
            (Some(49.), Some(98.), Some(99.))
        );
        assert_eq!(summary["export"].p99_ms, None);
        assert_eq!(summary["export"].missing, 1);
        assert_eq!(percentile(&[0.0], 99), Some(0.0));
    }
}
