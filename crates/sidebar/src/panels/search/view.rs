use super::{
    Glyph, Replacement, Request, button, field, label,
    model::{Item, Results},
    strip,
};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{self, InputEvent, InputState},
    tooltip::Tooltip,
};
use std::ops::Range;
use typeditor_core::search::{ReplaceSpec, SearchEvent, SearchQuery};
use typeditor_theme::{
    contracts::{
        I18nBundle, PANE_PADDING_X, ROW_RADIUS, TextKey as K, ThemeMode, ThemeProvider, Translator,
    },
    tokens::{METRICS, PANE_TITLE_X, Theme},
};

type Cx<'a> = Context<'a, SearchPanel>;

pub struct SearchPanel {
    mode: ThemeMode,
    tr: I18nBundle,
    inputs: [Entity<InputState>; 4],
    _subscriptions: Vec<Subscription>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    query: SearchQuery,
    results: Results,
    expanded: bool,
    details: bool,
    preserve: bool,
    running: bool,
    replacing: bool,
    confirm: bool,
    error: Option<String>,
    summary: Option<String>,
}

impl EventEmitter<Request> for SearchPanel {}

impl SearchPanel {
    const PLACEHOLDERS: [K; 3] = [
        K::ReplaceInFiles,
        K::IncludeGlobExample,
        K::ExcludeGlobExample,
    ];

    pub(in crate::panels) fn new(
        input: Entity<InputState>,
        mode: ThemeMode,
        tr: I18nBundle,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Self {
        let [replace, include, exclude] = Self::PLACEHOLDERS
            .map(|key| cx.new(|cx| InputState::new(w, cx).placeholder(tr.text(key).to_owned())));
        let inputs = [input, replace, include, exclude];
        let subscriptions = inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                cx.subscribe_in(input, w, move |s, field, e: &InputEvent, _, cx| {
                    match e {
                        InputEvent::Change => {
                            s.confirm = false;
                            if i != 1 {
                                let value = field.read(cx).value().to_string();
                                let slot = match i {
                                    0 => &mut s.query.pattern,
                                    2 => &mut s.query.files_to_include,
                                    _ => &mut s.query.files_to_exclude,
                                };
                                if *slot != value {
                                    *slot = value;
                                    s.request(false, cx);
                                }
                            }
                        }
                        InputEvent::PressEnter { .. } if !field.read(cx).is_composing() => {
                            s.request(true, cx)
                        }
                        _ => {}
                    }
                    cx.notify();
                })
            })
            .collect();
        Self {
            mode,
            tr,
            inputs,
            _subscriptions: subscriptions,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            query: SearchQuery::default(),
            results: Results::default(),
            expanded: false,
            details: false,
            preserve: false,
            running: false,
            replacing: false,
            confirm: false,
            error: None,
            summary: None,
        }
    }

    pub(in crate::panels) fn set_style(
        &mut self,
        mode: ThemeMode,
        tr: I18nBundle,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.mode = mode;
        self.tr = tr;
        for (field, k) in self.inputs[1..].iter().zip(Self::PLACEHOLDERS) {
            field.update(cx, |s, cx| s.set_placeholder(self.text(k), w, cx));
        }
        cx.notify();
    }

    pub fn focus_query(&mut self, expanded: Option<bool>, w: &mut Window, cx: &mut Cx) {
        if let Some(expanded) = expanded {
            self.expanded = expanded;
            self.confirm = false;
        }
        self.inputs[0].update(cx, |s, cx| {
            s.focus(w, cx);
            s.select_all(w, cx);
        });
        cx.notify();
    }

    fn text(&self, k: K) -> String {
        self.tr.text(k).to_owned()
    }
    fn local(&self, zh: &str, en: &str) -> String {
        label(&self.tr, zh, en)
    }

    pub fn query(&self) -> &SearchQuery {
        &self.query
    }

    fn request(&mut self, immediate: bool, cx: &mut Cx) {
        self.summary = None;
        self.confirm = false;
        cx.emit(Request::Run { immediate });
    }

    pub fn begin(&mut self, cx: &mut Cx) {
        self.confirm = false;
        self.error = None;
        self.running = !self.query.pattern.is_empty();
        let old = self.results.clear();
        cx.background_spawn(async move { drop(old) }).detach();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    pub fn receive(&mut self, events: Vec<SearchEvent>, cx: &mut Cx) {
        let mut files = vec![];
        for event in events {
            match event {
                SearchEvent::File(file) => files.push(file),
                SearchEvent::Error(error) => self.error = Some(error),
                SearchEvent::Completed { truncated, .. } => {
                    self.running = false;
                    self.results.truncated = truncated;
                }
                SearchEvent::InvalidPattern(error) => {
                    self.running = false;
                    self.error = Some(error);
                }
                SearchEvent::Cancelled => self.running = false,
            }
        }
        self.results.append(files.into_iter());
        cx.notify();
    }

    pub fn finish_replace(&mut self, result: Result<(usize, usize), String>, cx: &mut Cx) {
        self.replacing = false;
        self.summary = Some(match result {
            Ok((n, m)) => self.local(
                &format!("已替换 {m} 个文件中的 {n} 处匹配"),
                &format!("Replaced {n} matches in {m} files"),
            ),
            Err(error) => error,
        });
        cx.notify();
    }

    fn replace(&mut self, index: Option<usize>, cx: &mut Cx) {
        if self.replacing || self.running || self.results.total == 0 {
            return;
        }
        if index.is_none() && !self.confirm {
            self.confirm = true;
            cx.notify();
            return;
        }
        let files = self.results.targets(index);
        if files.is_empty() {
            return;
        }
        self.confirm = false;
        self.replacing = true;
        self.summary = None;
        cx.emit(Request::Replace(Replacement {
            files,
            query: self.query.clone(),
            spec: ReplaceSpec {
                replacement: self.inputs[1].read(cx).value().to_string(),
                preserve_case: self.preserve,
            },
        }));
        cx.notify();
    }

    fn choose(&mut self, index: usize, w: &mut Window, cx: &mut Cx) {
        let Some(row) = self.results.rows.get(index) else {
            return;
        };
        self.results.selected = Some(index);
        w.focus(&self.focus, cx);
        if let Item::Hit(i, j) = row.item {
            let f = &self.results.files[i];
            cx.emit(Request::Open(f.path.clone(), f.matches[j].clone()));
        } else {
            self.results.toggle(index);
        }
        cx.notify();
    }

    fn escape(&mut self, cx: &mut Cx) {
        if self.confirm {
            self.confirm = false;
            cx.notify();
        } else {
            cx.emit(Request::FocusEditor);
        }
    }

    fn move_to(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        let Some(i) = self.results.select(i) else {
            return;
        };
        self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        w.focus(&self.focus, cx);
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Cx) {
        if !self.focus.is_focused(w) {
            return;
        }
        let i = self.results.selected.unwrap_or(0);
        let key = e.keystroke.key.as_str();
        if key == "escape" {
            self.escape(cx);
            return;
        }
        if self.results.rows.get(i).is_none() {
            return;
        }
        match key {
            "up" if i == 0 => self.focus_query(None, w, cx),
            "up" => self.move_to(i - 1, w, cx),
            "down" => self.move_to(i + 1, w, cx),
            "home" => self.move_to(0, w, cx),
            "end" => self.move_to(self.results.rows.len() - 1, w, cx),
            "enter" => self.choose(i, w, cx),
            "delete" | "backspace" => {
                self.confirm = false;
                self.results.dismiss(i);
            }
            "left" | "right" => {
                if let Some(target) = self.results.horizontal(i, key == "right") {
                    self.move_to(target, w, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn tool(&self, id: &'static str, icon: Glyph, hint: String, active: bool) -> Stateful<Div> {
        button(id, icon, hint, active, self.mode)
    }
    fn header(&self, cx: &Cx) -> Div {
        let ui = *Theme::new(self.mode).ui();
        let tree = self.results.tree;
        let expand = !self.results.closed.is_empty();
        strip()
            .h(px(METRICS.toolbar_height))
            .pl(px(PANE_TITLE_X))
            .pr(px(PANE_PADDING_X))
            .gap(px(2.))
            .debug_selector(|| "sidebar-header".into())
            .border_b_1()
            .border_color(rgb(ui.border_subtle))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .debug_selector(|| "sidebar-title".into())
                    .child(self.text(K::SidebarSearch)),
            )
            .child(
                self.tool(
                    "search-refresh",
                    Glyph::Refresh,
                    self.text(K::Refresh),
                    false,
                )
                .size(px(24.))
                .on_click(cx.listener(|s, _, _, cx| s.request(true, cx))),
            )
            .child(
                self.tool(
                    "search-clear",
                    Glyph::Clear,
                    self.text(K::ClearSearch),
                    false,
                )
                .size(px(24.))
                .on_click(cx.listener(|s, _, w, cx| {
                    s.query.pattern.clear();
                    s.inputs[0].update(cx, |i, cx| i.set_value("", w, cx));
                    s.request(true, cx);
                    s.focus_query(None, w, cx);
                })),
            )
            .child(
                self.tool(
                    "search-layout",
                    if tree { Glyph::List } else { Glyph::Tree },
                    self.text(K::ToggleTreeList),
                    false,
                )
                .size(px(24.))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.results.toggle_layout();
                    cx.notify();
                })),
            )
            .child(
                self.tool(
                    "search-fold",
                    if expand {
                        Glyph::ExpandAll
                    } else {
                        Glyph::CollapseAll
                    },
                    self.text(if expand { K::ExpandAll } else { K::CollapseAll }),
                    false,
                )
                .size(px(24.))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.results.toggle_all();
                    cx.notify();
                })),
            )
    }

    fn query_row(&self, cx: &Cx) -> Div {
        let mut query = field(&self.inputs[0], self.mode, "search-query");
        for (id, mark, k, on) in [
            ("search-case", "Aa", K::MatchCase, self.query.case_sensitive),
            ("search-word", "ab", K::WholeWord, self.query.whole_word),
            ("search-regex", ".*", K::UseRegex, self.query.use_regex),
        ] {
            query = query.child(self.tool(id, Glyph::Text(mark), self.text(k), on).on_click(
                cx.listener(move |s, _, _, cx| {
                    let flag = match k {
                        K::MatchCase => &mut s.query.case_sensitive,
                        K::WholeWord => &mut s.query.whole_word,
                        _ => &mut s.query.use_regex,
                    };
                    *flag = !*flag;
                    s.request(true, cx);
                }),
            ));
        }
        strip().child(query)
    }

    fn replacement_row(&self, cx: &Cx) -> Div {
        strip()
            .gap(px(2.))
            .child(
                field(&self.inputs[1], self.mode, "search-replacement").child(
                    self.tool(
                        "search-preserve",
                        Glyph::Text("AB"),
                        self.text(K::PreserveCase),
                        self.preserve,
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.preserve = !s.preserve;
                        s.confirm = false;
                        cx.notify();
                    })),
                ),
            )
            .child(
                self.tool(
                    "search-replace-all",
                    Glyph::ReplaceAll,
                    self.text(K::ReplaceAll),
                    false,
                )
                .when(
                    self.running || self.replacing || self.results.total == 0,
                    |d| d.cursor_default(),
                )
                .on_click(cx.listener(|s, _, _, cx| s.replace(None, cx))),
            )
    }

    fn search_fields(&self, cx: &Cx) -> Div {
        let query = self.query_row(cx);
        let expand = self
            .tool(
                "search-expand",
                if self.expanded {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronRight
                },
                self.text(K::ReplaceInFiles),
                false,
            )
            .h_auto()
            .self_stretch()
            .aria_expanded(self.expanded)
            .on_click(cx.listener(|s, _, w, cx| {
                s.expanded = !s.expanded;
                s.confirm = false;
                if !s.expanded && s.inputs[1].focus_handle(cx).is_focused(w) {
                    s.focus_query(None, w, cx);
                }
                cx.notify();
            }));
        let fields = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .child(query)
            .when(self.expanded, |d| d.child(self.replacement_row(cx)));
        strip().child(expand).child(fields)
    }

    fn status_row(&self, cx: &Cx) -> Div {
        let ui = *Theme::new(self.mode).ui();
        let details = self
            .tool(
                "search-details",
                Glyph::Details,
                self.local("搜索详细信息", "Search Details"),
                self.details,
            )
            .on_click(cx.listener(|s, _, w, cx| {
                s.details = !s.details;
                if !s.details
                    && s.inputs[2..]
                        .iter()
                        .any(|i| i.focus_handle(cx).is_focused(w))
                {
                    s.focus_query(None, w, cx);
                }
                cx.notify();
            }));
        let n = self.results.total;
        let m = self.results.files.len();
        let summary = if self.running || self.replacing {
            format!("{n} …")
        } else if n > 0 {
            self.local(
                &format!("{n} 个结果，分布在 {m} 个文件中"),
                &format!("{n} results in {m} files"),
            )
        } else if self.query.pattern.is_empty() || self.error.is_some() {
            String::new()
        } else {
            self.text(K::NoSearchResults)
        };
        strip()
            .gap(px(4.))
            .text_size(px(12.))
            .text_color(rgb(ui.text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "search-count".into())
                    .child(summary),
            )
            .when(self.results.truncated, |d| {
                d.child(
                    div()
                        .rounded(px(ROW_RADIUS))
                        .px(px(4.))
                        .bg(rgb(ui.bg_elevated))
                        .child(self.local("已截断", "Limited")),
                )
            })
            .child(details)
    }

    fn with_filters(&self, controls: Div, cx: &Cx) -> Div {
        let ui = *Theme::new(self.mode).ui();
        let caption = |k| {
            div()
                .text_size(px(12.))
                .text_color(rgb(ui.text_secondary))
                .child(self.text(k))
        };
        controls
            .child(caption(K::FilesToInclude))
            .child(
                strip().child(
                    field(&self.inputs[2], self.mode, "search-include").child(
                        self.tool(
                            "search-open",
                            Glyph::OpenEditors,
                            self.text(K::OnlyOpenEditors),
                            self.query.only_open_files,
                        )
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.query.only_open_files = !s.query.only_open_files;
                            s.request(true, cx);
                        })),
                    ),
                ),
            )
            .child(caption(K::FilesToExclude))
            .child(
                strip().child(
                    field(&self.inputs[3], self.mode, "search-exclude").child(
                        self.tool(
                            "search-ignore",
                            Glyph::Ignore,
                            self.text(K::UseIgnoreFiles),
                            self.query.use_ignore_files,
                        )
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.query.use_ignore_files = !s.query.use_ignore_files;
                            s.request(true, cx);
                        })),
                    ),
                ),
            )
    }

    fn confirmation_row(&self, cx: &Cx) -> Div {
        let n = self.results.total;
        let m = self.results.files.len();
        strip()
            .gap(px(4.))
            .text_size(px(12.))
            .child(div().min_w_0().flex_1().child(self.local(
                &format!("替换 {m} 个文件中的 {n} 处匹配？"),
                &format!("Replace {n} matches in {m} files?"),
            )))
            .child(
                self.tool("search-confirm", Glyph::Check, self.text(K::Confirm), true)
                    .on_click(cx.listener(|s, _, _, cx| s.replace(None, cx))),
            )
            .child(
                self.tool("search-cancel", Glyph::Close, self.text(K::Cancel), false)
                    .on_click(cx.listener(|s, _, _, cx| s.escape(cx))),
            )
    }

    fn controls(&self, cx: &Cx) -> Div {
        let ui = *Theme::new(self.mode).ui();
        let mut controls = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(4.))
            .mx(px(PANE_PADDING_X))
            .child(self.search_fields(cx))
            .child(self.status_row(cx))
            .when(self.details, |d| self.with_filters(d, cx))
            .when(self.confirm, |d| d.child(self.confirmation_row(cx)));
        for (message, color) in [
            (&self.summary, ui.text_secondary),
            (&self.error, ui.diagnostic_error),
        ] {
            if let Some(message) = message {
                let hint = message.clone();
                controls = controls.child(
                    div()
                        .id(("search-message", color as usize))
                        .text_size(px(12.))
                        .truncate()
                        .text_color(rgb(color))
                        .child(message.lines().last().unwrap_or_default().to_owned())
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
                );
            }
        }
        controls
    }

    fn visible(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Cx) -> Vec<AnyElement> {
        let ui = *Theme::new(self.mode).ui();
        let palette = self.mode.surfaces();
        range
            .filter_map(|index| {
                let row = self.results.rows.get(index)?;
                let selected = self.results.selected == Some(index);
                let hit = matches!(row.item, Item::Hit(..));
                let path = self.results.path(&row.item);
                let mut line = strip()
                    .id(("workspace-result", index))
                    .group("workspace-result")
                    .debug_selector(move || format!("workspace-result-{index}"))
                    .w_full()
                    .h(px(26.))
                    .gap(px(4.))
                    .rounded(px(ROW_RADIUS))
                    .cursor_pointer()
                    .pl(px(4. + 14. * row.depth.min(5) as f32))
                    .pr(px(4.))
                    .when(selected, |d| {
                        d.bg(rgb(palette.active_bg(ui.bg_sidebar)))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!selected, |d| d.hover(move |d| d.bg(rgb(ui.bg_elevated))))
                    .on_click(cx.listener(move |s, _, w, cx| s.choose(index, w, cx)));
                if !hit {
                    let closed = self.results.closed.contains(path);
                    let arrow = if closed {
                        Glyph::ChevronRight
                    } else {
                        Glyph::ChevronDown
                    };
                    line = line
                        .aria_expanded(!closed)
                        .child(arrow.render(ui.text_secondary));
                }
                let muted = || div().text_color(rgb(ui.text_secondary)).text_size(px(11.5));
                let hint = match &row.item {
                    Item::Folder(dir, start) => {
                        line = line.child(Glyph::Folder.render(ui.text_secondary)).child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(dir[*start..].trim_end_matches('/').to_owned()),
                        );
                        path.to_owned()
                    }
                    Item::File(i) => {
                        let file = &self.results.files[*i];
                        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                        line = line
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .child(name.to_owned()),
                            )
                            .when(!self.results.tree && !folder.is_empty(), |d| {
                                d.child(muted().min_w_0().truncate().child(folder.to_owned()))
                            })
                            .child(div().flex_1())
                            .child(
                                muted()
                                    .flex_shrink_0()
                                    .px(px(4.))
                                    .rounded(px(ROW_RADIUS))
                                    .bg(rgb(ui.bg_editor))
                                    .child(file.matches.len().to_string()),
                            );
                        path.to_owned()
                    }
                    Item::Hit(i, j) => {
                        let m = &self.results.files[*i].matches[*j];
                        let r = m.match_in_preview.clone();
                        let start = m.line_text[..r.start]
                            .char_indices()
                            .rev()
                            .nth(4)
                            .map_or(0, |(i, _)| i);
                        let start = start
                            + (m.line_text[start..r.start].len()
                                - m.line_text[start..r.start].trim_start().len());
                        let highlight = HighlightStyle {
                            color: Some(rgb(palette.blue).into()),
                            font_weight: Some(FontWeight::SEMIBOLD),
                            ..Default::default()
                        };
                        let text = StyledText::new(m.line_text[start..].to_owned())
                            .with_highlights([(r.start - start..r.end - start, highlight)]);
                        line = line
                            .child(muted().flex_shrink_0().child(m.line_number.to_string()))
                            .child(div().min_w_0().flex_1().truncate().child(text));
                        m.line_text.clone()
                    }
                };
                if !matches!(row.item, Item::Folder(..)) {
                    let actions = strip()
                        .when(!selected, |d| {
                            d.invisible()
                                .group_hover("workspace-result", |d| d.visible())
                        })
                        .when(self.expanded && !self.running && !self.replacing, |d| {
                            d.child(
                                self.tool(
                                    "search-replace-row",
                                    if hit {
                                        Glyph::Replace
                                    } else {
                                        Glyph::ReplaceAll
                                    },
                                    if hit {
                                        self.local("替换匹配项", "Replace Match")
                                    } else {
                                        self.local("在文件中替换", "Replace in File")
                                    },
                                    false,
                                )
                                .debug_selector(move || format!("search-replace-{index}"))
                                .on_click(cx.listener(
                                    move |s, _, _, cx| {
                                        cx.stop_propagation();
                                        s.replace(Some(index), cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            self.tool(
                                "search-dismiss",
                                Glyph::Close,
                                if hit {
                                    self.local("忽略匹配项", "Dismiss Match")
                                } else {
                                    self.local("忽略文件", "Dismiss File")
                                },
                                false,
                            )
                            .debug_selector(move || format!("search-dismiss-{index}"))
                            .on_click(cx.listener(
                                move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    s.confirm = false;
                                    s.results.dismiss(index);
                                    cx.notify();
                                },
                            )),
                        );
                    line = line.child(actions);
                }
                Some(
                    line.tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let ui = *Theme::new(self.mode).ui();
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap(px(6.))
            .pb(px(PANE_PADDING_X))
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(rgb(ui.text_primary))
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(cx.listener(Self::key))
            .capture_action(cx.listener(|s, _: &input::MoveDown, w, cx| {
                if s.inputs.iter().any(|i| i.read(cx).is_composing()) {
                    cx.propagate();
                    return;
                }
                s.move_to(s.results.selected.unwrap_or_default(), w, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|s, _: &input::Escape, _, cx| {
                if s.inputs.iter().any(|i| i.read(cx).is_composing()) {
                    cx.propagate();
                    return;
                }
                s.escape(cx);
                cx.stop_propagation();
            }))
            .child(self.header(cx))
            .child(self.controls(cx))
            .when(!self.results.rows.is_empty(), |d| {
                d.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .ml(px(4.))
                        .mr(px(PANE_PADDING_X))
                        .child(
                            uniform_list(
                                "search-results",
                                self.results.rows.len(),
                                cx.processor(Self::visible),
                            )
                            .track_scroll(&self.scroll)
                            .size_full(),
                        )
                        .child(typeditor_theme::vertical_scrollbar!(
                            "search-scroll",
                            &self.scroll,
                            ui.text_muted
                        )),
                )
            })
    }
}
