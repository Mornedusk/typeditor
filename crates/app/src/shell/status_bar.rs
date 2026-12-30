//! Status items on the bottom edge of the frame.
use super::*;

use typeditor_theme::contracts::IconRole;
const GROUP_GAP: f32 = 12.;

fn diagnostic_colors(theme: Theme, errors: usize, warnings: usize) -> [u32; 2] {
    [(errors, IconRole::Crimson), (warnings, IconRole::Amber)].map(|(count, role)| {
        if count == 0 {
            theme.ui().text_secondary
        } else {
            theme.mode().surfaces().icon(role)
        }
    })
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn diagnostics_only_light_up_nonzero_counts() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        let neutral = theme.ui().text_secondary;
        assert_eq!(diagnostic_colors(theme, 0, 0), [neutral; 2]);
        assert_eq!(
            diagnostic_colors(theme, 1, 0),
            [mode.surfaces().crimson, neutral]
        );
        assert_eq!(
            diagnostic_colors(theme, 0, 2),
            [neutral, mode.surfaces().amber]
        );
    }
}

fn status_group(id: &'static str) -> Div {
    row()
        .debug_selector(move || id.into())
        .min_w_0()
        .overflow_hidden()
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
    pub(super) fn compile_badge(&self, p: &Project) -> (String, u32) {
        let ui = self.ui();
        if self.activity.memory.compile_paused {
            return (self.t(K::MemoryPaused), ui.diagnostic_warning);
        }
        if p.deferred {
            return (self.t(K::CompileDeferred), ui.text_muted);
        }
        let status = p.compiler.status();
        if status.running.is_some() || status.pending.is_some() {
            return (self.t(K::Compiling), ui.text_primary);
        }
        match p.current() {
            None => (self.t(K::WaitingForBuild), ui.text_muted),
            Some(b) if b.outcome == CompileOutcome::Failure => (
                if let Some((errors, _)) = self.session.drawer.counts(b.id) {
                    self.tr.fmt_errors(errors)
                } else {
                    self.t(K::CompileFailed)
                },
                ui.diagnostic_error,
            ),
            Some(b) => (format!("{:.0} ms", b.compile_ms), ui.diagnostic_success),
        }
    }

    fn status_button(&self, key: K, label: String, cx: &mut Cx) -> Stateful<Div> {
        self.button(key, label, false, cx)
            .h(px(24.))
            .px_1()
            .rounded(px(ROW_RADIUS))
    }

    fn build_status(&self, p: &Project, width: f32, cx: &mut Cx) -> Div {
        let mut group = row().gap_1().min_w_0().overflow_hidden();
        if let Some((errors, warnings)) = self.session.drawer.counts(p.wanted) {
            let [error, warning] = diagnostic_colors(self.theme, errors, warnings);
            group = group.child(
                self.status_button(K::DrawerProblems, String::new(), cx)
                    .debug_selector(|| "status-problems".into())
                    .icon_hint(self.t(K::DrawerProblems))
                    .aria_toggled(self.drawer_tab_active(K::DrawerProblems).into())
                    .gap_1()
                    .child(chrome::icon("error", 14., error))
                    .child(div().text_color(rgb(error)).child(errors.to_string()))
                    .child(chrome::icon("warning", 14., warning))
                    .child(div().text_color(rgb(warning)).child(warnings.to_string())),
            );
        }
        if width > 1050. {
            group = group.child(
                self.status_button(K::SwitchMainEntry, String::new(), cx)
                    .icon_hint(self.t(K::SwitchMainEntry))
                    .flex_shrink(1.)
                    .min_w_0()
                    .max_w(px(180.))
                    .overflow_hidden()
                    .gap(px(4.))
                    .child(
                        chrome::icon("file-typst-main", 14., self.theme.mode().surfaces().teal)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_middle()
                            .child(name(p.main())),
                    ),
            )
        }
        if let Some(progress) = self.export_caption() {
            group = group.child(
                self.action("export-status", progress, true, cx, |s, w, cx| {
                    s.show(Modal::Export, w, cx)
                })
                .h(px(24.))
                .flex_shrink(1.)
                .min_w_0()
                .max_w(px(150.))
                .truncate(),
            )
        }
        group
    }

    fn editor_status(&self, width: f32, cx: &mut Cx) -> Option<Div> {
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
            status_group("status-editor").child(self.status_button(K::GoToLine, position, cx));
        if width > 1180. {
            let mode = match tab.view.read(cx).selection().mode {
                SyntaxMode::Markup => K::Markup,
                SyntaxMode::Math => K::Math,
                SyntaxMode::Code => K::Code,
            };
            group = group.child(format!("UTF-8 · {}", self.t(mode)));
        }
        Some(group)
    }

    fn formatter_status(&self, width: f32, cx: &mut Cx) -> Option<Div> {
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
                    cx,
                ))
                .child(format!("Typst {}", typst::utils::version().raw())),
        )
    }

    fn preview_status(&self, width: f32, cx: &mut Cx) -> Option<Div> {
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
            group = group.child(self.status_button(K::JumpToPage, pages, cx))
        }
        if let Some(n) = zoom {
            group = group.child(self.status_button(K::Zoom, format!("{n}%"), cx))
        }
        Some(group)
    }

    fn document_status(&self, project: &Project, width: f32, cx: &mut Cx) -> Div {
        let groups = [
            self.editor_status(width, cx),
            self.formatter_status(width, cx),
            self.preview_status(width, cx),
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
        right.child(self.performance_trigger(project, cx))
    }

    fn performance_trigger(&self, project: &Project, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        let (caption, color) = self.compile_badge(project);
        let glyph = if self.activity.memory.compile_paused {
            "memory"
        } else if color == ui.diagnostic_success {
            "success"
        } else {
            "compiler"
        };
        #[cfg(feature = "desktop")]
        let cache = self
            .session
            .canvas
            .as_ref()
            .map(|v| v.read(cx).stats().used() as u64);
        #[cfg(not(feature = "desktop"))]
        let cache = self.activity.perf.cache_used_bytes;
        let value = cache.map_or_else(|| self.t(K::Unmeasured), format_mib);
        let hint = format!(
            "{} · {caption} · {} {value}",
            self.t(K::TooltipPerformance),
            self.t(K::PreviewCache)
        );
        self.button(K::Performance, "", self.overlay.hud, cx)
            .debug_selector(|| "perf-trigger".into())
            .h(px(24.))
            .px_1()
            .gap_1()
            .rounded(px(ROW_RADIUS))
            .aria_label(hint.clone())
            .aria_toggled(self.overlay.hud.into())
            .child(chrome::icon(glyph, 16., color))
            .child(
                div()
                    .debug_selector(|| "perf-compile".into())
                    .max_w(px(142.))
                    .truncate()
                    .text_color(rgb(color))
                    .child(caption),
            )
            .child(chrome::icon("memory", 16., ui.text_primary).ml_1())
            .child(div().debug_selector(|| "perf-memory".into()).child(value))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
    }

    pub(super) fn status(&self, width: f32, cx: &mut Cx) -> Div {
        let bar = row()
            .debug_selector(|| "status-bar".into())
            .h(px(METRICS.status_bar_height))
            .pb(px(3.))
            .overflow_hidden()
            .flex_shrink_0()
            .px(px(GROUP_GAP))
            .gap_1()
            .text_size(px(12.))
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .line_height(px(17.))
            .text_color(rgb(self.ui().text_secondary));
        let Some(project) = &self.session.project else {
            return bar;
        };
        bar.child(self.build_status(project, width, cx))
            .child(spacer().min_w(px(8.)))
            .child(self.document_status(project, width, cx))
    }
}
