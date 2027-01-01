use super::*;
use crate::contracts::{FrameStage, ReplayAction, ReplayDriver, ReplayEvent};
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, bounded};

/// Connected to one real window. Platform presentation and atlas events are
/// intentionally absent until GPUI can identify the frame they belong to.
pub struct WindowReplay {
    actions: Sender<(u64, ReplayAction)>,
    wake: async_channel::Sender<()>,
    events: Receiver<ReplayEvent>,
    perf: Arc<ArcSwap<PerfSnapshot>>,
}
impl ReplayDriver for WindowReplay {
    fn dispatch(&mut self, id: u64, action: ReplayAction) {
        if let Err(e) = self.actions.try_send((id, action)) {
            tracing::warn!(id, "{e}")
        } else {
            let _ = self.wake.try_send(());
        }
    }
    fn drain_events(&mut self, sink: &mut dyn FnMut(ReplayEvent)) {
        for event in self.events.try_iter() {
            sink(event)
        }
    }
    fn performance(&self) -> Arc<PerfSnapshot> {
        self.perf.load_full()
    }
}
type Channel<T> = (Sender<T>, Receiver<T>);
pub(super) struct Port {
    start: Instant,
    input: Channel<(u64, ReplayAction)>,
    wake: (async_channel::Sender<()>, async_channel::Receiver<()>),
    events: Channel<ReplayEvent>,
    perf: Arc<ArcSwap<PerfSnapshot>>,
    pub running: Option<BuildId>,
    current: Option<u64>,
    revision: Option<FileRev>,
    epoch: Option<ViewEpoch>,
    started: bool,
    editing: bool,
}
impl Port {
    pub fn new(start: Instant) -> Self {
        Self {
            start,
            input: bounded(1024),
            wake: async_channel::bounded(1),
            events: bounded(8192),
            perf: Arc::new(ArcSwap::from_pointee(PerfSnapshot::default())),
            running: None,
            current: None,
            revision: None,
            epoch: None,
            started: false,
            editing: false,
        }
    }
    pub fn active(&self) -> bool {
        self.running.is_some() || !self.input.1.is_empty()
    }
    pub fn wakeups(&self) -> async_channel::Receiver<()> {
        self.wake.1.clone()
    }
    pub fn driver(&self) -> WindowReplay {
        WindowReplay {
            actions: self.input.0.clone(),
            wake: self.wake.0.clone(),
            events: self.events.1.clone(),
            perf: self.perf.clone(),
        }
    }
    pub fn update_perf(&self, perf: &PerfSnapshot) {
        if Arc::strong_count(&self.perf) > 1 {
            self.perf.store(Arc::new(perf.clone()))
        }
    }
    pub fn committed(&mut self, build: BuildId, rev: FileRev) {
        if !self.editing {
            return;
        }
        self.editing = false;
        self.revision = Some(rev);
        self.running = Some(build);
        self.stage(FrameStage::EditCommitted, Some(build));
    }
    pub fn stage(&mut self, stage: FrameStage, build: Option<BuildId>) {
        let Some(id) = self.current else { return };
        if matches!(
            stage,
            FrameStage::CompileStarted | FrameStage::CompileFinished
        ) && (self.running.is_none() || self.running != build)
        {
            return;
        }
        if matches!(stage, FrameStage::CompileStarted) && std::mem::replace(&mut self.started, true)
        {
            return;
        }
        let _ = self.events.0.try_send(ReplayEvent {
            timestamp_ns: self.start.elapsed().as_nanos() as u64,
            input_id: id,
            stage,
            file_rev: self.revision,
            build_id: build,
            view_epoch: self.epoch,
        });
        if matches!(stage, FrameStage::CompileFinished | FrameStage::Cancelled) {
            self.current = None;
            self.running = None
        }
    }
}
impl Workbench {
    pub(super) fn replay_step(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.session.loading {
            return;
        }
        let Ok((id, action)) = self.activity.replay.input.1.try_recv() else {
            return;
        };
        if self.activity.replay.running.is_some() {
            self.activity
                .replay
                .stage(FrameStage::Cancelled, self.activity.replay.running)
        }
        self.activity.replay.current = Some(id);
        self.activity.replay.revision = self.active().map(|t| t.view.read(cx).revision());
        #[cfg(feature = "desktop")]
        {
            self.activity.replay.epoch = self
                .session
                .canvas
                .as_ref()
                .map(|v| v.read(cx).view_epoch());
        }
        self.activity.replay.started = false;
        self.activity.replay.editing = matches!(
            action,
            ReplayAction::Input(_) | ReplayAction::Undo | ReplayAction::Redo
        );
        self.activity.replay.stage(
            FrameStage::Input,
            self.session.project.as_ref().map(|p| p.wanted),
        );
        match action {
            ReplayAction::Intent(intent) => self.intent(intent, w, cx),
            ReplayAction::Preview(cmd) => self.preview(cmd, cx),
            ReplayAction::Input(text) => self.intent(AppIntent::InsertText(text), w, cx),
            ReplayAction::Save => self.command(K::Save, w, cx),
            ReplayAction::Undo | ReplayAction::Redo => {
                if let Some(v) = self.editor() {
                    let focus = v.focus_handle(cx);
                    if matches!(action, ReplayAction::Undo) {
                        focus.dispatch_action(&gpui_component::input::Undo, w, cx)
                    } else {
                        focus.dispatch_action(&gpui_component::input::Redo, w, cx)
                    }
                }
            }
            ReplayAction::Scroll { dx_px, dy_px } => {
                let bounds = content_bounds(w);
                let position =
                    bounds.origin + point(bounds.size.width * 0.85, bounds.size.height * 0.5);
                let event = ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(-dx_px as f32), px(-dy_px as f32))),
                    ..Default::default()
                };
                w.defer(cx, move |w, cx| {
                    w.dispatch_event(PlatformInput::Scroll(event), cx);
                })
            }
        }
        cx.notify()
    }
}
