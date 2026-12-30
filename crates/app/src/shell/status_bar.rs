//! Status items on the bottom edge of the frame.
use super::*;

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
        let ui = self.ui();
        let (caption, color) = self.compile_badge(p);
        let hint = self.t(K::TooltipPerformance);
        let mut group = row().gap_1().min_w_0().overflow_hidden();
        if width > 700.
            && let Some((errors, warnings)) = self.session.drawer.counts(p.wanted)
        {
            group = group.child(
                self.status_button(K::DrawerProblems, String::new(), cx)
                    .aria_label(self.t(K::DrawerProblems))
                    .gap_1()
                    .child(chrome::icon("error", 16., ui.diagnostic_error))
                    .child(errors.to_string())
                    .child(chrome::icon("warning", 16., ui.diagnostic_warning))
                    .child(warnings.to_string()),
            );
        }
        let glyph = if self.activity.memory.compile_paused {
            "memory"
        } else if color == ui.diagnostic_success {
            "success"
        } else {
            "compiler"
        };
        group = group.child(
            self.status_button(K::Performance, String::new(), cx)
                .aria_label(hint.clone())
                .gap_1()
                .min_w_0()
                .flex_shrink(1.)
                .max_w(px((width * 0.25).max(120.)))
                .child(chrome::icon(glyph, 16., color).flex_shrink_0())
                .child(div().min_w_0().truncate().child(caption))
                .bg(rgb(ui.bg_elevated))
                .text_color(rgb(color))
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
        );
        if width > 1050. {
            group = group.child(
                self.status_button(K::SwitchMainEntry, String::new(), cx)
                    .aria_label(self.t(K::SwitchMainEntry))
                    .flex_shrink(1.)
                    .min_w_0()
                    .max_w(px(180.))
                    .overflow_hidden()
                    .gap(px(4.))
                    .child(chrome::icon("file-typst-main", 14., ui.accent_fg).flex_shrink_0())
                    .child(div().flex_1().min_w_0().truncate().child(name(p.main()))),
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

    fn document_status(&self, width: f32, cx: &mut Cx) -> Div {
        let mut group = row().gap_1().min_w_0().overflow_hidden();
        if let Some((l, c)) = self.cursor(cx) {
            let position = self
                .t(K::CursorPosition)
                .replace("{line}", &(l + 1).to_string())
                .replace("{col}", &(c + 1).to_string());
            group = group.child(self.status_button(K::GoToLine, position, cx))
        }
        if width > 1180.
            && let Some(tab) = self.active()
        {
            let mode = match tab.view.read(cx).selection().mode {
                SyntaxMode::Markup => K::Markup,
                SyntaxMode::Math => K::Math,
                SyntaxMode::Code => K::Code,
            };
            let format = if self.settings.format {
                K::Enabled
            } else {
                K::Disabled
            };
            group = group
                .child(format!("UTF-8 · {}", self.t(mode)))
                .child(self.status_button(
                    K::FormatOnSave,
                    format!("typstyle {}", self.t(format)),
                    cx,
                ))
                .child(format!("Typst {}", typst::utils::version().raw()))
        }
        if let Some(total) = self.total() {
            let pages = self.page(cx).map_or_else(
                || self.t(K::TotalPages).replace("{total}", &total.to_string()),
                |n| self.tr.fmt_pages(n, total),
            );
            group = group.child(self.status_button(K::JumpToPage, pages, cx))
        }
        if width > 820.
            && let Some(n) = self.zoom(cx)
        {
            group = group.child(self.status_button(K::Zoom, format!("{n}%"), cx))
        }
        group
    }

    fn performance_trigger(&self, cx: &mut Cx) -> Stateful<Div> {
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
            "{} · {} {value}",
            self.t(K::TooltipPerformance),
            self.t(K::PreviewCache)
        );
        self.icon_action(
            "cache",
            "memory",
            value,
            self.overlay.hud,
            cx,
            |s, w, cx| s.command(K::Performance, w, cx),
        )
        .debug_selector(|| "perf-trigger".into())
        .h(px(24.))
        .px_1()
        .max_w(px(126.))
        .aria_label(hint.clone())
        .aria_toggled(self.overlay.hud.into())
        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
    }

    pub(super) fn status(&self, width: f32, cx: &mut Cx) -> Div {
        let bar = row()
            .debug_selector(|| "status-bar".into())
            .h(px(METRICS.status_bar_height))
            .pb(px(3.))
            .overflow_hidden()
            .flex_shrink_0()
            .px(px(10.))
            .gap_1()
            .text_size(px(13.))
            .line_height(px(18.2))
            .text_color(rgb(self.ui().text_secondary));
        let Some(project) = &self.session.project else {
            return bar;
        };
        bar.child(self.build_status(project, width, cx))
            .child(spacer().min_w(px(8.)))
            .child(self.document_status(width, cx))
            .child(self.performance_trigger(cx))
    }
}
