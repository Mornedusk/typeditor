//! Workspace search owns its inputs and a virtual projection of the reviewed
//! matches. Only the shell knows about projects, editors and background jobs.
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{self, Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};
use typeditor_core::search::{
    FileSearchResult, ReplaceSpec, SearchEvent, SearchMatch, SearchQuery,
};
use typeditor_theme::{
    contracts::{
        BUTTON_RADIUS, I18nBundle, Locale, PANE_PADDING_X, ROW_RADIUS, TextKey as K, ThemeMode,
        ThemeProvider, Translator,
    },
    tokens::{METRICS, PANE_TITLE_X, Theme},
};

type Cx<'a> = Context<'a, SearchPanel>;
type File = Arc<FileSearchResult>;

#[derive(Clone)]
pub struct Replacement {
    pub files: Vec<File>,
    pub query: SearchQuery,
    pub spec: ReplaceSpec,
}

pub enum Request {
    Run { immediate: bool },
    Open(PathBuf, SearchMatch),
    Replace(Replacement),
    FocusEditor,
}

// Missing search-specific catalog entries fall back like the built-in bundle.
pub fn label(tr: &I18nBundle, zh: &str, en: &str) -> String {
    if matches!(tr.locale(), Locale::EnUs) {
        en
    } else {
        zh
    }
    .into()
}

fn strip() -> Div {
    div().flex().items_center().min_w_0().flex_shrink_0()
}

/// Resolve focus while laying out the field, including the first frame of a
/// newly mounted Find bar where the input may already hold keyboard focus.
#[derive(IntoElement)]
struct Field {
    input: Entity<InputState>,
    mode: ThemeMode,
    frame: Div,
}
impl ParentElement for Field {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.frame.extend(children);
    }
}
impl RenderOnce for Field {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        typeditor_theme::tokens::interactive_field_border(
            self.frame,
            self.input.entity_id(),
            self.mode,
            self.input.focus_handle(cx).is_focused(w),
        )
    }
}

pub fn field(
    input: &Entity<InputState>,
    mode: ThemeMode,
    selector: &'static str,
) -> impl IntoElement + ParentElement + use<> {
    let theme = Theme::new(mode);
    let frame = strip()
        .debug_selector(move || selector.into())
        .px(px(2.))
        .py(px(1.))
        .flex_1()
        .h(px(28.))
        .rounded(px(BUTTON_RADIUS))
        .bg(rgb(theme.ui().bg_elevated))
        .child(
            div().min_w_0().flex_1().overflow_hidden().child(
                Input::new(input)
                    .small()
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .px(px(3.))
                    .py_0(),
            ),
        );
    Field {
        input: input.clone(),
        mode,
        frame,
    }
}

// Keep the shell's asset coverage test exhaustive as either search surface grows.
macro_rules! search_icons {
    ($($icon:ident => $name:literal,)+) => {
        #[derive(Clone, Copy)]
        pub enum Glyph {
            Text(&'static str),
            $($icon,)+
        }

        impl Glyph {
            pub const SVG_PATHS: &'static [&'static str] = &[$(concat!("icons/", $name, ".svg"),)+];

            fn render(self, icon_color: u32) -> AnyElement {
                let path = match self {
                    Self::Text(text) => return text_glyph(text, icon_color),
                    $(Self::$icon => concat!("icons/", $name, ".svg"),)+
                };
                svg_glyph(path, icon_color).into_any_element()
            }
        }
    };
}

search_icons! {
    Refresh => "retry",
    Clear => "clear-search",
    Tree => "tree",
    List => "list",
    ExpandAll => "expand-selected",
    CollapseAll => "collapse-all",
    ChevronRight => "chevron-right",
    ChevronDown => "chevron-down",
    Details => "more-horizontal",
    OpenEditors => "open-editors",
    Ignore => "ignore",
    Folder => "folder",
    Up => "up",
    Down => "down",
    Selection => "selection",
    Replace => "replace",
    ReplaceAll => "replace-all",
    Check => "check",
    Close => "close",
}

// GPUI skips SVG paint unless the element itself has a text color.
fn svg_glyph(path: &'static str, icon_color: u32) -> Svg {
    svg()
        .path(path)
        .size(px(14.))
        .flex_shrink_0()
        .text_color(rgb(icon_color))
}

fn text_glyph(text: &'static str, color: u32) -> AnyElement {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(color))
        .font_weight(FontWeight::SEMIBOLD)
        .when(text == "ab", |d| d.underline())
        .child(text)
        .into_any_element()
}

pub fn button(
    id: &'static str,
    icon: Glyph,
    hint: String,
    active: bool,
    mode: ThemeMode,
) -> Stateful<Div> {
    let theme = Theme::new(mode);
    let ui = *theme.ui();
    let button = strip()
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .aria_label(hint.clone())
        .debug_selector(move || id.into())
        .size(px(22.))
        .justify_center()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
        .rounded(px(BUTTON_RADIUS))
        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
        .child(icon.render(ui.text_secondary));
    typeditor_theme::tokens::toggle_frame(button, mode, ui.bg_sidebar, active)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Folder(Arc<str>, usize),
    File(usize),
    Hit(usize, usize),
}

#[derive(Debug)]
struct Row {
    depth: usize,
    item: Item,
}

#[derive(Default)]
struct Folder {
    path: Arc<str>,
    children: BTreeMap<String, Folder>,
    files: Vec<usize>,
}

fn insert_sorted(order: &mut Vec<usize>, files: &[File], id: usize) -> usize {
    let index = order.partition_point(|&i| files[i].rel_path <= files[id].rel_path);
    order.insert(index, id);
    index
}

fn file_rows(
    id: usize,
    file: &File,
    depth: usize,
    closed: &HashSet<Arc<str>>,
    rows: &mut Vec<Row>,
) {
    rows.push(Row {
        depth,
        item: Item::File(id),
    });
    if !closed.contains(file.rel_path.as_str()) {
        rows.extend((0..file.matches.len()).map(|j| Row {
            depth: depth + 1,
            item: Item::Hit(id, j),
        }));
    }
}

impl Folder {
    fn insert(&mut self, files: &[File], id: usize) {
        let mut folder = self;
        let path = &files[id].rel_path;
        let mut start = 0;
        for (end, _) in path.match_indices('/') {
            let part = &path[start..end];
            if !folder.children.contains_key(part) {
                folder.children.insert(
                    part.to_owned(),
                    Folder {
                        path: Arc::from(&path[..=end]),
                        ..Default::default()
                    },
                );
            }
            folder = folder.children.get_mut(part).expect("inserted folder");
            start = end + 1;
        }
        insert_sorted(&mut folder.files, files, id);
    }

    fn flatten(
        &self,
        depth: usize,
        files: &[File],
        closed: &HashSet<Arc<str>>,
        rows: &mut Vec<Row>,
    ) {
        for child in self.children.values() {
            let mut child = child;
            while child.files.is_empty() && child.children.len() == 1 {
                let Some((_, next)) = child.children.first_key_value() else {
                    break;
                };
                child = next;
            }
            rows.push(Row {
                depth,
                item: Item::Folder(child.path.clone(), self.path.len()),
            });
            if !closed.contains(&child.path) {
                child.flatten(depth + 1, files, closed, rows);
            }
        }
        for &i in &self.files {
            file_rows(i, &files[i], depth, closed, rows);
        }
    }
}

#[derive(Default)]
struct Results {
    // Arrival indices stay stable while streaming. Only the sorted indexes
    // move, so keyboard selection and folder membership survive insertions.
    files: Vec<File>,
    order: Vec<usize>,
    folders: Option<Folder>,
    rows: Vec<Row>,
    closed: HashSet<Arc<str>>,
    selected: Option<usize>,
    tree: bool,
    total: usize,
    truncated: bool,
}

impl Results {
    // Return the retired projection to drop on the background executor.
    fn clear(&mut self) -> Self {
        std::mem::replace(
            self,
            Self {
                tree: self.tree,
                ..Self::default()
            },
        )
    }

    fn path<'a>(&'a self, item: &'a Item) -> &'a str {
        match item {
            Item::Folder(path, _) => path,
            Item::File(i) | Item::Hit(i, _) => &self.files[*i].rel_path,
        }
    }

    fn project(&mut self) {
        let selected = self
            .selected
            .and_then(|i| self.rows.get(i))
            .map(|r| r.item.clone());
        self.rows.clear();
        if self.tree {
            let root = self.folders.get_or_insert_with(|| {
                let mut root = Folder::default();
                for &id in &self.order {
                    root.insert(&self.files, id);
                }
                root
            });
            root.flatten(0, &self.files, &self.closed, &mut self.rows);
        } else {
            for &id in &self.order {
                file_rows(id, &self.files[id], 0, &self.closed, &mut self.rows);
            }
        }
        self.selected = selected
            .and_then(|id| self.rows.iter().position(|r| r.item == id))
            .or_else(|| {
                self.selected
                    .and_then(|i| self.rows.len().checked_sub(1).map(|last| i.min(last)))
            });
    }

    fn append(&mut self, files: impl Iterator<Item = FileSearchResult>) {
        let first = self.files.len();
        let mut tail = !self.tree;
        for file in files {
            self.total += file.matches.len();
            let id = self.files.len();
            self.files.push(Arc::new(file));
            tail &= insert_sorted(&mut self.order, &self.files, id) == id;
            if let Some(root) = &mut self.folders {
                root.insert(&self.files, id);
            }
        }
        if self.files.len() == first {
            return;
        }
        if tail {
            for id in first..self.files.len() {
                file_rows(id, &self.files[id], 0, &self.closed, &mut self.rows);
            }
        } else {
            self.project();
        }
    }

    fn toggle(&mut self, index: usize) {
        let key = match &self.rows[index].item {
            Item::Folder(k, _) => k.clone(),
            Item::File(i) => Arc::from(self.files[*i].rel_path.as_str()),
            Item::Hit(..) => return,
        };
        if !self.closed.remove(&key) {
            self.closed.insert(key);
        }
        self.project();
    }

    fn toggle_all(&mut self) {
        if self.closed.is_empty() {
            self.closed
                .extend(self.files.iter().map(|f| Arc::from(f.rel_path.as_str())));
            self.closed
                .extend(self.rows.iter().filter_map(|r| match &r.item {
                    Item::Folder(k, _) => Some(k.clone()),
                    _ => None,
                }));
        } else {
            self.closed.clear();
        }
        self.project();
    }

    // The remaining file batches are the replacement allowlist. Collapsing
    // changes only rows. Dismissing removes the exact original byte range.
    fn dismiss(&mut self, index: usize) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let i = match row.item {
            Item::Folder(..) => return,
            Item::File(i) => i,
            Item::Hit(i, j) => {
                Arc::make_mut(&mut self.files[i]).matches.remove(j);
                self.total -= 1;
                if !self.files[i].matches.is_empty() {
                    self.project();
                    return;
                }
                i
            }
        };
        let removed = self.files.swap_remove(i);
        self.total -= removed.matches.len();
        self.closed.remove(removed.rel_path.as_str());
        self.order.retain(|&id| id != i);
        if let Some(moved) = self.order.iter_mut().find(|id| **id == self.files.len()) {
            *moved = i;
        }
        self.folders = None;
        self.rows.clear();
        self.project();
    }

    fn targets(&self, index: Option<usize>) -> Vec<File> {
        match index.map(|i| self.rows.get(i).map(|row| &row.item)) {
            None => self
                .order
                .iter()
                .map(|&id| self.files[id].clone())
                .collect(),
            Some(Some(Item::File(i))) => vec![self.files[*i].clone()],
            Some(Some(Item::Hit(i, j))) => {
                let file = &self.files[*i];
                vec![Arc::new(FileSearchResult {
                    path: file.path.clone(),
                    rel_path: file.rel_path.clone(),
                    content_digest: file.content_digest,
                    matches: vec![file.matches[*j].clone()],
                })]
            }
            _ => vec![],
        }
    }
}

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

    pub(super) fn new(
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

    pub(super) fn set_style(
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
        if self.results.rows.is_empty() {
            return;
        }
        let i = i.min(self.results.rows.len() - 1);
        self.results.selected = Some(i);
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
        let Some(row) = self.results.rows.get(i) else {
            return;
        };
        let depth = row.depth;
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
                let closed = self.results.closed.contains(self.results.path(&row.item));
                if !matches!(row.item, Item::Hit(..)) && (key == "right") == closed {
                    self.results.toggle(i);
                } else if key == "left"
                    && let Some(parent) =
                        self.results.rows[..i].iter().rposition(|r| r.depth < depth)
                {
                    self.move_to(parent, w, cx);
                } else if key == "right"
                    && self
                        .results
                        .rows
                        .get(i + 1)
                        .is_some_and(|r| r.depth > depth)
                {
                    self.move_to(i + 1, w, cx);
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
                    s.results.tree = !s.results.tree;
                    s.results.project();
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

    fn controls(&self, cx: &Cx) -> Div {
        let field_at = |i: usize| {
            field(
                &self.inputs[i],
                self.mode,
                [
                    "search-query",
                    "search-replacement",
                    "search-include",
                    "search-exclude",
                ][i],
            )
        };
        let mut query = field_at(0);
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
        let ui = *Theme::new(self.mode).ui();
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
        let mut fields = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .child(strip().child(query));
        if self.expanded {
            fields = fields.child(
                strip()
                    .gap(px(2.))
                    .child(
                        field_at(1).child(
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
                    ),
            );
        }
        let mut controls = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(4.))
            .mx(px(PANE_PADDING_X))
            .child(strip().child(expand).child(fields));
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
        controls = controls.child(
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
                .child(details),
        );
        if self.details {
            let caption = |k| {
                div()
                    .text_size(px(12.))
                    .text_color(rgb(ui.text_secondary))
                    .child(self.text(k))
            };
            controls = controls
                .child(caption(K::FilesToInclude))
                .child(
                    strip().child(
                        field_at(2).child(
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
                        field_at(3).child(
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
                );
        }
        if self.confirm {
            controls = controls.child(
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
                    ),
            );
        }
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

#[cfg(test)]
mod tests {
    use super::{FileSearchResult, Item, Results, SearchQuery};

    #[test]
    fn svg_masks_have_explicit_ink_in_both_themes() {
        use gpui::{Styled, rgb};
        use typeditor_theme::contracts::{ThemeMode, ThemeProvider};
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = super::Theme::new(mode);
            for color in [theme.ui().text_primary, theme.ui().text_secondary] {
                for &path in super::Glyph::SVG_PATHS {
                    let mut icon = super::svg_glyph(path, color);
                    assert_eq!(icon.text_style().color, Some(rgb(color).into()), "{path}");
                }
            }
        }
    }

    fn file(path: &str) -> FileSearchResult {
        let query = SearchQuery {
            pattern: "项".into(),
            ..Default::default()
        };
        FileSearchResult {
            path: path.into(),
            rel_path: path.into(),
            content_digest: [0xA5; 32],
            matches: typeditor_core::search::search_in_text("项目 项目", &query).unwrap(),
        }
    }

    #[test]
    fn streamed_order_and_tree_projection_are_independent_of_batch_boundaries() {
        let mut model = Results {
            tree: true,
            ..Default::default()
        };
        model.append([file("z.typ"), file("src/b/two.typ")].into_iter());
        model.append([file("src/b/one.typ"), file("src/a/三.typ")].into_iter());
        model.append([file("a.typ"), file("src/main.typ")].into_iter());
        assert_eq!(model.total, 12);
        let paths = |model: &Results| {
            model
                .rows
                .iter()
                .filter(|r| !matches!(r.item, Item::Hit(..)))
                .map(|r| (r.depth, model.path(&r.item).to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths(&model),
            [
                (0, "src/"),
                (1, "src/a/"),
                (2, "src/a/三.typ"),
                (1, "src/b/"),
                (2, "src/b/one.typ"),
                (2, "src/b/two.typ"),
                (1, "src/main.typ"),
                (0, "a.typ"),
                (0, "z.typ"),
            ]
            .map(|(depth, path)| (depth, path.to_owned()))
        );
        model.toggle(0);
        model.append([file("src/a/one.typ")].into_iter());
        assert_eq!(model.rows.len(), 7);
        model.tree = false;
        model.project();
        let sorted = [
            "a.typ",
            "src/a/one.typ",
            "src/a/三.typ",
            "src/b/one.typ",
            "src/b/two.typ",
            "src/main.typ",
            "z.typ",
        ];
        assert_eq!(paths(&model), sorted.map(|p| (0, p.to_owned())));
        assert_eq!(
            model
                .targets(None)
                .iter()
                .map(|f| f.rel_path.as_str())
                .collect::<Vec<_>>(),
            sorted
        );
        model.dismiss(0);
        model.tree = true;
        model.project();
        model.toggle(0);
        assert_eq!(model.total, 12);
        assert_eq!(model.path(&model.rows[2].item), "src/a/one.typ");
    }

    #[test]
    fn clear_retires_files_rows_and_fold_state_but_keeps_layout() {
        let mut model = Results {
            tree: true,
            ..Default::default()
        };
        model.append([file("src/a.typ")].into_iter());
        model.toggle(0);
        model.selected = Some(0);
        model.truncated = true;
        let weak = std::sync::Arc::downgrade(&model.files[0]);
        drop(model.clear());
        assert!(weak.upgrade().is_none());
        assert_eq!(model.files.capacity(), 0);
        assert_eq!(model.rows.capacity(), 0);
        assert_eq!(model.order.capacity(), 0);
        assert_eq!(model.closed.capacity(), 0);
        assert!(model.folders.is_none());
        assert!(model.selected.is_none());
        assert_eq!(model.total, 0);
        assert!(!model.truncated);
        assert!(model.tree);
        model.append([file("src/b.typ")].into_iter());
        assert_eq!(model.rows.len(), 4);
    }

    #[test]
    fn compact_chains_and_file_state_survive_view_changes_and_streaming() {
        let mut model = Results {
            tree: true,
            ..Default::default()
        };
        model.append([file("src/ch/one.typ"), file("src/ch/two.typ")].into_iter());
        assert_eq!(model.rows[0].item, Item::Folder("src/ch/".into(), 0));
        assert_eq!(model.rows[2].depth, 2);
        model.toggle(1);
        model.tree = false;
        model.project();
        assert_eq!(model.rows.len(), 4);
        model.selected = Some(2);
        let selected = model.rows[2].item.clone();
        model.append([file("a.typ")].into_iter());
        let row = &model.rows[model.selected.unwrap()];
        assert_eq!(model.path(&row.item), "src/ch/two.typ");
        assert_eq!(row.item, selected);
        assert!(matches!(row.item, Item::Hit(_, 0)));
        model.tree = true;
        model.project();
        assert!(model.closed.contains("src/ch/one.typ"));
        model.toggle_all();
        model.toggle_all();
        assert_eq!(model.rows.len(), 2);
        model.toggle_all();
        assert_eq!(model.rows.len(), 10);
    }

    #[test]
    fn dismissals_filter_targets_by_exact_offset_even_in_collapsed_files() {
        let mut model = Results::default();
        model.append([file("b.typ"), file("a.typ")].into_iter());
        let hit = model.targets(Some(1));
        assert_eq!(hit[0].matches[0].byte_range, 0..3);
        assert_eq!(hit[0].content_digest, model.files[0].content_digest);
        assert_eq!(model.targets(Some(0))[0].matches.len(), 2);
        model.dismiss(1);
        model.dismiss(2);
        assert_eq!(model.total, 1);
        model.toggle_all();
        let files = model.targets(None);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel_path, "a.typ");
        assert_eq!(files[0].matches[0].byte_range, 7..10);
        model.toggle_all();
        model.dismiss(1);
        assert_eq!(model.total, 0);
        assert!(model.rows.is_empty());
    }
}
