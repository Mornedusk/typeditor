use super::*;
use settings::Label as L;
use std::collections::HashSet;

pub(super) const LOG_LIMIT: usize = 2000;
pub(super) const TIMING_LIMIT: usize = 60;
pub(super) fn push<T>(items: &mut VecDeque<T>, item: T, limit: usize) {
    if items.len() >= limit {
        items.pop_front();
    }
    items.push_back(item)
}

#[derive(Default)]
pub(super) struct Problems {
    items: Vec<DiagnosticItem>,
    rows: Vec<ProblemRow>,
    collapsed: HashSet<Option<PathBuf>>,
    counts: HashMap<Option<PathBuf>, (usize, usize)>,
    errors: usize,
    warnings: usize,
}
#[derive(Clone, Copy)]
enum ProblemRow {
    Group(usize),
    Item(usize),
    Hint(usize, usize),
}
impl Problems {
    pub fn new(items: Vec<DiagnosticItem>) -> Self {
        let mut out = Self {
            items,
            ..Default::default()
        };
        for item in &out.items {
            let count = out.counts.entry(item.file_path.clone()).or_default();
            match item.severity {
                Severity::Error => {
                    out.errors += 1;
                    count.0 += 1
                }
                Severity::Warning => {
                    out.warnings += 1;
                    count.1 += 1
                }
                Severity::Info => {}
            }
        }
        out.rebuild(None);
        out
    }
    fn rebuild(&mut self, filter: Option<Severity>) {
        self.rows.clear();
        let mut last = None;
        for (i, item) in self.items.iter().enumerate() {
            if filter.is_some_and(|severity| severity != item.severity) {
                continue;
            }
            if last != Some(&item.file_path) {
                self.rows.push(ProblemRow::Group(i));
                last = Some(&item.file_path);
            }
            if !self.collapsed.contains(&item.file_path) {
                self.rows.push(ProblemRow::Item(i));
                self.rows
                    .extend((0..item.hints.len()).map(|j| ProblemRow::Hint(i, j)))
            }
        }
    }
}
#[derive(Clone, Copy)]
struct Sample {
    build: BuildId,
    ms: f64,
    success: bool,
    raster: Option<f64>,
}

pub(super) struct Drawer {
    pub open: bool,
    pub height: f32,
    pub(super) tab: K,
    filter: Option<Severity>,
    build: Option<BuildId>,
    problems: Problems,
    logs: VecDeque<Sample>,
    timing: VecDeque<Sample>,
    scroll: [UniformListScrollHandle; 3],
    #[cfg(feature = "desktop")]
    last_raster: u64,
}
impl Default for Drawer {
    fn default() -> Self {
        Self {
            open: false,
            height: METRICS.drawer_height,
            tab: K::DrawerProblems,
            filter: None,
            build: None,
            problems: Problems::default(),
            logs: VecDeque::new(),
            timing: VecDeque::new(),
            scroll: std::array::from_fn(|_| UniformListScrollHandle::new()),
            #[cfg(feature = "desktop")]
            last_raster: 0,
        }
    }
}
impl Drawer {
    pub fn show(&mut self, key: K) {
        match key {
            K::ToggleDrawer => self.open = !self.open,
            K::CloseDrawer => self.open = false,
            _ => {
                self.open = true;
                self.tab = key
            }
        }
    }
    pub fn record(&mut self, next: &BuildPublication) {
        let sample = Sample {
            build: next.id,
            ms: next.compile_ms,
            success: next.outcome == CompileOutcome::Success,
            raster: None,
        };
        let follow = self.scroll[1].is_scrolled_to_end() != Some(false);
        push(&mut self.logs, sample, LOG_LIMIT);
        push(&mut self.timing, sample, TIMING_LIMIT);
        if follow {
            self.scroll[1].scroll_to_bottom()
        }
    }
    pub fn apply(&mut self, build: BuildId, mut problems: Problems) {
        self.build = Some(build);
        if self.filter.is_some() {
            problems.rebuild(self.filter)
        }
        self.problems = problems;
    }
    fn index(&self) -> usize {
        match self.tab {
            K::DrawerProblems => 0,
            K::DrawerBuildLog => 1,
            _ => 2,
        }
    }
    fn count(&self) -> usize {
        match self.index() {
            0 => self.problems.rows.len(),
            1 => self.logs.len(),
            _ => self.timing.len(),
        }
    }
}
fn mib(n: u64) -> String {
    format!("{:.1} MiB", n as f64 / 1048576.)
}

impl Workbench {
    pub(super) fn apply_memory(&mut self, memory: MemoryStatus, cx: &mut Cx) {
        let previous = std::mem::replace(&mut self.memory, memory);
        let changed = previous.pressure != memory.pressure
            || previous.compile_paused != memory.compile_paused;
        if !changed && (!memory.compile_paused || previous.rss_bytes == memory.rss_bytes) {
            return;
        }
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.canvas {
            canvas.update(cx, |v, cx| {
                v.set_compile_paused(memory.compile_paused, memory.rss_bytes, cx);
                if previous.pressure != memory.pressure {
                    v.set_pressure(!memory.allow_prefetch());
                    v.set_budget(
                        (memory.preview_budget((self.settings.budget as u64) << 20) >> 20) as usize,
                    );
                    cx.notify()
                }
            });
        }
        cx.notify()
    }
    pub(super) fn sample(&mut self, cx: &mut Cx) {
        self.check_conflicts(cx);
        let Some(p) = &self.project else { return };
        let memory = p.compiler.memory_status();
        self.apply_memory(memory, cx);
        let Some(p) = &self.project else { return };
        let old_page = self.perf.current_page;
        let perf = PerfSnapshot {
            compile_ms: p.latest.as_ref().map(|b| b.compile_ms),
            comemo_active: Some(true),
            rss_bytes: memory.rss_bytes,
            total_pages: self.total(),
            current_page: self.page(cx),
            ..Default::default()
        };
        #[cfg(feature = "desktop")]
        let mut perf = perf;
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.canvas {
            let stats = canvas.read(cx).stats();
            perf.cache_used_bytes = Some(stats.used() as u64);
            perf.cache_budget_bytes = Some(stats.budget as u64);
            perf.gpu_used_bytes = Some(stats.gpu_logical as u64);
            perf.active_workers = Some(stats.active_workers as u32);
            perf.total_workers = Some(stats.total_workers as u32);
            perf.raster_ms = stats.raster_ms;
            if stats.raster_count != self.drawer.last_raster {
                self.drawer.last_raster = stats.raster_count;
                if let Some(last) = self.drawer.timing.back_mut()
                    && Some(last.build) == canvas.read(cx).displayed_build()
                {
                    last.raster = stats.raster_ms
                }
            }
        }
        if perf.current_page != old_page
            && let Some(page) = perf.current_page
            && let Ok(search) = p.compiler.search_index(p.wanted)
        {
            let id = search.heading_at_page(page, 0.).map(|h| h.id);
            self.sidebar
                .update(cx, |s, cx| s.update_model(cx, |m| m.follow_heading(id)))
        }
        let changed =
            old_page != perf.current_page || self.perf.cache_used_bytes != perf.cache_used_bytes;
        self.perf = perf;
        self.replay.update_perf(&self.perf);
        if changed || self.hud || self.drawer.open {
            cx.notify()
        }
    }
    pub(super) fn zoom(&self, cx: &App) -> Option<usize> {
        #[cfg(feature = "desktop")]
        if let Some(v) = &self.canvas {
            return Some((v.read(cx).viewport().zoom * 100.).round() as usize);
        }
        let _ = cx;
        None
    }
    pub(super) fn cursor(&self, cx: &App) -> Option<(usize, usize)> {
        let v = self.active()?.view.read(cx);
        navigation::coordinates(&v.snapshot(), v.selection().head_utf8)
    }
    fn log_text(tr: &I18nBundle, sample: Sample) -> String {
        let k = if sample.success {
            K::Compile
        } else {
            K::CompileFailed
        };
        let mut line = format!(
            "{} {}.{}    {}    {}",
            tr.text(K::BuildVersion),
            sample.build.project_epoch,
            sample.build.r#gen,
            tr.text(k),
            tr.fmt_compile_ms(sample.ms)
        );
        if let Some(ms) = sample.raster {
            line.push_str(&format!("    {}  {ms:.1} ms", tr.text(K::Preview)))
        }
        line
    }

    fn share_log(&mut self, export: bool, w: &mut Window, cx: &mut Cx) {
        let logs = self.drawer.logs.clone();
        if logs.is_empty() {
            return;
        }
        let tr = self.tr.clone();
        let caption = self.settings.label(L::ExportLog);
        work(
            w,
            cx,
            move || -> std::io::Result<Option<String>> {
                let mut text = String::new();
                for sample in logs {
                    text.push_str(&Self::log_text(&tr, sample));
                    text.push('\n');
                }
                if !export {
                    return Ok(Some(text));
                }
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(caption)
                    .set_file_name("typeditor.log")
                    .add_filter("LOG", &["log"])
                    .save_file()
                {
                    if !path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("log"))
                    {
                        return Err(std::io::ErrorKind::InvalidInput.into());
                    }
                    std::fs::write(path, text)?;
                }
                Ok(None)
            },
            |s, result, _, cx| match result {
                Ok(Some(text)) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Ok(None) => {}
                Err(err) => s.notify_error(K::SaveFailed, err, cx),
            },
        );
    }

    fn prepare_fix(&mut self, index: Option<usize>, w: &mut Window, cx: &mut Cx) {
        let mut text = Self::fix_context(
            &self.tr,
            &self.drawer,
            index,
            self.settings.label(L::FixPrompt),
        );
        self.assistant_open = true;
        self.draft.update(cx, |draft, cx| {
            let current = draft.value().to_string();
            if !current.trim().is_empty() {
                text = format!("{current}\n\n{text}")
            }
            draft.set_value(text, w, cx);
            draft.focus(w, cx)
        });
        cx.notify()
    }

    fn fix_context(tr: &I18nBundle, d: &Drawer, index: Option<usize>, mut text: String) -> String {
        let diagnostics = match index {
            Some(i) => d
                .problems
                .items
                .get(i)
                .map_or(&[][..], std::slice::from_ref),
            None => &d.problems.items,
        };
        for item in diagnostics
            .iter()
            .filter(|item| item.severity == Severity::Error)
            .take(5)
        {
            text.push('\n');
            if let Some(path) = &item.file_path {
                text.push_str(&path.display().to_string());
                if let Some(line) = item.line {
                    text.push_str(&format!(":{}", line + 1))
                }
                text.push_str("  ");
            }
            text.extend(item.message.chars().take(1200));
            for hint in item.hints.iter().take(2) {
                text.push_str("\n  ");
                text.extend(hint.message.chars().take(400));
            }
        }
        for sample in d.logs.iter().rev().take(5).rev() {
            text.push('\n');
            text.push_str(&Self::log_text(tr, *sample));
        }
        text
    }
    fn drawer_rows(
        &mut self,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut Cx,
    ) -> Vec<AnyElement> {
        let ui = self.ui();
        let d = &self.drawer;
        range
            .filter_map(|i| {
                let base = row()
                    .id(("drawer-row", i))
                    .h(px(26.))
                    .mx(px(6.))
                    .px_2()
                    .gap_2()
                    .rounded(px(ROW_RADIUS))
                    .cursor_pointer()
                    .hover(move |d| d.bg(rgb(ui.bg_elevated)));
                if d.index() != 0 {
                    let sample = *if d.index() == 1 {
                        d.logs.get(i)?
                    } else {
                        d.timing.get(i)?
                    };
                    return Some(
                        base.child(Self::log_text(&self.tr, sample))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let d = &mut s.drawer;
                                if let Some(index) =
                                    d.logs.iter().position(|v| v.build == sample.build)
                                {
                                    d.show(K::DrawerBuildLog);
                                    d.scroll[1].scroll_to_item(index, ScrollStrategy::Center)
                                }
                                cx.notify()
                            }))
                            .into_any_element(),
                    );
                }
                let problems = &d.problems;
                let visible = *problems.rows.get(i)?;
                let idx = match visible {
                    ProblemRow::Group(n) | ProblemRow::Item(n) | ProblemRow::Hint(n, _) => n,
                };
                let item = problems.items.get(idx)?;
                let path = item.file_path.clone();
                if matches!(visible, ProblemRow::Group(_)) {
                    let (errors, warnings) = problems.counts.get(&path)?;
                    let state = if problems.collapsed.contains(&path) {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    };
                    let label = path.as_ref().map_or_else(
                        || self.t(K::Project),
                        |p| {
                            p.strip_prefix(
                                self.project.as_ref().map_or(Path::new(""), Project::root),
                            )
                            .unwrap_or(p)
                            .display()
                            .to_string()
                        },
                    );
                    return Some(
                        base.font_weight(FontWeight::SEMIBOLD)
                            .gap_1()
                            .child(chrome::icon(state, 16., ui.text_secondary))
                            .child(div().truncate().child(label))
                            .child(chrome::icon("error", 16., ui.diagnostic_error))
                            .child(errors.to_string())
                            .child(chrome::icon("warning", 16., ui.diagnostic_warning))
                            .child(warnings.to_string())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let p = &mut s.drawer.problems;
                                if !p.collapsed.remove(&path) {
                                    p.collapsed.insert(path.clone());
                                }
                                p.rebuild(s.drawer.filter);
                                cx.notify()
                            }))
                            .into_any_element(),
                    );
                }
                let (message, color, location) = match visible {
                    ProblemRow::Hint(_, n) => {
                        let hint = item.hints.get(n)?;
                        (
                            format!("      {}   {}", self.t(K::Hint), hint.message),
                            ui.text_secondary,
                            hint.location
                                .as_ref()
                                .map(|loc| (loc.path.clone(), loc.byte_offset)),
                        )
                    }
                    _ => {
                        let color = match item.severity {
                            Severity::Error => ui.diagnostic_error,
                            Severity::Warning => ui.diagnostic_warning,
                            Severity::Info => ui.diagnostic_info,
                        };
                        let pos = item
                            .line
                            .zip(item.col)
                            .map_or(String::new(), |(l, c)| format!("{}:{}", l + 1, c + 1));
                        (
                            format!("{pos}   {}", item.message),
                            color,
                            path.zip(item.byte_range.as_ref().map(|r| r.start)),
                        )
                    }
                };
                let build = d.build;
                Some(
                    base.text_color(rgb(color))
                        .gap_1()
                        .child(chrome::icon(
                            match item.severity {
                                Severity::Error => "error",
                                Severity::Warning => "warning",
                                Severity::Info => "info",
                            },
                            16.,
                            color,
                        ))
                        .child(div().flex_1().truncate().child(message.clone()))
                        .when(
                            matches!(visible, ProblemRow::Item(_))
                                && item.severity == Severity::Error,
                            |row| {
                                row.child(
                                    self.icon_action(
                                        ("fix-diagnostic", idx),
                                        "assistant",
                                        self.settings.label(L::AskFix),
                                        false,
                                        cx,
                                        move |s, w, cx| {
                                            if s.drawer.build == build {
                                                s.prepare_fix(Some(idx), w, cx)
                                            }
                                        },
                                    )
                                    .h(px(22.)),
                                )
                            },
                        )
                        .tooltip(move |w, cx| Tooltip::new(message.clone()).build(w, cx))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if let Some((path, byte)) = &location {
                                if s.project
                                    .as_ref()
                                    .is_some_and(|p| Some(p.vfs.build_id()) == build)
                                {
                                    s.navigate(path.clone(), Some((*byte, s.now())), w, cx)
                                } else {
                                    s.notify_error(K::WaitingForBuild, "", cx)
                                }
                            }
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }
    pub(super) fn drawer_body(&self, height: f32, cx: &mut Cx) -> Div {
        let d = &self.drawer;
        let n = d.count();
        let mut head = row()
            .h(px(40.))
            .flex_shrink_0()
            .px(px(2.))
            .gap_1()
            .child(
                self.track().children(
                    [K::DrawerProblems, K::DrawerBuildLog, K::DrawerTiming]
                        .into_iter()
                        .map(|key| {
                            self.pill(("drawer", key as usize), d.tab == key)
                                .aria_label(self.t(key))
                                .child(self.t(key))
                                .on_click(cx.listener(move |s, _, w, cx| s.command(key, w, cx)))
                        }),
                ),
            )
            .child(spacer());
        if d.tab == K::DrawerProblems {
            for (i, (label, filter)) in [("error", Severity::Error), ("warning", Severity::Warning)]
                .into_iter()
                .enumerate()
            {
                head = head.child(
                    self.action(
                        ("filter", i),
                        "",
                        d.filter == Some(filter),
                        cx,
                        move |s, _, cx| {
                            let d = &mut s.drawer;
                            d.filter = (d.filter != Some(filter)).then_some(filter);
                            d.problems.rebuild(d.filter);
                            cx.notify()
                        },
                    )
                    .child(chrome::icon(label, 16., self.ui().text_secondary)),
                )
            }
        }
        if d.tab == K::DrawerBuildLog {
            let mut actions = row()
                .id("log-actions")
                .min_w_0()
                .gap_1()
                .overflow_x_scroll();
            for (key, glyph) in [
                (L::ExportLog, "export"),
                (L::CopyLog, "copy"),
                (L::AskFix, "assistant"),
            ] {
                actions = actions.child(self.icon_action(
                    ("log", key as usize),
                    glyph,
                    self.settings.label(key),
                    false,
                    cx,
                    move |s, w, cx| {
                        if key == L::AskFix {
                            s.prepare_fix(None, w, cx)
                        } else {
                            s.share_log(key == L::ExportLog, w, cx)
                        }
                    },
                ));
            }
            head = head.child(actions);
            head =
                head.child(
                    self.action("clear-log", self.t(K::ClearLog), false, cx, |s, _, cx| {
                        s.drawer.logs.clear();
                        cx.notify()
                    }),
                )
        }
        let stale = d.tab == K::DrawerProblems
            && self
                .project
                .as_ref()
                .is_none_or(|p| Some(p.wanted) != d.build);
        col()
            .debug_selector(|| "bottom-drawer".into())
            .w_full()
            .h(px(height))
            .flex_shrink_0()
            .rounded(px(POPOVER_RADIUS))
            .bg(rgb(self.ui().bg_sidebar))
            .pb(px(6.))
            .child(
                head.child(
                    self.button(K::CloseDrawer, "", false, cx)
                        .aria_label(self.t(K::CloseDrawer))
                        .child(chrome::icon("x", 14., self.ui().text_secondary)),
                ),
            )
            .when(n == 0 || stale, |v| {
                v.child(div().p_3().child(self.t(if stale {
                    K::WaitingForBuild
                } else if d.index() == 0 && d.filter.is_none() {
                    K::NoProblems
                } else {
                    K::NoResults
                })))
            })
            .when(n != 0 && !stale, |v| {
                v.child(
                    uniform_list(
                        ("drawer-body", d.index()),
                        n,
                        cx.processor(Self::drawer_rows),
                    )
                    .track_scroll(&d.scroll[d.index()])
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                )
            })
    }
    pub(super) fn compile_badge(&self, p: &Project) -> (String, u32) {
        let ui = self.ui();
        if self.memory.compile_paused {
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
                if self.drawer.build == Some(b.id) {
                    self.tr.fmt_errors(self.drawer.problems.errors)
                } else {
                    self.t(K::CompileFailed)
                },
                ui.diagnostic_error,
            ),
            Some(b) => (format!("{:.0} ms", b.compile_ms), ui.diagnostic_success),
        }
    }
    pub(super) fn status(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let mut bar = row()
            .h(px(METRICS.status_bar_height))
            .pb(px(3.))
            .overflow_hidden()
            .flex_shrink_0()
            .px(px(10.))
            .gap_1()
            .text_size(px(13.))
            .line_height(px(18.2))
            .text_color(rgb(ui.text_secondary));
        let Some(p) = &self.project else { return bar };
        let (caption, color) = self.compile_badge(p);
        let hint = self.t(K::TooltipPerformance);
        let badge = |cx: &mut Cx, k, label: String| {
            self.button(k, label, false, cx)
                .h(px(24.))
                .px_1()
                .rounded(px(ROW_RADIUS))
        };
        if width > 700. && self.drawer.build == Some(p.wanted) {
            bar = bar.child(
                badge(cx, K::DrawerProblems, String::new())
                    .gap_1()
                    .child(chrome::icon("error", 16., ui.diagnostic_error))
                    .child(self.drawer.problems.errors.to_string())
                    .child(chrome::icon("warning", 16., ui.diagnostic_warning))
                    .child(self.drawer.problems.warnings.to_string()),
            )
        }
        bar = bar.child(
            badge(cx, K::Performance, String::new())
                .gap_1()
                .min_w_0()
                .flex_shrink(1.)
                .max_w(px((width * 0.25).max(120.)))
                .child(chrome::icon(
                    if self.memory.compile_paused {
                        "memory"
                    } else if color == ui.diagnostic_success {
                        "success"
                    } else {
                        "compiler"
                    },
                    16.,
                    color,
                ))
                .child(div().truncate().child(caption))
                .bg(rgb(ui.bg_elevated))
                .text_color(rgb(color))
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
        );
        if width > 1050. {
            bar = bar.child(
                badge(cx, K::SwitchMainEntry, String::new())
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
            bar = bar.child(
                self.action("export-status", progress, true, cx, |s, w, cx| {
                    s.show(Modal::Export, w, cx)
                })
                .h(px(24.))
                .max_w(px(150.))
                .truncate(),
            )
        }
        bar = bar.child(spacer());
        if let Some((l, c)) = self.cursor(cx) {
            bar = bar.child(badge(
                cx,
                K::GoToLine,
                self.t(K::CursorPosition)
                    .replace("{line}", &(l + 1).to_string())
                    .replace("{col}", &(c + 1).to_string()),
            ))
        }
        if width > 1180.
            && let Some(tab) = self.active()
        {
            let mode = match tab.view.read(cx).selection().mode {
                SyntaxMode::Markup => K::Markup,
                SyntaxMode::Math => K::Math,
                SyntaxMode::Code => K::Code,
            };
            bar = bar
                .child(format!("UTF-8 · {}", self.t(mode)))
                .child(badge(
                    cx,
                    K::FormatOnSave,
                    format!(
                        "typstyle {}",
                        self.t(if self.settings.format {
                            K::Enabled
                        } else {
                            K::Disabled
                        })
                    ),
                ))
                .child(format!("Typst {}", typst::utils::version().raw()))
        }
        if let Some(total) = self.total() {
            let pages = self.page(cx).map_or_else(
                || self.t(K::TotalPages).replace("{total}", &total.to_string()),
                |n| self.tr.fmt_pages(n, total),
            );
            bar = bar.child(badge(cx, K::JumpToPage, pages))
        }
        if width > 820. {
            #[cfg(feature = "desktop")]
            let cache = self
                .canvas
                .as_ref()
                .map(|v| v.read(cx).stats().used() as u64);
            #[cfg(not(feature = "desktop"))]
            let cache = self.perf.cache_used_bytes;
            if let Some(n) = cache {
                bar = bar.child(
                    self.action("cache", mib(n), false, cx, |s, w, cx| {
                        s.command(K::Performance, w, cx)
                    })
                    .h(px(24.)),
                )
            }
            if let Some(n) = self.zoom(cx) {
                bar = bar.child(badge(cx, K::Zoom, format!("{n}%")))
            }
        }
        bar
    }
    pub(super) fn performance(&self, cx: &mut Cx) -> Div {
        let p = &self.perf;
        let ui = self.ui();
        let memory = |value: Option<u64>| value.map_or_else(|| self.t(K::Unmeasured), mib);
        let ms = |value: Option<f64>| {
            value.map_or_else(|| self.t(K::Unmeasured), |n| format!("{n:.1} ms"))
        };
        let line = |key, label: String| {
            row()
                .h(px(24.))
                .px_2()
                .rounded(px(ROW_RADIUS))
                .child(self.t(key))
                .child(spacer())
                .child(label)
        };
        let mut body = col()
            .absolute()
            .bottom(px(27.))
            .left(px(10.))
            .w(px(376.))
            .p(px(3.))
            .rounded(px(POPOVER_RADIUS))
            .shadow_md()
            .border_1()
            .border_color(rgb(ui.border_subtle))
            .bg(rgb(ui.bg_elevated))
            .occlude()
            .child(
                row()
                    .px_2()
                    .child(self.t(K::Performance))
                    .child(spacer())
                    .child(
                        self.button(K::Close, "", false, cx)
                            .aria_label(self.t(K::Close))
                            .child(chrome::icon("x", 14., self.ui().text_secondary)),
                    ),
            );
        if let Some(project) = &self.project {
            let id = project.wanted;
            let kind = if project
                .latest
                .as_ref()
                .and_then(|p| p.last_success.as_ref())
                .is_some_and(|s| s.is_incremental)
            {
                K::IncrementalCompile
            } else {
                K::ColdCompile
            };
            body = body
                .child(line(
                    K::MainEntry,
                    format!(
                        "{} · {}.{}",
                        name(project.main()),
                        id.project_epoch,
                        id.r#gen
                    ),
                ))
                .child(line(kind, ms(p.compile_ms)))
        }
        body = body
            .child(line(
                K::Memoization,
                format!(
                    "comemo · {}",
                    self.t(match p.comemo_active {
                        None => K::Unmeasured,
                        Some(true) => K::Enabled,
                        Some(false) => K::Disabled,
                    })
                ),
            ))
            .child(line(K::Rendering, ms(p.raster_ms)))
            .child(line(
                K::PreviewCache,
                format!(
                    "{} / {}",
                    memory(p.cache_used_bytes),
                    memory(p.cache_budget_bytes)
                ),
            ))
            .child(line(
                K::Preview,
                p.current_page
                    .zip(p.total_pages)
                    .map_or_else(|| self.t(K::Unmeasured), |(a, b)| self.tr.fmt_pages(a, b)),
            ))
            .child(line(
                K::ActiveWorkers,
                p.active_workers
                    .zip(p.total_workers)
                    .map_or_else(|| self.t(K::Unmeasured), |(a, b)| format!("{a} / {b}")),
            ));
        if self.settings.hud_details {
            body = body
                .child(line(K::GpuMemory, memory(p.gpu_used_bytes)))
                .child(line(K::ResidentMemory, memory(p.rss_bytes)))
                .child(line(
                    K::LastEviction,
                    ms(self
                        .project
                        .as_ref()
                        .and_then(|p| p.compiler.memory_status().last_eviction)
                        .map(|(_, d)| d.as_secs_f64() * 1000.)),
                ))
        }
        body.child(
            row().gap_1().children(
                [K::DrawerProblems, K::DrawerBuildLog, K::DrawerTiming]
                    .into_iter()
                    .map(|k| {
                        self.button(k, self.t(k), false, cx)
                            .h(px(24.))
                            .rounded(px(ROW_RADIUS))
                    }),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Drawer, Problems, Sample, Workbench};
    use typeditor_core::contracts::{BuildId, DiagnosticItem, Severity};
    use typeditor_theme::contracts::{I18nBundle, TextKey, Translator};

    #[test]
    fn fix_context_includes_selected_diagnostic_and_latest_five_log_lines() {
        let tr = I18nBundle::default();
        let mut drawer = Drawer::default();
        let errors = ["first", "second"]
            .into_iter()
            .map(|msg| DiagnosticItem {
                file_path: Some("章.typ".into()),
                severity: Severity::Error,
                line: Some(6),
                col: Some(9),
                byte_range: None,
                message: msg.into(),
                hints: vec![],
            })
            .collect();
        drawer.apply(BuildId::new(1, 6), Problems::new(errors));
        for generation in 1..=6 {
            drawer.logs.push_back(Sample {
                build: BuildId::new(1, generation),
                ms: 25.,
                success: false,
                raster: None,
            });
        }
        let draft = Workbench::fix_context(&tr, &drawer, Some(1), "修复".into());
        assert!(draft.contains("章.typ:7  second"));
        assert!(!draft.contains("first"));
        assert_eq!(draft.matches(tr.text(TextKey::CompileFailed)).count(), 5);
        assert!(draft.contains("1.6"));
        assert!(!draft.contains("1.1"));
    }
}
