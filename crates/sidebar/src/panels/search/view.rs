use super::{
    Glyph, Replacement, Request, field,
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
    ui::{
        BadgeTone, BannerStyle, BannerTone, ButtonVariant, ControlSize, TextSize, UiBadge,
        UiBanner, UiButton, UiDisclosure, UiToggle,
    },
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
    replace_result: Option<Result<(usize, usize), String>>,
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
            replace_result: None,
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
    fn match_summary(&self, key: K, count: usize, files: usize) -> String {
        self.tr
            .text(key)
            .replace("{count}", &count.to_string())
            .replace("{files}", &files.to_string())
    }

    pub fn query(&self) -> &SearchQuery {
        &self.query
    }

    fn request(&mut self, immediate: bool, cx: &mut Cx) {
        self.replace_result = None;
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
        self.replace_result = Some(result);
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
        self.replace_result = None;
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

    fn action(&self, id: &'static str, icon: &'static str, key: K) -> UiButton {
        UiButton::new(
            id,
            self.mode,
            Theme::new(self.mode).ui().bg_sidebar,
            self.text(key),
        )
        .size(ControlSize::Sm)
        .icon_only(icon)
    }

    fn input_toggle(&self, id: &'static str, icon: Glyph, key: K, active: bool) -> Stateful<Div> {
        let ui = *Theme::new(self.mode).ui();
        let hint = self.text(key);
        let toggle =
            UiToggle::new(id, self.mode, ui.bg_sidebar, hint.clone(), active).size(ControlSize::Sm);
        let toggle = if let Some(name) = icon.name() {
            toggle.icon_only(name).build()
        } else {
            toggle
                .frame()
                .px_0()
                .child(icon.render(ui.text_secondary))
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
        };
        search_control(toggle.size(px(22.)), id)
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
                search_control(
                    self.action("search-refresh", "retry", K::Refresh).build(),
                    "search-refresh",
                )
                .on_click(cx.listener(|s, _, _, cx| s.request(true, cx))),
            )
            .child(
                search_control(
                    self.action("search-clear", "clear-search", K::ClearSearch)
                        .build(),
                    "search-clear",
                )
                .on_click(cx.listener(|s, _, w, cx| {
                    s.query.pattern.clear();
                    s.inputs[0].update(cx, |i, cx| i.set_value("", w, cx));
                    s.request(true, cx);
                    s.focus_query(None, w, cx);
                })),
            )
            .child(
                search_control(
                    self.action(
                        "search-layout",
                        if tree { "list" } else { "tree" },
                        K::ToggleTreeList,
                    )
                    .build(),
                    "search-layout",
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.results.toggle_layout();
                    cx.notify();
                })),
            )
            .child(
                search_control(
                    self.action(
                        "search-fold",
                        if expand {
                            "expand-selected"
                        } else {
                            "collapse-all"
                        },
                        if expand { K::ExpandAll } else { K::CollapseAll },
                    )
                    .build(),
                    "search-fold",
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.results.toggle_all();
                    cx.notify();
                })),
            )
    }

    fn query_row(&self, cx: &Cx) -> Div {
        let mut query = field(&self.inputs[0], self.mode, "search-query", cx);
        for (id, mark, k, on) in [
            ("search-case", "Aa", K::MatchCase, self.query.case_sensitive),
            ("search-word", "ab", K::WholeWord, self.query.whole_word),
            ("search-regex", ".*", K::UseRegex, self.query.use_regex),
        ] {
            query = query.child(self.input_toggle(id, Glyph::Text(mark), k, on).on_click(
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
        let enabled = !self.running && !self.replacing && self.results.total > 0;
        let id = "search-replace-all";
        let replace_all = self.action(id, "replace-all", K::ReplaceAll);
        let replace_all = if enabled {
            replace_all
        } else {
            replace_all.disabled(self.text(K::Disabled))
        };
        let replace_all = search_control(replace_all.build().size(px(22.)), id)
            .when(enabled, |d| {
                d.on_click(cx.listener(|s, _, _, cx| s.replace(None, cx)))
            });
        strip()
            .gap(px(2.))
            .child(
                field(&self.inputs[1], self.mode, "search-replacement", cx).child(
                    self.input_toggle(
                        "search-preserve",
                        Glyph::Text("AB"),
                        K::PreserveCase,
                        self.preserve,
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.preserve = !s.preserve;
                        s.confirm = false;
                        cx.notify();
                    })),
                ),
            )
            .child(replace_all)
    }

    fn search_fields(&self, cx: &Cx) -> Div {
        let query = self.query_row(cx);
        let host = Theme::new(self.mode).ui().bg_sidebar;
        let expand = search_control(
            UiDisclosure::new(
                "search-expand",
                self.mode,
                host,
                self.text(K::ReplaceInFiles),
                self.expanded,
            )
            .size(ControlSize::Sm)
            .build()
            .w(px(22.))
            .h_auto()
            .self_stretch(),
            "search-expand",
        )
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
        let hint = self.text(K::SearchDetails);
        let details = search_control(
            UiDisclosure::new(
                "search-details",
                self.mode,
                ui.bg_sidebar,
                hint.clone(),
                self.details,
            )
            .size(ControlSize::Sm)
            .frame()
            .size(px(22.))
            .px_0()
            .child(Glyph::Details.render(ui.text_secondary))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
            "search-details",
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
            self.match_summary(K::SearchSummary, n, m)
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
                    UiBadge::new(
                        self.mode,
                        ui.bg_sidebar,
                        BadgeTone::Neutral,
                        self.text(K::SearchLimited),
                    )
                    .build()
                    .h(px(18.)),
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
                    field(&self.inputs[2], self.mode, "search-include", cx).child(
                        self.input_toggle(
                            "search-open",
                            Glyph::OpenEditors,
                            K::OnlyOpenEditors,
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
                    field(&self.inputs[3], self.mode, "search-exclude", cx).child(
                        self.input_toggle(
                            "search-ignore",
                            Glyph::Ignore,
                            K::UseIgnoreFiles,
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
            .child(div().min_w_0().flex_1().child(self.match_summary(
                K::ConfirmReplaceMatches,
                n,
                m,
            )))
            .child(
                search_control(
                    self.action("search-confirm", "check", K::Confirm)
                        .variant(ButtonVariant::Primary)
                        .build()
                        .size(px(22.)),
                    "search-confirm",
                )
                .on_click(cx.listener(|s, _, _, cx| s.replace(None, cx))),
            )
            .child(
                search_control(
                    self.action("search-cancel", "close", K::Cancel)
                        .build()
                        .size(px(22.)),
                    "search-cancel",
                )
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
        let summary = self.replace_result.as_ref().map(|result| match result {
            Ok((count, files)) => (
                self.match_summary(K::SearchReplaced, *count, *files),
                BannerTone::Success,
            ),
            Err(error) => (error.clone(), BannerTone::Error),
        });
        for (message, id_color) in [
            (summary, ui.text_secondary),
            (
                self.error.clone().map(|error| (error, BannerTone::Error)),
                ui.diagnostic_error,
            ),
        ] {
            if let Some((message, tone)) = message {
                controls = controls.child(
                    UiBanner::new(self.mode, ui.bg_sidebar, tone, BannerStyle::InlineStrip)
                        .build(
                            div()
                                .truncate()
                                .child(message.lines().last().unwrap_or_default().to_owned()),
                        )
                        .id(("search-message", id_color as usize))
                        .min_h(px(18.))
                        .py_0()
                        .text_size(px(12.))
                        .tooltip(move |w, cx| Tooltip::new(message.clone()).build(w, cx)),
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
                    let host = if selected {
                        palette.active_bg(ui.bg_sidebar)
                    } else {
                        ui.bg_sidebar
                    };
                    line = line.child(
                        UiDisclosure::new(
                            "workspace-result-disclosure",
                            self.mode,
                            host,
                            path.to_owned(),
                            !self.results.closed.contains(path),
                        )
                        .size(ControlSize::Sm)
                        .build()
                        .size(px(14.))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.choose(index, w, cx);
                        })),
                    );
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
                                UiBadge::new(
                                    self.mode,
                                    ui.bg_sidebar,
                                    BadgeTone::Neutral,
                                    file.matches.len().to_string(),
                                )
                                .text_size(TextSize::Xs)
                                .tnum()
                                .build()
                                .h(px(18.)),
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
                    let reveal = |button: Stateful<Div>| {
                        button.when(!selected, |d| {
                            d.opacity(0.)
                                .focus(|d| d.opacity(1.))
                                .group_hover("workspace-result", |d| d.opacity(1.))
                        })
                    };
                    let actions = strip()
                        .when(self.expanded && !self.running && !self.replacing, |d| {
                            d.child(reveal(
                                self.action(
                                    "search-replace-row",
                                    if hit { "replace" } else { "replace-all" },
                                    if hit {
                                        K::ReplaceMatch
                                    } else {
                                        K::ReplaceInFile
                                    },
                                )
                                .build()
                                .size(px(22.))
                                .debug_selector(move || format!("search-replace-{index}"))
                                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                                .on_click(cx.listener(
                                    move |s, _, _, cx| {
                                        cx.stop_propagation();
                                        s.replace(Some(index), cx);
                                    },
                                )),
                            ))
                        })
                        .child(reveal(
                            self.action(
                                "search-dismiss",
                                "close",
                                if hit { K::DismissMatch } else { K::DismissFile },
                            )
                            .build()
                            .size(px(22.))
                            .debug_selector(move || format!("search-dismiss-{index}"))
                            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            .on_click(cx.listener(
                                move |s, e: &ClickEvent, w, cx| {
                                    cx.stop_propagation();
                                    s.confirm = false;
                                    s.results.dismiss(index);
                                    if e.is_keyboard() {
                                        w.focus(&s.focus, cx);
                                    }
                                    cx.notify();
                                },
                            )),
                        ));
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

fn search_control(control: Stateful<Div>, id: &'static str) -> Stateful<Div> {
    control
        .debug_selector(move || id.into())
        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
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
