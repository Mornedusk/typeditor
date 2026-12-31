//! Status items on the bottom edge of the frame.
use super::*;
use typeditor_theme::tokens::FOCUS_CLEARANCE;

const HIT_HEIGHT: f32 = 24.;
const FACE_HEIGHT: f32 = METRICS.status_bar_height - 2. * FOCUS_CLEARANCE;

const GROUP_GAP: f32 = 12.;

fn diagnostic_icons(theme: Theme) -> [u32; 2] {
    let palette = theme.mode().surfaces();
    [palette.crimson, palette.amber]
}

pub(super) fn diagnostic_colors(theme: Theme, errors: usize, warnings: usize) -> [u32; 2] {
    let [error, warning] = diagnostic_icons(theme);
    [(errors, error), (warnings, warning)].map(|(count, ink)| {
        if count == 0 {
            theme.ui().text_secondary
        } else {
            ink
        }
    })
}

fn diagnostic_count(count: usize, color: u32) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_color(rgb(color))
        .when(count > 0, |d| d.font_weight(FontWeight::BOLD))
        .child(count.to_string())
}

/// Compiler state belongs to the glyph and tooltip. Only frame samples
/// carry a budget color, even while the compiler is running or paused.
fn latency_readout(
    theme: Theme,
    live: Option<f64>,
    last_build: Option<f64>,
) -> Option<(String, u32)> {
    let Some(ms) = live else {
        return last_build.map(|ms| (format!("{ms:.0} ms"), theme.ui().text_secondary));
    };
    let palette = theme.mode().surfaces();
    let ink = if ms <= perf_hud::UI_BUDGET_MS {
        palette.emerald
    } else if ms <= 8.3 {
        palette.amber
    } else {
        palette.crimson
    };
    let precision = usize::from(ms < 10.);
    Some((format!("{ms:.precision$} ms"), ink))
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn status_accents_keep_zero_counts_quiet_and_latency_readable() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        let p = mode.surfaces();
        let neutral = theme.ui().text_secondary;
        assert_eq!(diagnostic_icons(theme), [p.crimson, p.amber]);
        assert_eq!(diagnostic_colors(theme, 0, 0), [neutral; 2]);
        assert_eq!(diagnostic_colors(theme, 1, 0), [p.crimson, neutral]);
        assert_eq!(diagnostic_colors(theme, 0, 2), [neutral, p.amber]);
        for (ms, caption, color) in [
            (0., "0.0 ms", p.emerald),
            (1.2, "1.2 ms", p.emerald),
            (3.5, "3.5 ms", p.emerald),
            (3.501, "3.5 ms", p.amber),
            (8.3, "8.3 ms", p.amber),
            (8.301, "8.3 ms", p.crimson),
            (10., "10 ms", p.crimson),
            (12.3, "12 ms", p.crimson),
        ] {
            assert_eq!(
                latency_readout(theme, Some(ms), Some(147.)),
                Some((caption.into(), color))
            );
            for bg in [theme.ui().bg_window, theme.ui().bg_sidebar] {
                assert!(super::tests::contrast(color, bg) >= 4.5);
            }
        }
        assert_eq!(
            latency_readout(theme, None, Some(147.)),
            Some(("147 ms".into(), neutral))
        );
        assert_eq!(latency_readout(theme, None, None), None);
        assert_eq!(
            latency_readout(theme, Some(1.2), None),
            Some(("1.2 ms".into(), p.emerald))
        );
    }
}

const SUCCESS_DURATION: Duration = Duration::from_millis(1200);
type Publication = (BuildId, u64);

/// Refresh can publish again for the same build. Keep the last sequence
/// consumed even after cancellation, so an old check never flashes twice.
#[derive(Default)]
pub(super) struct CompileFeedback {
    seen: Option<Publication>,
    expiry: Option<Task<()>>,
}

impl CompileFeedback {
    pub(super) fn cancel(&mut self) {
        self.expiry = None;
    }

    fn observe(&mut self, state: CompileState, cx: &mut Cx) {
        let CompileState::Success(event, _) = state else {
            self.cancel();
            return;
        };
        if self.seen == Some(event) {
            return;
        }
        self.seen = Some(event);
        let timer = cx.background_executor().timer(SUCCESS_DURATION);
        self.expiry = Some(cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |shell, cx| {
                let feedback = &mut shell.session.drawer.feedback;
                if feedback.seen == Some(event) {
                    feedback.cancel();
                    cx.notify();
                }
            });
        }));
    }
}

#[derive(Clone, Copy)]
pub(super) enum CompileState {
    Paused,
    Deferred,
    Busy,
    Waiting,
    Failure,
    Success(Publication, f64),
}

impl CompileState {
    fn resolve(p: &Project, paused: bool) -> Self {
        if paused {
            return Self::Paused;
        }
        if p.deferred {
            return Self::Deferred;
        }
        let status = p.compiler.status();
        if status.running.is_some() || status.pending.is_some() {
            return Self::Busy;
        }
        match p.current() {
            None => Self::Waiting,
            Some(b) if b.outcome == CompileOutcome::Failure => Self::Failure,
            Some(b) => Self::Success((b.id, b.sequence), b.compile_ms),
        }
    }

    fn icon(self, theme: Theme, feedback: &CompileFeedback) -> (&'static str, u32) {
        let ui = theme.ui();
        match self {
            Self::Paused => ("memory", ui.diagnostic_warning),
            Self::Failure => ("error", ui.diagnostic_error),
            Self::Success(event, _)
                if feedback.seen == Some(event) && feedback.expiry.is_some() =>
            {
                ("check", ui.diagnostic_success)
            }
            Self::Success(..) => ("check", ui.text_secondary),
            _ => ("compiler", ui.text_secondary),
        }
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn compile_success_expires_once_and_never_replays_on_redraw_or_cancellation() {
    let _lane = super::tests::WORKFLOW.lock();
    let (_temp, app, mut v, shell) = super::tests::project_window("= Intro");
    let check = |v: &mut gpui::VisualTestContext, active| {
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            let p = s.session.project.as_ref().expect("project");
            let (caption, state) = s.compile_badge(p);
            assert!(caption.ends_with(" ms"));
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let theme = Theme::new(mode);
                let feedback = &s.session.drawer.feedback;
                assert_eq!(
                    state.icon(theme, feedback),
                    (
                        "check",
                        if active {
                            theme.ui().diagnostic_success
                        } else {
                            theme.ui().text_secondary
                        }
                    )
                );
                assert_eq!(
                    CompileState::Busy.icon(theme, feedback),
                    ("compiler", theme.ui().text_secondary)
                );
                assert_eq!(
                    CompileState::Failure.icon(theme, feedback),
                    ("error", theme.ui().diagnostic_error)
                );
                assert_eq!(
                    CompileState::Paused.icon(theme, feedback),
                    ("memory", theme.ui().diagnostic_warning)
                );
            }
        });
    };
    check(&mut v, true);
    v.executor().advance_clock(Duration::from_millis(1199));
    v.update(|_, cx| shell.update(cx, |_, cx| cx.notify()));
    check(&mut v, true);
    v.executor().advance_clock(Duration::from_millis(1));
    check(&mut v, false);
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let feedback = &mut s.session.drawer.feedback;
            let (id, sequence) = feedback.seen.expect("consumed success");
            let next = CompileState::Success((id, sequence + 1), 0.);
            feedback.observe(next, cx);
            assert!(feedback.expiry.is_some());
            feedback.observe(CompileState::Busy, cx);
            assert!(feedback.expiry.is_none());
            feedback.observe(next, cx);
            assert!(feedback.expiry.is_none());
            feedback.observe(CompileState::Success((id, sequence + 2), 1.), cx);
            assert!(feedback.expiry.is_some());
            feedback.observe(CompileState::Failure, cx);
            assert!(feedback.expiry.is_none());
        })
    });
    app.quit();
}

fn status_group(id: &'static str) -> Div {
    row()
        .debug_selector(move || id.into())
        .min_w_0()
        .whitespace_nowrap()
        .gap(px(GROUP_GAP))
}

impl Workbench {
    pub(super) fn zoom(&self, cx: &App) -> Option<usize> {
        #[cfg(feature = "desktop")]
        if let Some(v) = &self.session.canvas {
            return Some((v.read(cx).viewport().zoom * 100.).round() as usize);
        }
        let _ = cx;
        None
    }
    pub(super) fn cursor(&self, cx: &App) -> Option<(usize, usize)> {
        let v = self.active()?.view.read(cx);
        navigation::coordinates(&v.snapshot(), v.selection().head_utf8)
    }
    pub(super) fn compile_badge(&self, p: &Project) -> (String, CompileState) {
        let state = CompileState::resolve(p, self.activity.memory.compile_paused);
        let caption = match state {
            CompileState::Paused => self.t(K::MemoryPaused),
            CompileState::Deferred => self.t(K::CompileDeferred),
            CompileState::Busy => self.t(K::Compiling),
            CompileState::Waiting => self.t(K::WaitingForBuild),
            CompileState::Failure => p
                .current()
                .and_then(|b| self.session.drawer.counts(b))
                .map_or_else(
                    || self.t(K::CompileFailed),
                    |(errors, _)| self.tr.fmt_errors(errors),
                ),
            CompileState::Success(_, ms) => format!("{ms:.0} ms"),
        };
        (caption, state)
    }

    pub(super) fn published_counts(&self, p: &Project) -> Option<(usize, usize)> {
        let latest = p.latest.as_ref()?;
        let drawer = &self.session.drawer;
        // The drawer deduplicates diagnostics off-thread. Keep the previous
        // publication visible during both edit debounce and that handoff.
        let (build, _) = drawer.publication?;
        (build.project_epoch == latest.id.project_epoch)
            .then_some((drawer.problems.errors, drawer.problems.warnings))
    }

    /// Keep pointer and keyboard activation on the full hit target. Only the
    /// centered face owns the focus stroke. No ancestor clips its halo.
    fn status_control(
        &self,
        key: K,
        label: String,
        face: Div,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let id = ("status", key as usize);
        let handle = w
            .use_keyed_state(id, cx, |_, cx| cx.focus_handle().tab_stop(true))
            .read(cx)
            .clone();
        let focused = handle.is_focused(w) && w.last_input_was_keyboard();
        let selected = key == K::Performance && self.overlay.hud;
        let hover = self.theme.hover_surface(self.ui().bg_window);
        row()
            .id(id)
            .track_focus(&handle)
            .tab_index(0)
            .role(Role::Button)
            .aria_label(label)
            .cursor_pointer()
            .min_w(px(HIT_HEIGHT))
            .h(px(HIT_HEIGHT))
            .justify_center()
            .rounded(px(ROW_RADIUS))
            .when(!selected, |d| d.hover(move |d| d.bg(rgb(hover))))
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation()
            })
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                if key == K::Export {
                    s.show(Modal::Export, w, cx)
                } else {
                    s.command(key, w, cx)
                }
            }))
            .child(
                face.debug_selector(move || format!("status-face-{key:?}"))
                    .min_w_0()
                    .h(px(FACE_HEIGHT))
                    .px_1()
                    .rounded(px(ROW_RADIUS))
                    .border(px(METRICS.focus_ring_width))
                    .border_color(transparent_black())
                    .when(selected, |d| d.bg(rgb(self.theme.selected_bg())))
                    .when(focused, |d| focus_ring(d, self.theme.mode())),
            )
    }

    fn status_button(&self, key: K, label: String, w: &mut Window, cx: &mut Cx) -> Stateful<Div> {
        let face = row().child(div().min_w_0().truncate().child(label.clone()));
        self.status_control(key, label, face, w, cx)
    }

    fn build_status(&self, p: &Project, w: &mut Window, cx: &mut Cx) -> Div {
        let mut group = row()
            .debug_selector(|| "status-build".into())
            .gap(px(FOCUS_CLEARANCE))
            .min_w_0();
        if let Some((errors, warnings)) = self.published_counts(p) {
            let [error_icon, warning_icon] = diagnostic_icons(self.theme);
            let [error, warning] = diagnostic_colors(self.theme, errors, warnings);
            let counts = row()
                .gap_1()
                .child(chrome::icon("error", 14., error_icon))
                .child(diagnostic_count(errors, error))
                .child(chrome::icon("warning", 14., warning_icon))
                .child(diagnostic_count(warnings, warning));
            let label = self.t(K::DrawerProblems);
            group = group.child(
                self.status_control(K::DrawerProblems, label.clone(), counts, w, cx)
                    .debug_selector(|| "status-problems".into())
                    .icon_hint(label)
                    .aria_toggled(self.drawer_tab_active(K::DrawerProblems).into()),
            );
        }
        if let Some(progress) = self.export_caption() {
            group = group.child(
                self.status_button(K::Export, progress, w, cx)
                    .debug_selector(|| "export-status".into())
                    .max_w(px(150.)),
            )
        }
        group
    }

    fn editor_status(&self, width: f32, w: &mut Window, cx: &mut Cx) -> Option<Div> {
        if width < 500. {
            return None;
        }
        let tab = self.active()?;
        let (l, c) = self.cursor(cx)?;
        let position = self
            .t(K::CursorPosition)
            .replace("{line}", &(l + 1).to_string())
            .replace("{col}", &(c + 1).to_string());
        let mut group =
            status_group("status-editor").child(self.status_button(K::GoToLine, position, w, cx));
        if width > 1180. {
            let mode = match tab.view.read(cx).selection().mode {
                SyntaxMode::Markup => K::Markup,
                SyntaxMode::Math => K::Math,
                SyntaxMode::Code => K::Code,
            };
            group = group.child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("UTF-8 · {}", self.t(mode))),
            );
        }
        Some(group)
    }

    fn formatter_status(&self, width: f32, w: &mut Window, cx: &mut Cx) -> Option<Div> {
        if width <= 1180. || self.active().is_none() {
            return None;
        }
        let format = if self.settings.format {
            K::Enabled
        } else {
            K::Disabled
        };
        Some(
            status_group("status-formatter")
                .child(self.status_button(
                    K::FormatOnSave,
                    format!("typstyle {}", self.t(format)),
                    w,
                    cx,
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("Typst {}", typst::utils::version().raw())),
                ),
        )
    }

    fn preview_status(&self, width: f32, w: &mut Window, cx: &mut Cx) -> Option<Div> {
        if width < 400. {
            return None;
        }
        let total = self.total();
        let zoom = self.zoom(cx).filter(|_| width > 820.);
        if total.is_none() && zoom.is_none() {
            return None;
        }
        let mut group = status_group("status-preview");
        if let Some(total) = total {
            let pages = self.page(cx).map_or_else(
                || self.t(K::TotalPages).replace("{total}", &total.to_string()),
                |n| self.tr.fmt_pages(n, total),
            );
            group = group.child(self.status_button(K::JumpToPage, pages, w, cx))
        }
        if let Some(n) = zoom {
            group = group.child(self.status_button(K::Zoom, format!("{n}%"), w, cx))
        }
        Some(group)
    }

    fn document_status(
        &self,
        badge: (String, CompileState),
        width: f32,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        let groups = [
            self.editor_status(width, w, cx),
            self.formatter_status(width, w, cx),
            self.preview_status(width, w, cx),
        ];
        let mut right = row().min_w_0().gap(px(GROUP_GAP));
        // Telemetry is always last. Each visible group owns one separator
        // before its next neighbour, including when intermediate groups hide.
        for (index, group) in groups.into_iter().flatten().enumerate() {
            right = right.child(group).child(
                div()
                    .debug_selector(move || format!("status-divider-{index}"))
                    .flex_shrink_0()
                    .w(px(1.))
                    .h(px(11.))
                    .bg(rgb(self.ui().border_subtle)),
            );
        }
        right.child(self.performance_trigger(badge, w, cx))
    }

    fn performance_trigger(
        &self,
        (caption, state): (String, CompileState),
        w: &mut Window,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let ui = self.ui();
        let (glyph, color) = state.icon(self.theme, &self.session.drawer.feedback);
        #[cfg(feature = "desktop")]
        let cache = self
            .session
            .canvas
            .as_ref()
            .map(|v| v.read(cx).stats().used() as u64);
        #[cfg(not(feature = "desktop"))]
        let cache = self.activity.perf.cache_used_bytes;
        let value: SharedString = cache
            .map_or_else(|| self.t(K::Unmeasured), format_mib)
            .into();
        let live = self.activity.frames.read(cx).live_frame_ms();
        let last_build = self
            .session
            .project
            .as_ref()
            .and_then(|p| p.latest.as_ref())
            .map(|b| b.compile_ms);
        let (latency, ink) = latency_readout(self.theme, live, last_build)
            .unwrap_or_else(|| (self.t(K::Unmeasured), ui.text_secondary));
        let face = row()
            .gap_1()
            .child(chrome::icon(glyph, 16., color))
            .child(
                div()
                    .debug_selector(|| "perf-latency".into())
                    .min_w_0()
                    .max_w(px(142.))
                    .truncate()
                    .text_color(rgb(ink))
                    .child(latency),
            )
            .child(chrome::icon("memory", 16., ui.text_secondary).ml_1())
            .child(
                div()
                    .debug_selector(|| "perf-memory".into())
                    .min_w_0()
                    .truncate()
                    .child(value.clone()),
            );
        let tr = self.tr.clone();
        let hint = move || {
            let duration = |ms: Option<f64>| {
                ms.map_or_else(
                    || tr.text(K::Unmeasured).to_owned(),
                    |ms| format!("{ms:.2} ms"),
                )
            };
            let mut hint = tr.text(K::TooltipPerformance).to_owned();
            if !matches!(state, CompileState::Success(..)) {
                hint.push_str(" · ");
                hint.push_str(&caption);
            }
            format!(
                "{hint} · {} {} · {} {} · {} {value}",
                tr.text(K::UiFrameTime),
                duration(live),
                tr.text(K::LastCompile),
                duration(last_build),
                tr.text(K::PreviewCache)
            )
        };
        let label = if w.is_a11y_active() {
            hint()
        } else {
            String::new()
        };
        self.status_control(K::Performance, label, face, w, cx)
            .map(|button| perf_hud::hud_pointer(button, w, cx))
            .debug_selector(|| "perf-trigger".into())
            .flex_shrink_0()
            .aria_toggled(self.overlay.hud.into())
            .tooltip(move |w, cx| Tooltip::new(hint()).build(w, cx))
    }

    pub(super) fn status(&mut self, width: f32, w: &mut Window, cx: &mut Cx) -> Option<Div> {
        let project = self.session.project.as_ref()?;
        let badge = self.compile_badge(project);
        // Consume each publication even when writing mode hides the bar.
        self.session.drawer.feedback.observe(badge.1, cx);
        if self.layout.preset == LayoutPreset::Write {
            return None;
        }
        let bar = row()
            .debug_selector(|| "status-bar".into())
            .h(px(METRICS.status_bar_height))
            .flex_shrink_0()
            .px(px(GROUP_GAP))
            .gap_1()
            .text_size(px(12.))
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .line_height(px(17.))
            .text_color(rgb(self.ui().text_secondary));
        Some(
            bar.child(self.build_status(project, w, cx))
                .child(spacer().min_w(px(8.)))
                .child(self.document_status(badge, width, w, cx)),
        )
    }
}
