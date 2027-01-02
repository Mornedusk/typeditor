use super::*;
use std::sync::Weak;

#[derive(Clone)]
pub(super) struct Pause<T> {
    started: async_channel::Sender<T>,
    resume: async_channel::Receiver<()>,
}

pub(super) struct Gate<T> {
    pub(super) started: async_channel::Receiver<T>,
    pub(super) resume: async_channel::Sender<()>,
}

impl<T> Gate<T> {
    pub(super) fn new() -> (Self, Pause<T>) {
        let (started, events) = async_channel::bounded(1);
        let (resume, wait) = async_channel::bounded(1);
        (
            Self {
                started: events,
                resume,
            },
            Pause {
                started,
                resume: wait,
            },
        )
    }
}

impl<T> Pause<T> {
    pub(super) async fn pause(&self, event: T) {
        if self.started.send(event).await.is_ok() {
            match self.resume.recv().await {
                Ok(()) | Err(async_channel::RecvError) => {}
            }
        }
    }
}

pub(super) struct Probe {
    pub(super) host: Option<Pause<ProcessQuery>>,
    pub(super) gpu: Pause<Weak<()>>,
}

impl gpui::Global for Probe {}

#[::core::prelude::v1::test]
fn gpu_flight_leaves_host_polling_independent_through_close_and_reopen() {
    use crate::shell::tests::{WORKFLOW, project_window};

    let _guard = WORKFLOW.lock();
    let (_temp, app, mut v, shell) = project_window("= Heading");
    let (host, host_pause) = Gate::new();
    let (gpu, gpu_pause) = Gate::new();
    let opened = v.executor().now();
    v.update(|_, cx| {
        cx.set_global(Probe {
            host: Some(host_pause),
            gpu: gpu_pause,
        });
        shell.update(cx, |s, cx| {
            s.overlay.hud = true;
            cx.notify();
        });
    });
    v.run_until_parked();
    let first_gpu = gpu
        .started
        .try_recv()
        .expect("GPU worker reached native call");
    let first_host = host
        .started
        .try_recv()
        .expect("host sampled while GPU waits");
    let first_hud = v.update(|_, cx| shell.read(cx).activity.hud.clone().unwrap().downgrade());

    // Change the query during publication of the real first host sample.
    v.update(|_, cx| shell.update(cx, |s, _| s.live.generation += 1));
    host.resume.try_send(()).unwrap();
    v.run_until_parked();
    let retry = host.started.try_recv().expect("retry before the next tick");
    assert_eq!(retry.generation, first_host.generation + 1);
    let host_lifetime = v.update(|_, cx| {
        let hud = first_hud.upgrade().unwrap();
        let hud = hud.read(cx);
        let sample = &hud.details.resources;
        let (used, total) = sample.memory.expect("RAM published before query retry");
        assert!(used > 0 && used <= total);
        assert_eq!(sample.cpu, None);
        assert!(sample.processes.iter().any(|p| {
            p.kind == ProcessKind::App
                && p.pid == std::process::id()
                && p.rss > 0
                && p.cpu.is_none()
        }));
        hud.sampler_lifetime.clone().unwrap()
    });
    // Time spent sampling consumes part of the host polling interval.
    let spent_sampling = REFRESH / 2;
    v.executor().advance_clock(spent_sampling);
    host.resume.try_send(()).unwrap();
    v.run_until_parked();
    v.executor()
        .advance_clock(REFRESH.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL) - spent_sampling);
    v.run_until_parked();
    assert_eq!(
        host.started.try_recv().unwrap().generation,
        retry.generation
    );
    host.resume.try_send(()).unwrap();
    v.run_until_parked();
    v.update(|_, cx| {
        let hud = first_hud.upgrade().unwrap();
        let hud = hud.read(cx);
        assert!(hud.details.resources.cpu.is_some());
        assert!(
            hud.details
                .resources
                .processes
                .iter()
                .any(|p| p.kind == ProcessKind::App && p.cpu.is_some())
        );
        assert!(host_lifetime.ptr_eq(hud.sampler_lifetime.as_ref().unwrap()));
    });
    assert!(v.executor().now().duration_since(opened) < Duration::from_millis(300));
    assert_eq!(
        gpu.started.try_recv().unwrap_err(),
        async_channel::TryRecvError::Empty
    );

    // Keep the GPU request blocked across a full 2.5-second discovery delay.
    while v.executor().now().duration_since(opened) < Duration::from_millis(2500) {
        v.executor().advance_clock(REFRESH);
        v.run_until_parked();
        assert_eq!(
            host.started.try_recv().unwrap().generation,
            retry.generation
        );
        host.resume.try_send(()).unwrap();
        v.run_until_parked();
        assert!(host.started.is_empty());
        assert!(gpu.started.is_empty());
    }

    // Disable and reenable details while the GPU worker is still in flight.
    for enabled in [false, true] {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.settings.hud_details = enabled;
                cx.notify();
            })
        });
        v.run_until_parked();
    }
    assert_eq!(
        gpu.started.try_recv().unwrap_err(),
        async_channel::TryRecvError::Empty
    );

    // Close the entity, then reopen it before releasing the old GPU worker.
    let close = v.debug_bounds("close-hud").unwrap();
    v.simulate_click(close.center(), Default::default());
    v.run_until_parked();
    assert!(first_hud.upgrade().is_none());
    assert!(host_lifetime.upgrade().is_none());
    assert!(first_gpu.upgrade().is_some());
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.overlay.hud = true;
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(host.started.try_recv().is_ok(), "reopened host sampled");
    assert_eq!(
        gpu.started.try_recv().unwrap_err(),
        async_channel::TryRecvError::Empty
    );
    let sentinel = GpuSample {
        usage: Some(-1.),
        dedicated: None,
    };
    v.update(|_, cx| {
        shell
            .read(cx)
            .activity
            .hud
            .clone()
            .unwrap()
            .update(cx, |hud, _| {
                assert_eq!(hud.details.resources.gpu, GpuSample::default());
                hud.details.resources.gpu = sentinel;
            });
    });
    gpu.resume.try_send(()).unwrap();
    v.run_until_parked();
    let reopened_gpu = gpu
        .started
        .try_recv()
        .expect("reopened GPU started after cleanup");
    assert!(first_gpu.upgrade().is_none());
    assert!(reopened_gpu.upgrade().is_some());
    v.update(|_, cx| {
        let hud = shell.read(cx).activity.hud.as_ref().unwrap().read(cx);
        assert_eq!(hud.details.resources.gpu, sentinel);
    });

    // Leave the reopened host paused. GPU must publish with no clock advance.
    gpu.resume.try_send(()).unwrap();
    v.run_until_parked();
    v.update(|_, cx| {
        let hud = shell.read(cx).activity.hud.as_ref().unwrap().read(cx);
        assert_ne!(hud.details.resources.gpu, sentinel);
        assert!(hud.details.resources.memory.is_none());
    });
    let close = v.debug_bounds("close-hud").unwrap();
    v.simulate_click(close.center(), Default::default());
    // Release the host probe so the abandoned test-only wait can settle.
    host.resume.try_send(()).unwrap();
    v.run_until_parked();
    assert!(reopened_gpu.upgrade().is_none());
    app.quit();
}
