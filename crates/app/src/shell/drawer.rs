//! Independently anchored, virtualized project tool windows.
use super::*;
use settings::Label as L;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Problems {
    pub(super) items: Arc<[DiagnosticItem]>,
    rows: Vec<ProblemRow>,
    collapsed: HashSet<Option<PathBuf>>,
    counts: HashMap<Option<PathBuf>, (usize, usize)>,
    pub(super) errors: usize,
    pub(super) warnings: usize,
}
#[derive(Clone, Copy)]
enum ProblemRow {
    Group(usize),
    Item(usize),
    Hint(usize, usize),
}
impl Problems {
    pub(super) fn new(diagnostics: &[DiagnosticItem]) -> Self {
        let mut seen = HashSet::new();
        let mut items = diagnostics
            .iter()
            .filter(|d| {
                seen.insert((
                    d.file_path.as_ref(),
                    d.severity,
                    d.byte_range.as_ref(),
                    d.message.as_str(),
                ))
            })
            .cloned()
            .collect::<Vec<_>>();
        items.sort_by(|a, b| (&a.file_path, a.line, a.col).cmp(&(&b.file_path, b.line, b.col)));
        let mut out = Self {
            items: items.into(),
            ..Default::default()
        };
        for item in out.items.iter() {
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
                    Severity::Info => ui.text_secondary,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Problems,
    Build,
    Lsp,
    References,
}
impl Page {
    fn for_key(key: K) -> Option<Self> {
        match key {
            K::DrawerProblems => Some(Self::Problems),
            K::DrawerBuildLog => Some(Self::Build),
            _ => None,
        }
    }
    fn label(self, s: &Workbench) -> String {
        match self {
            Self::Problems => s.t(K::DrawerProblems),
            Self::Build => s.t(K::DrawerBuildLog),
            Self::Lsp => "Tinymist LSP".into(),
            Self::References => s.bilingual("引用", "References").into(),
        }
    }
}
pub(super) struct Drawer {
    pub open: bool,
    pub(super) tab: Page,
    pub(super) service: lsp_panel::Console,
    pub(super) references: lsp_panel::References,
    filter: Option<Severity>,
    pub(super) publication: Option<(BuildId, u64)>,
    pub(super) problems: Problems,
    pub(super) feedback: status_bar::CompileFeedback,
    pub(super) logs: build_log::BuildLog,
    pub(super) scroll: [UniformListScrollHandle; 4],
}
impl Default for Drawer {
    fn default() -> Self {
        Self {
            open: false,
            tab: Page::Problems,
            service: Default::default(),
            references: Default::default(),
            filter: None,
            publication: None,
            problems: Problems::default(),
            feedback: Default::default(),
            logs: build_log::BuildLog::default(),
            scroll: std::array::from_fn(|_| UniformListScrollHandle::new()),
        }
    }
}
impl Drawer {
    pub fn show(&mut self, key: K) {
        match key {
            K::ToggleDrawer => self.open = !self.open,
            K::CloseDrawer => self.open = false,
            _ => {
                if let Some(page) = Page::for_key(key) {
                    self.open = true;
                    self.tab = page;
                }
            }
        }
    }
    pub fn apply(&mut self, build: BuildId, sequence: u64, mut problems: Problems) {
        self.publication = Some((build, sequence));
        if self.filter.is_some() {
            problems.rebuild(self.filter)
        }
        self.problems = problems;
    }
    pub fn counts(&self, build: &BuildPublication) -> Option<(usize, usize)> {
        (self.publication == Some((build.id, build.sequence)))
            .then_some((self.problems.errors, self.problems.warnings))
    }
    fn index(&self) -> usize {
        self.tab as usize
    }
    fn count(&self) -> usize {
        match self.tab {
            Page::Build => self.logs.len(),
            Page::Problems => self.problems.rows.len(),
            Page::Lsp => self.service.len(),
            Page::References => self.references.len(),
        }
    }
}

pub(super) struct DrawerView {
    owner: WeakEntity<Workbench>,
}

impl DrawerView {
    pub(super) fn new(owner: WeakEntity<Workbench>) -> Self {
        Self { owner }
    }
}

impl Render for DrawerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |owner, cx| owner.drawer_body(cx))
            .unwrap_or_else(|_| div())
    }
}

impl Workbench {
    pub(super) fn notify_drawer(&self, cx: &mut Cx) {
        App::notify(cx, self.drawer_view.entity_id());
    }

    pub(super) fn drawer_visible(&self) -> bool {
        self.session.project.is_some()
            && self.session.drawer.open
            && self.layout.preset != LayoutPreset::Write
    }

    pub(super) fn drawer_tab_active(&self, key: K) -> bool {
        self.drawer_visible() && Some(self.session.drawer.tab) == Page::for_key(key)
    }

    /// Selecting an internal tab or following a diagnostic always reveals it.
    /// The external toggle commands decide separately whether to close it.
    pub(super) fn show_drawer(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        let previous = self.drawer_visible().then_some(self.session.drawer.tab);
        let hidden = self.layout.preset == LayoutPreset::Write;
        if hidden && key != K::CloseDrawer {
            self.layout(LayoutPreset::Split, w, cx);
        }
        let hud_closed = std::mem::take(&mut self.overlay.hud);
        if hidden && key == K::ToggleDrawer {
            self.session.drawer.open = true;
        } else {
            self.session.drawer.show(key);
        }
        self.drawer_selection_changed(previous, hud_closed, cx);
    }
    pub(super) fn show_page(&mut self, page: Page, w: &mut Window, cx: &mut Cx) {
        let previous = self.drawer_visible().then_some(self.session.drawer.tab);
        if self.layout.preset == LayoutPreset::Write {
            self.layout(LayoutPreset::Split, w, cx)
        }
        let hud_closed = std::mem::take(&mut self.overlay.hud);
        self.session.drawer.open = true;
        self.session.drawer.tab = page;
        self.drawer_selection_changed(previous, hud_closed, cx);
    }

    fn drawer_selection_changed(&self, previous: Option<Page>, hud_closed: bool, cx: &mut Cx) {
        let current = self.drawer_visible().then_some(self.session.drawer.tab);
        if current.is_some() {
            self.notify_drawer(cx);
        }
        if previous != current || hud_closed {
            cx.notify();
        }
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
                match d.tab {
                    Page::Build => self.log_row(i, base, cx),
                    Page::Problems => self.problem_row(i, base.cursor_pointer(), cx),
                    Page::Lsp => self.lsp_row(i, base, cx),
                    Page::References => self.reference_row(i, base, cx),
                }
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
            let [error, warning] = status_bar::diagnostic_colors(self.theme, *errors, *warnings);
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
                    .child(chrome::icon("error", 16., error))
                    .child(div().text_color(rgb(error)).child(errors.to_string()))
                    .child(chrome::icon("warning", 16., warning))
                    .child(div().text_color(rgb(warning)).child(warnings.to_string()))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let p = &mut s.session.drawer.problems;
                        if !p.collapsed.remove(&path) {
                            p.collapsed.insert(path.clone());
                        }
                        p.rebuild(s.session.drawer.filter);
                        s.notify_drawer(cx)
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
        let publication = d.publication;
        let build = publication.map(|(id, _)| id);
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
                                if s.session.drawer.publication == publication {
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
        let pages = [Page::Problems, Page::Build, Page::Lsp, Page::References];
        let compact = self.layout.grid.center < if self.settings.english { 546. } else { 490. };
        let track = self
            .track()
            .debug_selector(|| "drawer-track".into())
            .text_size(px(12.))
            .h(px(28.))
            .gap(px(2.))
            .children(
                pages
                    .into_iter()
                    .filter(|page| !compact || *page == d.tab)
                    .map(|page| {
                        let (key, id) = match page {
                            Page::Problems => ("drawer-problems", "drawer-first-label"),
                            Page::Build => ("drawer-log", "drawer-log-label"),
                            Page::Lsp => ("drawer-lsp", "drawer-lsp-label"),
                            Page::References => ("drawer-references", "drawer-references-label"),
                        };
                        let label = page.label(self);
                        self.pill(("drawer", page as usize), page == d.tab)
                            .debug_selector(move || key.into())
                            .h(px(24.))
                            .rounded(px(TAB_RADIUS))
                            .when(d.tab == page, |v| {
                                v.bg(rgb(self.theme.active_surface(self.ui().bg_window)))
                            })
                            .px(px(10.))
                            .justify_center()
                            .py_0()
                            .tab_index(0)
                            .aria_label(label.clone())
                            .child(div().debug_selector(move || id.into()).child(label))
                            .on_click(cx.listener(move |s, _, w, cx| s.show_page(page, w, cx)))
                    }),
            );
        let mut head = row()
            .h(px(40.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(self.ui().border_subtle))
            .px(px(typeditor_theme::contracts::PANE_PADDING_X))
            .gap_1()
            .child(track)
            .when(compact, |head| {
                let items = pages
                    .into_iter()
                    .filter(|p| *p != d.tab)
                    .map(|p| (p.label(self), p))
                    .collect();
                head.child(self.more_tools("drawer-more", 24., items, cx, Self::show_page))
            })
            .child(spacer());
        if d.tab == Page::Lsp {
            head = head.child(self.lsp_actions(cx));
        }
        if d.tab == Page::Problems {
            for (i, (label, filter)) in [("error", Severity::Error), ("warning", Severity::Warning)]
                .into_iter()
                .enumerate()
            {
                let hint = if filter == Severity::Error {
                    L::FilterErrors
                } else {
                    L::FilterWarnings
                };
                let active = d.filter == Some(filter);
                head = head.child(
                    self.tool_toggle(
                        ("filter", i),
                        active,
                        self.ui().bg_sidebar,
                        cx,
                        Some(move |s: &mut Self, _: &mut Window, cx: &mut Cx| {
                            let d = &mut s.session.drawer;
                            d.filter = (d.filter != Some(filter)).then_some(filter);
                            d.problems.rebuild(d.filter);
                            s.notify_drawer(cx)
                        }),
                    )
                    .debug_selector(move || format!("drawer-filter-{label}"))
                    .tab_index(0)
                    .icon_hint(self.settings.label(hint))
                    .size(px(24.))
                    .p_0()
                    .child(chrome::icon(label, 14., self.ui().text_secondary)),
                );
            }
        }
        if d.tab == Page::Build {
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
        let active = self.session.drawer.logs.filtered;
        let mut actions = row()
            .id("log-actions")
            .min_w_0()
            .gap_1()
            .overflow_x_scroll()
            .child(
                self.tool_toggle(
                    "filter-log",
                    active,
                    self.ui().bg_sidebar,
                    cx,
                    Some(|s: &mut Self, _: &mut Window, cx: &mut Cx| {
                        let drawer = &mut s.session.drawer;
                        drawer.logs.filtered = !drawer.logs.filtered;
                        drawer.scroll[Page::Build as usize].scroll_to_bottom();
                        s.notify_drawer(cx)
                    }),
                )
                .debug_selector(|| "filter-log".into())
                .tab_index(0)
                .icon_hint(self.settings.label(L::LogIssues))
                .size(px(24.))
                .p_0()
                .child(chrome::icon("warning", 14., self.ui().text_secondary)),
            );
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
                s.notify_drawer(cx)
            },
        ))
    }

    fn drawer_body(&self, cx: &mut Cx) -> Div {
        let d = &self.session.drawer;
        let n = d.count();
        let stale = d.tab == Page::Problems
            && self
                .session
                .project
                .as_ref()
                .is_none_or(|p| Some(p.wanted) != d.publication.map(|(id, _)| id));
        let owner = cx.weak_entity();
        col()
            .debug_selector(|| "bottom-drawer".into())
            .size_full()
            .bg(rgb(self.ui().bg_sidebar))
            .pb(px(6.))
            .child(self.drawer_header(cx))
            .when(d.tab == Page::Lsp, |v| v.child(self.lsp_summary(cx)))
            .when(d.tab == Page::References, |v| {
                v.child(self.references_summary())
            })
            .when(n == 0 || stale, |v| {
                let palette = self.theme.mode().surfaces();
                let (glyph, color, key) = if stale {
                    ("clock", palette.neutral, K::WaitingForBuild)
                } else if d.tab == Page::Problems && d.filter.is_none() {
                    ("success", palette.neutral, K::NoProblems)
                } else {
                    ("info", palette.neutral, K::NoResults)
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
                    uniform_list(("drawer-body", d.index()), n, move |range, w, cx| {
                        owner
                            .update(cx, |s, cx| s.drawer_rows(range, w, cx))
                            .unwrap_or_default()
                    })
                    .track_scroll(&d.scroll[d.index()])
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                )
            })
    }
}
