//! Two virtualized views over project diagnostics and bounded build history.
use super::*;
use settings::Label as L;
use std::collections::HashSet;

pub(super) const LOG_LIMIT: usize = 2000;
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
struct LogEntry {
    build: BuildId,
    ms: f64,
    success: bool,
}

struct DiagnosticDetail {
    message: String,
    color: u32,
    location: Option<(PathBuf, usize)>,
}
impl DiagnosticDetail {
    fn new(
        item: &DiagnosticItem,
        visible: ProblemRow,
        hint_label: &str,
        ui: UiColorTokens,
    ) -> Option<Self> {
        let (message, color, location) = match visible {
            ProblemRow::Hint(_, n) => {
                let hint = item.hints.get(n)?;
                (
                    format!("      {hint_label}   {}", hint.message),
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
                    item.file_path
                        .clone()
                        .zip(item.byte_range.as_ref().map(|r| r.start)),
                )
            }
        };

        Some(Self {
            message,
            color,
            location,
        })
    }
}

pub(super) struct Drawer {
    pub open: bool,
    pub(super) tab: K,
    filter: Option<Severity>,
    build: Option<BuildId>,
    problems: Problems,
    logs: VecDeque<LogEntry>,
    scroll: [UniformListScrollHandle; 2],
}
impl Default for Drawer {
    fn default() -> Self {
        Self {
            open: false,
            tab: K::DrawerProblems,
            filter: None,
            build: None,
            problems: Problems::default(),
            logs: VecDeque::new(),
            scroll: std::array::from_fn(|_| UniformListScrollHandle::new()),
        }
    }
}
impl Drawer {
    pub fn show(&mut self, key: K) {
        match key {
            K::ToggleDrawer => self.open = !self.open,
            K::CloseDrawer => self.open = false,
            K::DrawerProblems | K::DrawerBuildLog => {
                self.open = true;
                self.tab = key
            }
            _ => {}
        }
    }
    pub fn record(&mut self, next: &BuildPublication) {
        let sample = LogEntry {
            build: next.id,
            ms: next.compile_ms,
            success: next.outcome == CompileOutcome::Success,
        };
        let follow = self.scroll[1].is_scrolled_to_end() != Some(false);
        push(&mut self.logs, sample, LOG_LIMIT);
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
    pub fn counts(&self, build: BuildId) -> Option<(usize, usize)> {
        (self.build == Some(build)).then_some((self.problems.errors, self.problems.warnings))
    }
    fn index(&self) -> usize {
        usize::from(self.tab == K::DrawerBuildLog)
    }
    fn count(&self) -> usize {
        if self.tab == K::DrawerBuildLog {
            self.logs.len()
        } else {
            self.problems.rows.len()
        }
    }
}

impl Workbench {
    pub(super) fn drawer_visible(&self) -> bool {
        self.session.project.is_some()
            && self.session.drawer.open
            && self.layout.preset != LayoutPreset::Write
    }

    pub(super) fn drawer_tab_active(&self, key: K) -> bool {
        self.drawer_visible() && self.session.drawer.tab == key
    }

    /// Selecting an internal tab or following a diagnostic always reveals it.
    /// The external toggle commands decide separately whether to close it.
    pub(super) fn show_drawer(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        let hidden = self.layout.preset == LayoutPreset::Write;
        if hidden && key != K::CloseDrawer {
            self.layout(LayoutPreset::Split, w, cx);
        }
        self.overlay.hud = false;
        let drawer = &mut self.session.drawer;
        drawer.show(if hidden && key == K::ToggleDrawer {
            drawer.tab
        } else {
            key
        });
        cx.notify();
    }

    fn log_text(tr: &I18nBundle, sample: LogEntry) -> String {
        let k = if sample.success {
            K::Compile
        } else {
            K::CompileFailed
        };
        format!(
            "{} {}.{}    {}    {}",
            tr.text(K::BuildVersion),
            sample.build.project_epoch,
            sample.build.r#gen,
            tr.text(k),
            tr.fmt_compile_ms(sample.ms)
        )
    }

    fn share_log(&mut self, export: bool, w: &mut Window, cx: &mut Cx) {
        let logs = self.session.drawer.logs.clone();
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
            &self.session.drawer,
            index,
            self.settings.label(L::FixPrompt),
        );
        self.assistant.open = true;
        self.assistant.copied = false;
        self.assistant.draft.update(cx, |draft, cx| {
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
        let d = &self.session.drawer;
        range
            .filter_map(|i| {
                let base = row()
                    .id(("drawer-row", i))
                    .h(px(24.))
                    .mx(px(ROW_INSET))
                    .px(px(ROW_INSET))
                    .gap_2()
                    .rounded(px(ROW_RADIUS))
                    .hover(move |d| d.bg(rgb(ui.bg_elevated)));
                if d.tab == K::DrawerBuildLog {
                    let log = d.logs.get(i)?;
                    return Some(
                        base.child(Self::log_text(&self.tr, *log))
                            .into_any_element(),
                    );
                }
                self.problem_row(i, base.cursor_pointer(), cx)
            })
            .collect()
    }

    fn problem_row(&self, i: usize, base: Stateful<Div>, cx: &mut Cx) -> Option<AnyElement> {
        let ui = self.ui();
        let d = &self.session.drawer;
        let problems = &d.problems;
        let visible = *problems.rows.get(i)?;
        let idx = match visible {
            ProblemRow::Group(n) | ProblemRow::Item(n) | ProblemRow::Hint(n, _) => n,
        };
        if matches!(visible, ProblemRow::Group(_)) {
            let path = problems.items.get(idx)?.file_path.clone();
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
                        self.session
                            .project
                            .as_ref()
                            .map_or(Path::new(""), Project::root),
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
                        let p = &mut s.session.drawer.problems;
                        if !p.collapsed.remove(&path) {
                            p.collapsed.insert(path.clone());
                        }
                        p.rebuild(s.session.drawer.filter);
                        cx.notify()
                    }))
                    .into_any_element(),
            );
        }
        self.problem_detail(base, visible, idx, cx)
    }
    fn problem_detail(
        &self,
        base: Stateful<Div>,
        visible: ProblemRow,
        idx: usize,
        cx: &mut Cx,
    ) -> Option<AnyElement> {
        let ui = self.ui();
        let d = &self.session.drawer;
        let item = d.problems.items.get(idx)?;
        let detail = DiagnosticDetail::new(item, visible, self.tr.text(K::Hint), ui)?;
        let DiagnosticDetail {
            message,
            color,
            location,
        } = detail;
        let build = d.build;
        Some(
            base.when(matches!(visible, ProblemRow::Item(_)), |d| {
                d.debug_selector(move || format!("problem-item-{idx}"))
            })
            .text_color(rgb(color))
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
                matches!(visible, ProblemRow::Item(_)) && item.severity == Severity::Error,
                |row| {
                    row.child(
                        self.icon_action(
                            ("fix-diagnostic", idx),
                            "assistant",
                            self.settings.label(L::AskFix),
                            false,
                            cx,
                            move |s, w, cx| {
                                if s.session.drawer.build == build {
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
                    if s.session
                        .project
                        .as_ref()
                        .is_some_and(|p| Some(p.vfs.build_id()) == build)
                    {
                        s.navigate(path.clone(), Some(*byte), w, cx)
                    } else {
                        s.notify_error(K::WaitingForBuild, "", cx)
                    }
                }
            }))
            .into_any_element(),
        )
    }
    fn drawer_header(&self, cx: &mut Cx) -> Div {
        let d = &self.session.drawer;
        let mut head = row()
            .h(px(METRICS.toolbar_height))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(self.ui().border_subtle))
            .px(px(typeditor_theme::contracts::PANE_PADDING_X))
            .gap_1()
            .child(
                self.track()
                    .debug_selector(|| "drawer-track".into())
                    .text_size(px(12.))
                    .h(px(28.))
                    .gap(px(2.))
                    .children(
                        [K::DrawerProblems, K::DrawerBuildLog]
                            .into_iter()
                            .map(|key| {
                                self.pill(("drawer", key as usize), d.tab == key)
                                    .debug_selector(move || {
                                        if key == K::DrawerProblems {
                                            "drawer-problems".into()
                                        } else {
                                            "drawer-log".into()
                                        }
                                    })
                                    .h(px(24.))
                                    .rounded(px(typeditor_theme::contracts::TAB_RADIUS))
                                    .border_1()
                                    .border_color(if d.tab == key {
                                        rgb(self.ui().border_subtle).into()
                                    } else {
                                        transparent_black()
                                    })
                                    .font_weight(FontWeight::MEDIUM)
                                    .px(px(10.))
                                    .justify_center()
                                    .py_0()
                                    .aria_label(self.t(key))
                                    .child(
                                        div()
                                            .debug_selector(move || {
                                                if key == K::DrawerProblems {
                                                    "drawer-first-label".into()
                                                } else {
                                                    "drawer-log-label".into()
                                                }
                                            })
                                            .child(self.t(key)),
                                    )
                                    .on_click(
                                        cx.listener(move |s, _, w, cx| s.show_drawer(key, w, cx)),
                                    )
                            }),
                    ),
            )
            .child(spacer());
        if d.tab == K::DrawerProblems {
            for (i, (label, filter)) in [("error", Severity::Error), ("warning", Severity::Warning)]
                .into_iter()
                .enumerate()
            {
                let palette = self.theme.mode().surfaces();
                let (hint, tint) = if filter == Severity::Error {
                    (L::FilterErrors, palette.crimson)
                } else {
                    (L::FilterWarnings, palette.amber)
                };
                let active = d.filter == Some(filter);
                head = head.child(
                    self.panel_toggle(
                        ("filter", i),
                        active,
                        self.ui().bg_sidebar,
                        cx,
                        move |s, _, cx| {
                            let d = &mut s.session.drawer;
                            d.filter = (d.filter != Some(filter)).then_some(filter);
                            d.problems.rebuild(d.filter);
                            cx.notify()
                        },
                    )
                    .tab_index(0)
                    .icon_hint(self.settings.label(hint))
                    .relative()
                    .size(px(24.))
                    .p_0()
                    .when(active, |d| d.child(title::bottom_indicator(palette.blue)))
                    .child(chrome::icon(label, 14., tint)),
                );
            }
        }
        if d.tab == K::DrawerBuildLog {
            head = head.child(self.log_actions(cx));
        }
        head.child(
            self.icon_button(
                "close-drawer",
                "x",
                self.t(K::CloseDrawer),
                false,
                cx,
                |s, w, cx| s.command(K::CloseDrawer, w, cx),
            )
            .ml(px(8.)),
        )
    }

    fn log_actions(&self, cx: &mut Cx) -> Stateful<Div> {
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
            actions = actions.child(self.icon_button(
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
        actions.child(self.icon_button(
            "clear-log",
            "clear-log",
            self.t(K::ClearLog),
            false,
            cx,
            |s, _, cx| {
                s.session.drawer.logs.clear();
                cx.notify()
            },
        ))
    }

    pub(super) fn drawer_body(&self, cx: &mut Cx) -> Div {
        let d = &self.session.drawer;
        let n = d.count();
        let stale = d.tab == K::DrawerProblems
            && self
                .session
                .project
                .as_ref()
                .is_none_or(|p| Some(p.wanted) != d.build);
        col()
            .debug_selector(|| "bottom-drawer".into())
            .size_full()
            .bg(rgb(self.ui().bg_sidebar))
            .pb(px(6.))
            .child(self.drawer_header(cx))
            .when(n == 0 || stale, |v| {
                let palette = self.theme.mode().surfaces();
                let (glyph, color, key) = if stale {
                    ("clock", palette.neutral, K::WaitingForBuild)
                } else if d.tab == K::DrawerProblems && d.filter.is_none() {
                    ("success", palette.emerald, K::NoProblems)
                } else {
                    ("info", palette.azure, K::NoResults)
                };
                v.child(
                    row()
                        .p(px(12.))
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(rgb(self.ui().text_secondary))
                        .child(chrome::icon(glyph, 14., color))
                        .child(self.t(key)),
                )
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
}

#[cfg(test)]
mod tests {
    use super::{Drawer, LogEntry, Problems, Workbench};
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
            drawer.logs.push_back(LogEntry {
                build: BuildId::new(1, generation),
                ms: 25.,
                success: false,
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
