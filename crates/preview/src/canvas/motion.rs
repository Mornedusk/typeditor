//! Independent target clocks sampled together from GPUI's monotonic frame clock.
use super::Instant;
use typeditor_theme::contracts::{MotionKind, MotionPhase, MotionTokens, MotionTrack};

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub now: Instant,
    pub reduced: bool,
}

pub(super) struct Transition {
    track: MotionTrack,
    times: Option<(Instant, Instant)>,
    offset: f32,
}

impl Default for Transition {
    fn default() -> Self {
        Self {
            track: MotionTrack::settled(0.),
            times: None,
            offset: 0.,
        }
    }
}

impl Transition {
    /// Returns whether the next frame is needed, excluding the terminal frame.
    pub fn sample(&mut self, frame: Frame, kind: MotionKind, open: bool) -> bool {
        let phase = if open {
            MotionPhase::Enter
        } else {
            MotionPhase::Exit
        };
        let spec = MotionTokens::standard().resolve(kind, phase, frame.reduced);
        let target = f32::from(open);
        if self.track.target() != target {
            self.times = None;
        }
        self.track.retarget(target, spec);
        if self.track.is_active() {
            let (start, last) = self.times.get_or_insert((frame.now, frame.now));
            let elapsed = |t| frame.now.saturating_duration_since(t).as_secs_f32() * 1000.;
            self.track
                .advance_with_deadline(elapsed(*last), elapsed(*start));
            *last = frame.now;
        }
        if !self.track.is_active() {
            self.times = None;
        }
        self.offset = (1. - self.value()) * spec.offset_px;
        self.track.is_active()
    }

    pub fn value(&self) -> f32 {
        self.track.value()
    }

    pub fn offset(&self) -> f32 {
        self.offset
    }
}
