//! Motion in logical pixels and milliseconds. Supply elapsed time to tracks
//! or sample transitions with timestamps from a monotonic frame clock.

use std::f32::consts::TAU;
use std::time::Instant;

/// Maximum wall time since the last target change for a finite transition.
pub const MAX_WALL_DEADLINE_MS: f32 = 180.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionKind {
    Micro,
    Popover,
    Modal,
    Panel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionPhase {
    Enter,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionCurve {
    EaseOutCubic,
    EaseOutQuart,
    EaseOutExpo,
}

impl MotionCurve {
    pub fn sample(self, t: f32) -> f32 {
        if t.is_nan() || t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        match self {
            Self::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
            Self::EaseOutQuart => 1.0 - (1.0 - t).powi(4),
            // Divide by the value at t = 1 to avoid a final jump of 2^-10.
            Self::EaseOutExpo => (1.0 - 2.0_f32.powf(-10.0 * t)) / (1.0 - 1.0 / 1024.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionSpec {
    pub duration_ms: u16,
    /// Magnitude only. The surface determines the axis and direction.
    pub offset_px: f32,
    pub curve: MotionCurve,
}

impl MotionSpec {
    pub const INSTANT: Self = Self::new(0, 0.0, MotionCurve::EaseOutCubic);

    const fn new(duration_ms: u16, offset_px: f32, curve: MotionCurve) -> Self {
        Self {
            duration_ms,
            offset_px,
            curve,
        }
    }

    pub const fn is_instant(self) -> bool {
        self.duration_ms == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionTokens {
    micro: MotionSpec,
    popover_enter: MotionSpec,
    popover_exit: MotionSpec,
    modal_enter: MotionSpec,
    modal_exit: MotionSpec,
    panel_enter: MotionSpec,
    panel_exit: MotionSpec,
    ambient_period_ms: u16,
}

impl MotionTokens {
    pub const fn standard() -> Self {
        use MotionCurve::*;
        Self {
            micro: MotionSpec::new(90, 0.0, EaseOutCubic),
            popover_enter: MotionSpec::new(115, 4.0, EaseOutExpo),
            popover_exit: MotionSpec::new(80, 4.0, EaseOutExpo),
            modal_enter: MotionSpec::new(140, 8.0, EaseOutExpo),
            modal_exit: MotionSpec::new(95, 8.0, EaseOutExpo),
            panel_enter: MotionSpec::new(155, 14.0, EaseOutQuart),
            panel_exit: MotionSpec::new(120, 14.0, EaseOutExpo),
            ambient_period_ms: 1350,
        }
    }

    pub const fn resolve(&self, kind: MotionKind, phase: MotionPhase, reduced: bool) -> MotionSpec {
        use MotionKind::*;
        use MotionPhase::*;
        if reduced {
            return MotionSpec::INSTANT;
        }
        match (kind, phase) {
            (Micro, _) => self.micro,
            (Popover, Enter) => self.popover_enter,
            (Popover, Exit) => self.popover_exit,
            (Modal, Enter) => self.modal_enter,
            (Modal, Exit) => self.modal_exit,
            (Panel, Enter) => self.panel_enter,
            (Panel, Exit) => self.panel_exit,
        }
    }

    pub const fn ambient_period_ms(&self, reduced: bool) -> u16 {
        if reduced { 0 } else { self.ambient_period_ms }
    }
}

fn frame_ms(dt_ms: f32) -> f32 {
    if dt_ms.is_nan() {
        0.0
    } else {
        dt_ms.clamp(0.0, 32.0)
    }
}

/// A single finite scalar, such as opacity or a panel's position in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionTrack {
    start: f32,
    value: f32,
    target: f32,
    elapsed_ms: f32,
    duration_ms: f32,
    curve: MotionCurve,
}

impl MotionTrack {
    pub const fn settled(value: f32) -> Self {
        Self {
            start: value,
            value,
            target: value,
            elapsed_ms: 0.0,
            duration_ms: 0.0,
            curve: MotionCurve::EaseOutCubic,
        }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn is_active(&self) -> bool {
        self.duration_ms > 0.0
    }

    pub fn snap(&mut self, value: f32) {
        *self = Self::settled(value);
    }

    pub fn retarget(&mut self, target: f32, spec: MotionSpec) {
        const EPSILON: f32 = 1e-4;
        let distance = (target - self.value).abs();
        if !spec.is_instant() && self.is_active() && (self.target - target).abs() <= EPSILON {
            return;
        }
        if spec.is_instant() || distance <= EPSILON {
            self.snap(target);
            return;
        }

        let mut duration_ms = f32::from(spec.duration_ms);
        if self.is_active() && (self.target > self.value) != (target > self.value) {
            // Use the two destinations as the full span, even after multiple
            // reversals. A track can represent arbitrary units, not just 0..1.
            duration_ms *= distance / (target - self.target).abs();
        }
        self.start = self.value;
        self.target = target;
        self.curve = spec.curve;
        self.duration_ms = duration_ms;
        self.elapsed_ms = 0.0;
    }

    /// Advances by at most 32 ms. Returns true through the completion frame.
    /// Use `is_active` to decide whether to schedule another frame.
    pub fn advance(&mut self, dt_ms: f32) -> bool {
        self.advance_with_deadline(dt_ms, 0.0)
    }

    /// As in [Self::advance], but finish on the first frame at or after the
    /// wall deadline. Supply unclamped, monotonic time since the target last
    /// changed, including stalls. Repeating the same target keeps its deadline.
    pub fn advance_with_deadline(&mut self, dt_ms: f32, wall_elapsed_ms: f32) -> bool {
        if !self.is_active() {
            return false;
        }
        self.elapsed_ms += frame_ms(dt_ms);
        // Easing can round to the target before the duration has elapsed.
        if self.elapsed_ms >= self.duration_ms || wall_elapsed_ms >= MAX_WALL_DEADLINE_MS {
            self.snap(self.target);
        } else {
            let t = self.curve.sample(self.elapsed_ms / self.duration_ms);
            self.value = self.start + (self.target - self.start) * t;
        }
        true
    }
}

/// An open/close transition sampled from the caller's monotonic frame clock.
pub struct MotionTransition {
    track: MotionTrack,
    times: Option<(Instant, Instant)>,
    offset: f32,
}

impl Default for MotionTransition {
    fn default() -> Self {
        Self {
            track: MotionTrack::settled(0.0),
            times: None,
            offset: 0.0,
        }
    }
}

impl MotionTransition {
    /// Updates the value and offset. Returns true if another frame is needed.
    pub fn sample(&mut self, now: Instant, reduced: bool, kind: MotionKind, open: bool) -> bool {
        let phase = if open {
            MotionPhase::Enter
        } else {
            MotionPhase::Exit
        };
        let spec = MotionTokens::standard().resolve(kind, phase, reduced);
        let target = f32::from(open);
        if self.track.target() != target {
            self.times = None;
        }
        self.track.retarget(target, spec);
        if self.track.is_active() {
            let (start, last) = self.times.get_or_insert((now, now));
            let elapsed_ms = |time| now.saturating_duration_since(time).as_secs_f32() * 1000.0;
            self.track
                .advance_with_deadline(elapsed_ms(*last), elapsed_ms(*start));
            *last = now;
        }
        if !self.track.is_active() {
            self.times = None;
        }
        self.offset = (1.0 - self.value()) * spec.offset_px;
        self.is_active()
    }

    /// Returns the current openness, from 0 (closed) to 1 (open).
    pub fn value(&self) -> f32 {
        self.track.value()
    }

    /// Returns the current offset magnitude in logical pixels.
    pub fn offset(&self) -> f32 {
        self.offset
    }

    pub fn is_active(&self) -> bool {
        self.track.is_active()
    }
}

/// One repeating phase drives all decorations for a busy indicator.
/// Repeated starts preserve phase. Stopping restores static, legible text.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct CycleTrack {
    phase: f32,
    active: bool,
}

impl CycleTrack {
    pub fn start(&mut self) {
        self.active = true;
    }

    pub fn stop(&mut self) {
        *self = Self::default();
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn phase(&self) -> f32 {
        self.phase
    }

    /// A zero period disables scheduling until the caller starts a new cycle.
    pub fn advance(&mut self, dt_ms: f32, period_ms: u16) -> bool {
        if !self.active || period_ms == 0 {
            self.stop();
            return false;
        }
        self.phase = (self.phase + frame_ms(dt_ms) / f32::from(period_ms)).fract();
        true
    }

    fn wave(self, delay: f32) -> f32 {
        0.5 + 0.5 * ((self.phase - delay) * TAU).cos()
    }

    pub fn pulse(self) -> f32 {
        0.35 + 0.65 * self.wave(0.0)
    }

    pub fn staggered_dot(self, index: usize, count: usize) -> f32 {
        if !self.active || count == 0 {
            return 1.0;
        }
        let delay = (index % count) as f32 * 0.22;
        0.30 + 0.70 * self.wave(delay)
    }

    /// Highlight weight at a normalized text position. Move the entire band
    /// off each edge so wrapping the phase never flashes the first glyph.
    pub fn shimmer_band(self, pos_0_to_1: f32) -> f32 {
        if !self.active {
            return 0.0;
        }
        const RADIUS: f32 = 0.2;
        let center = self.phase * (1.0 + 2.0 * RADIUS) - RADIUS;
        let d = (pos_0_to_1.clamp(0.0, 1.0) - center) / RADIUS;
        (1.0 - d * d).max(0.0).powi(3)
    }
}

#[cfg(test)]
mod tests {
    use super::{MotionCurve::*, MotionKind::*, MotionPhase::*, *};
    use std::time::Duration;

    const TOKENS: MotionTokens = MotionTokens::standard();
    const MICRO: MotionSpec = TOKENS.resolve(Micro, Enter, false);
    const FRAME_MS: f32 = 4.167;

    #[test]
    fn curves_clamp_and_rise_strictly_across_frame_samples() {
        for curve in [EaseOutCubic, EaseOutQuart, EaseOutExpo] {
            assert_eq!(curve.sample(-1.0), 0.0);
            assert_eq!(curve.sample(0.0), 0.0);
            assert_eq!(curve.sample(1.0), 1.0);
            assert_eq!(curve.sample(2.0), 1.0);
            let mut last = 0.0;
            for step in 1..=64 {
                let next = curve.sample(step as f32 / 64.0);
                assert!(next > last && next <= 1.0, "{curve:?} at step {step}");
                last = next;
            }
        }
        assert_eq!(EaseOutCubic.sample(0.5), 0.875);
        assert_eq!(EaseOutQuart.sample(0.5), 0.9375);
        assert!(EaseOutExpo.sample(0.35) > 0.70);
        assert!((EaseOutExpo.sample(0.5) - 32.0 / 33.0).abs() < 1e-6);
    }

    #[test]
    fn standard_specs_and_reduced_motion_cover_both_phases() {
        for (kind, phase, ms, offset, curve) in [
            (Micro, Enter, 90, 0.0, EaseOutCubic),
            (Micro, Exit, 90, 0.0, EaseOutCubic),
            (Popover, Enter, 115, 4.0, EaseOutExpo),
            (Popover, Exit, 80, 4.0, EaseOutExpo),
            (Modal, Enter, 140, 8.0, EaseOutExpo),
            (Modal, Exit, 95, 8.0, EaseOutExpo),
            (Panel, Enter, 155, 14.0, EaseOutQuart),
            (Panel, Exit, 120, 14.0, EaseOutExpo),
        ] {
            let spec = TOKENS.resolve(kind, phase, false);
            assert_eq!(
                (spec.duration_ms, spec.offset_px, spec.curve),
                (ms, offset, curve)
            );
            assert_eq!(TOKENS.resolve(kind, phase, true), MotionSpec::INSTANT);
        }
        assert_eq!(TOKENS.ambient_period_ms(false), 1350);
        assert_eq!(TOKENS.ambient_period_ms(true), 0);
    }

    #[test]
    fn pixel_reversal_keeps_position_and_scales_the_exit_duration() {
        let mut track = MotionTrack::settled(100.0);
        track.retarget(300.0, MICRO);
        track.advance(18.0);
        let before = track.value();
        track.retarget(100.0, TOKENS.resolve(Popover, Exit, false));
        assert_eq!(track.value(), before);
        assert_eq!(track.target(), 100.0);
        // 48.8% of the full span takes 39.04 ms of the 80 ms exit.
        track.advance(20.0);
        assert!(track.value() < before && track.value() > 100.0);
        track.advance(18.0);
        assert!(track.is_active());
        assert!(track.advance(2.0));
        assert_eq!(track.value(), 100.0);
        assert!(!track.is_active());
        assert!(!track.advance(FRAME_MS));
    }

    #[test]
    fn repeated_reversals_use_the_full_span_without_compounding_duration() {
        let mut track = MotionTrack::settled(0.0);
        track.retarget(1.0, MICRO);
        track.advance(18.0);
        track.retarget(0.0, MICRO);
        track.advance(FRAME_MS);
        let before = track.value();
        track.retarget(1.0, MICRO);
        assert_eq!(track.value(), before);
        assert_eq!(track.duration_ms, (1.0 - before) * 90.0);
    }

    #[test]
    fn retargeting_does_not_restart_but_reduced_motion_and_snap_stop_immediately() {
        let mut track = MotionTrack::settled(0.0);
        track.retarget(1.0, MICRO);
        track.advance(15.0);
        let running = track;
        track.retarget(1.0 + 0.00005, MICRO);
        assert_eq!(track, running);
        track.retarget(1.0, MotionSpec::INSTANT);
        assert_eq!(track, MotionTrack::settled(1.0));
        track.retarget(0.0, MICRO);
        track.advance(10.0);
        track.snap(0.25);
        assert!(!track.is_active());
        assert!(!track.advance(32.0));
        assert_eq!(track.value(), 0.25);
        track.retarget(0.25005, MICRO);
        assert_eq!(track, MotionTrack::settled(0.25005));
    }

    #[test]
    fn hitch_is_limited_and_invalid_deltas_cannot_corrupt_progress() {
        let mut track = MotionTrack::settled(0.0);
        track.retarget(1.0, MICRO);
        for dt in [-1.0, 0.0, f32::NAN] {
            assert!(track.advance(dt));
            assert_eq!(track.value(), 0.0);
        }
        assert!(track.advance(500.0));
        assert_eq!(track.value(), EaseOutCubic.sample(32.0 / 90.0));
        assert!(track.is_active());
    }

    #[test]
    fn standard_transitions_finish_on_the_first_refresh_at_or_after_duration() {
        for hz in [60, 120, 144, 240] {
            let dt_ms = 1000.0 / hz as f32;
            for kind in [Micro, Popover, Modal, Panel] {
                let mut track = MotionTrack::settled(0.0);
                for (phase, target) in [(Enter, 1.0), (Exit, 0.0)] {
                    let spec = TOKENS.resolve(kind, phase, false);
                    let frames = (u32::from(spec.duration_ms) * hz).div_ceil(1000);
                    track.retarget(target, spec);
                    for frame in 1..=frames {
                        let before = track.value();
                        assert!(track.advance(dt_ms));
                        assert!((0.0..=1.0).contains(&track.value()));
                        assert!((track.value() - target).abs() <= (before - target).abs());
                        assert_eq!(
                            track.is_active(),
                            frame < frames,
                            "{kind:?} {phase:?} at {hz} Hz, frame {frame}/{frames}"
                        );
                    }
                    assert_eq!(track.value(), target);
                    assert!(!track.advance(dt_ms));
                }
            }
        }
    }

    #[test]
    fn wall_deadline_caps_stalls_without_bypassing_the_short_frame_limit() {
        let mut track = MotionTrack::settled(0.0);
        let spec = TOKENS.resolve(Panel, Enter, false);
        track.retarget(1.0, spec);
        assert!(track.advance_with_deadline(100.0, 100.0));
        assert_eq!(track.value(), EaseOutQuart.sample(32.0 / 155.0));
        assert!(track.advance_with_deadline(79.0, 179.0));
        assert!(track.is_active());
        assert!(track.advance_with_deadline(1.0, 180.0));
        assert_eq!(track, MotionTrack::settled(1.0));
        assert!(!track.advance_with_deadline(FRAME_MS, 185.0));

        track.retarget(0.0, TOKENS.resolve(Panel, Exit, false));
        assert!(track.advance_with_deadline(500.0, 500.0));
        assert_eq!(track, MotionTrack::settled(0.0));
    }

    #[test]
    fn transition_samples_elapsed_time_and_stops_at_both_targets() {
        let mut transition = MotionTransition::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let enter = TOKENS.resolve(Popover, Enter, false);
        let exit = TOKENS.resolve(Popover, Exit, false);

        assert_eq!((transition.value(), transition.offset()), (0.0, 0.0));
        assert!(!transition.is_active());
        assert!(!transition.sample(at(0), false, Popover, false));
        assert_eq!(transition.offset(), exit.offset_px);

        assert!(transition.sample(at(25), false, Popover, true));
        assert!(transition.is_active());
        assert_eq!(
            (transition.value(), transition.offset()),
            (0.0, enter.offset_px)
        );
        assert!(transition.sample(at(50), false, Popover, true));
        let expected = enter.curve.sample(25.0 / f32::from(enter.duration_ms));
        assert!((transition.value() - expected).abs() < 1e-6);
        assert_eq!(
            transition.offset(),
            (1.0 - transition.value()) * enter.offset_px
        );
        for ms in [75, 100, 125] {
            assert!(transition.sample(at(ms), false, Popover, true));
        }
        assert!(!transition.sample(at(150), false, Popover, true));
        assert_eq!((transition.value(), transition.offset()), (1.0, 0.0));
        assert!(!transition.is_active());
        assert!(!transition.sample(at(175), false, Popover, true));

        assert!(transition.sample(at(200), false, Popover, false));
        assert_eq!((transition.value(), transition.offset()), (1.0, 0.0));
        for ms in [221, 242, 263] {
            assert!(transition.sample(at(ms), false, Popover, false));
        }
        assert!((0.0..1.0).contains(&transition.value()));
        assert_eq!(
            transition.offset(),
            (1.0 - transition.value()) * exit.offset_px
        );
        assert!(!transition.sample(at(284), false, Popover, false));
        assert_eq!(
            (transition.value(), transition.offset()),
            (0.0, exit.offset_px)
        );
        assert!(!transition.is_active());
        assert!(!transition.sample(at(305), false, Popover, false));
    }

    #[test]
    fn transition_reversal_preserves_value_and_restarts_the_wall_deadline() {
        let mut transition = MotionTransition::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let enter = TOKENS.resolve(Panel, Enter, false);

        assert!(transition.sample(at(0), false, Panel, true));
        assert!(transition.sample(at(170), false, Panel, true));
        let before = transition.value();
        assert_eq!(
            before,
            enter.curve.sample(32.0 / f32::from(enter.duration_ms))
        );
        assert!(transition.sample(at(170), false, Panel, false));
        assert_eq!(transition.value(), before);

        assert!(transition.sample(at(180), false, Panel, false));
        assert!(transition.value() > 0.0 && transition.value() < before);
        assert!(transition.sample(at(349), false, Panel, false));
        assert!(!transition.sample(at(350), false, Panel, false));
        assert_eq!(transition.value(), 0.0);
    }

    #[test]
    fn transition_finishes_on_the_first_frame_after_a_stall() {
        let mut transition = MotionTransition::default();
        let start = Instant::now();

        assert!(transition.sample(start, false, Panel, true));
        assert!(!transition.sample(start + Duration::from_millis(500), false, Panel, true));
        assert_eq!((transition.value(), transition.offset()), (1.0, 0.0));
        assert!(!transition.is_active());
    }

    #[test]
    fn transition_snaps_an_active_target_when_reduced_motion_is_enabled() {
        let mut transition = MotionTransition::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);

        assert!(transition.sample(at(0), false, Modal, true));
        assert!(transition.sample(at(16), false, Modal, true));
        assert!(transition.offset() > 0.0);
        assert!(!transition.sample(at(16), true, Modal, true));
        assert_eq!((transition.value(), transition.offset()), (1.0, 0.0));
        assert!(!transition.is_active());
        assert!(!transition.sample(at(32), true, Modal, false));
        assert_eq!((transition.value(), transition.offset()), (0.0, 0.0));
        assert!(!transition.sample(at(48), true, Modal, false));
    }

    #[test]
    fn cycles_wrap_clamp_and_stop_for_reduced_motion() {
        let mut cycle = CycleTrack::default();
        assert!(!cycle.advance(FRAME_MS, 64));
        cycle.start();
        let samples = |c: CycleTrack| (c.pulse(), c.staggered_dot(0, 3), c.shimmer_band(0.5));
        let initial = samples(cycle);
        assert!(cycle.advance(500.0, 64));
        let midpoint = samples(cycle);
        assert_eq!(midpoint, (0.35, 0.30, 1.0));
        cycle.start();
        assert_eq!(samples(cycle), midpoint);
        assert!(cycle.advance(32.0, 64));
        assert_eq!(samples(cycle), initial);
        assert!(cycle.advance(25.0, 10));
        assert_eq!(samples(cycle), midpoint);
        assert!(!cycle.advance(FRAME_MS, TOKENS.ambient_period_ms(true)));
        assert_eq!(samples(cycle), (1.0, 1.0, 0.0));
        assert!(!cycle.is_active());
        assert!(!cycle.advance(FRAME_MS, 64));
        cycle.start();
        cycle.advance(FRAME_MS, 64);
        cycle.stop();
        assert_eq!(cycle, CycleTrack::default());
        assert!(!cycle.advance(FRAME_MS, 64));
    }

    #[test]
    fn staggered_peaks_follow_dot_order_and_stay_in_range() {
        let mut cycle = CycleTrack::default();
        cycle.start();
        assert_eq!(cycle.staggered_dot(0, 0), 1.0);
        assert_eq!(cycle.pulse(), 1.0);
        for step in 0..100 {
            cycle.phase = step as f32 / 100.0;
            for (i, peak) in [0, 22, 44].into_iter().enumerate() {
                let opacity = cycle.staggered_dot(i, 3);
                assert!((0.30..=1.0).contains(&opacity));
                assert_eq!(opacity == 1.0, step == peak);
                assert_eq!(opacity == 0.30, step == peak + 50);
            }
        }
        cycle.phase = 0.5;
        assert_eq!(cycle.pulse(), 0.35);
    }

    #[test]
    fn shimmer_sweeps_left_to_right_and_vanishes_at_wrap() {
        let mut cycle = CycleTrack::default();
        cycle.start();
        for pos in [0.0, 0.5, 1.0] {
            assert_eq!(cycle.shimmer_band(pos), 0.0);
        }
        cycle.advance(10.0, 70);
        assert!(cycle.shimmer_band(0.0) > cycle.shimmer_band(0.1));
        cycle.advance(25.0, 70);
        assert_eq!(cycle.shimmer_band(0.5), 1.0);
        assert!(cycle.shimmer_band(0.4) > cycle.shimmer_band(0.3));
        cycle.advance(25.0, 70);
        assert!(cycle.shimmer_band(1.0) > cycle.shimmer_band(0.9));
        cycle.stop();
        assert_eq!(cycle.shimmer_band(0.5), 0.0);
    }
}
