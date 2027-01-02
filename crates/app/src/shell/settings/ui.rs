//! Settings navigation, category layout and general preferences.
use super::*;
use catalog::{Check, Entry, Field};
use std::{cell::RefCell, rc::Rc, sync::Weak};
use typeditor_theme::ui::{
    BadgeTone, ButtonVariant, ControlSize, TextSize, UiBadge, UiButton, UiDisclosure,
};

use Category::*;
const GROUPS: [(K, &[Category]); 4] = [
    (K::GeneralAppearance, &[General, Interface]),
    (K::EditorFonts, &[Editor, Typography, Hints]),
    (K::TypstEngine, &[Compiler, Sources, Preview, Bibliography]),
    (K::AgentGroup, &[Agent]),
];
const PAGES: [Category; 11] = [
    General,
    Interface,
    Editor,
    Typography,
    Hints,
    Compiler,
    Sources,
    Preview,
    Agent,
    Shortcuts,
    Bibliography,
];

impl Category {
    fn parent(self) -> Option<usize> {
        GROUPS
            .iter()
            .position(|(_, children)| children.contains(&self))
    }

    fn title_key(self) -> K {
        match self {
            General => K::Themes,
            Interface => K::UiLanguage,
            Editor => K::GeneralEditing,
            Typography => K::Typography,
            Hints => K::InlineHints,
            Compiler => K::Tools,
            Sources => K::SourcesGroup,
            Preview => K::Output,
            Agent => K::ConfigureAgent,
            Shortcuts => K::Shortcuts,
            Bibliography => K::BibSettings,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Node {
    Group(usize),
    Page(Category),
}

#[derive(Clone, Copy)]
enum KeyAction<'a> {
    Find,
    CloseSource,
    Clear,
    CloseMenu,
    Dismiss,
    History(bool),
    Tree(&'a str),
    Tab(bool),
}

#[derive(Clone, Copy)]
pub(super) struct SheetLayout {
    pub nav: f32,
    pub width: f32,
}
impl SheetLayout {
    pub(super) fn new(window: f32) -> Self {
        let outer = (window - 32.).min(968.);
        let nav = if outer < 680. {
            0.
        } else {
            (outer * 0.24).round().clamp(220., 240.)
        };
        Self {
            nav,
            width: (outer - 2. - nav - 50.).max(0.),
        }
    }
    pub(super) fn detail(self) -> Self {
        Self {
            width: if self.width < 560. {
                self.width
            } else {
                self.width - 173.
            },
            ..self
        }
    }
    pub(super) fn stacked(self) -> bool {
        self.width < 352.
    }
    pub(super) fn label_width(self) -> f32 {
        136.
    }
    pub(super) fn value_width(self) -> f32 {
        if self.stacked() {
            self.width
        } else {
            self.width - self.label_width() - 10.
        }
    }
}

struct Matches {
    rows: Vec<Entry>,
    pages: Vec<Category>,
    count: usize,
}
impl Matches {
    fn new(s: &Workbench, query: &str) -> Self {
        let mut rows = s.settings_catalog();
        let mut count = rows.len();
        if !query.is_empty() {
            let names = PAGES.map(|p| {
                let group = p
                    .parent()
                    .map(|i| s.tr.text(GROUPS[i].0))
                    .unwrap_or_default();
                format!("{group} {}", s.tr.text(p.title_key()))
            });
            let query = query.to_lowercase();
            let hits = rows
                .iter()
                .filter(|r| {
                    let group = r.section.map(|k| s.tr.text(k)).unwrap_or_default();
                    let text = format!(
                        "{} {group} {} {} {}",
                        names[r.page as usize], r.title, r.hint, r.aliases
                    )
                    .to_lowercase();
                    query.split_whitespace().all(|word| text.contains(word))
                })
                .map(|r| r.field)
                .collect::<Vec<_>>();
            count = hits.len();
            let agents = rows
                .iter()
                .any(|r| r.page == Agent && hits.contains(&r.field));
            rows.retain(|r| {
                agents && r.page == Agent
                    || matches!(r.field, Field::Check(Check::Service) | Field::Tinymist)
                        && (hits.contains(&Field::Tinymist)
                            || hits.contains(&Field::Check(Check::Service)))
                    || hits.contains(&r.field)
                    || r.field
                        .parent()
                        .is_some_and(|p| hits.contains(&Field::Check(p)))
                    || matches!(r.field,Field::Check(p) if hits.iter().any(|f|f.parent()==Some(p)))
            });
        }
        let pages = PAGES
            .into_iter()
            .filter(|p| rows.iter().any(|r| r.page == *p))
            .collect();
        Self { rows, pages, count }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentRows {
    Basic,
    Saved,
    Live,
}

impl AgentRows {
    fn current(s: &Workbench) -> Self {
        let agent = &s.settings.agent;
        if agent.detail().and_then(harnesses::capabilities).is_none() {
            Self::Basic
        } else if s.live.connected() && agent.detail_id() == agent.active {
            Self::Live
        } else {
            Self::Saved
        }
    }

    fn options(self, s: &Workbench) -> impl Iterator<Item = (usize, &str, &str)> {
        (self == Self::Live)
            .then_some(s.live.snapshot.options.as_slice())
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, option)| !option.choices.is_empty())
            .map(move |(i, option)| {
                (
                    i,
                    super::super::chat::ai_text::config_name(&s.tr, &option.name),
                    option.id.as_str(),
                )
            })
    }
}

#[derive(Default)]
struct MatchesCache {
    entry: Option<CachedMatches>,
}

struct CachedMatches {
    query: String,
    english: bool,
    locale_tag: String,
    bundle: Option<Weak<I18nBundle>>,
    profile_names: Vec<String>,
    agent_rows: AgentRows,
    live_options: Vec<(usize, String, String)>,
    hits: Matches,
}

impl MatchesCache {
    fn get(&mut self, s: &Workbench, query: &str) -> &Matches {
        // Catalog rows depend on option indices, names and IDs, and on whether
        // an option has choices. Controls read the choice contents live.
        let settings = &s.settings;
        let locale_tag = s.tr.locale().tag();
        let bundle = settings.translations.as_ref();
        let profiles = settings.profiles();
        let agent_rows = AgentRows::current(s);

        let valid = self.entry.as_ref().is_some_and(|entry| {
            entry.query == query
                && entry.english == settings.english
                && entry.locale_tag == locale_tag
                && match (&entry.bundle, bundle) {
                    (Some(cached), Some(current)) => {
                        std::ptr::eq(cached.as_ptr(), Arc::as_ptr(current))
                    }
                    (None, None) => true,
                    _ => false,
                }
                && entry.profile_names.len() == profiles.len()
                && entry
                    .profile_names
                    .iter()
                    .zip(profiles)
                    .all(|(name, profile)| name == &profile.display_name)
                && entry.agent_rows == agent_rows
                && agent_rows.options(s).eq(entry
                    .live_options
                    .iter()
                    .map(|(i, name, id)| (*i, name.as_str(), id.as_str())))
        });
        if !valid {
            self.entry = Some(CachedMatches {
                query: query.into(),
                english: settings.english,
                locale_tag: locale_tag.into(),
                bundle: bundle.map(Arc::downgrade),
                profile_names: profiles.iter().map(|p| p.display_name.clone()).collect(),
                agent_rows,
                live_options: agent_rows
                    .options(s)
                    .map(|(i, name, id)| (i, name.into(), id.into()))
                    .collect(),
                hits: Matches::new(s, query),
            });
        }
        &self.entry.as_ref().expect("settings matches cached").hits
    }
}

/// Only the mounted sheet owns input handlers and async font enumeration.
/// The shell keeps its regular palette field and regains it on dismissal.
pub(in crate::shell) struct SettingsModalView {
    owner: WeakEntity<Workbench>,
    filter: Entity<Filter>,
    search: Entity<InputState>,
    palette: Entity<InputState>,
    system_fonts: Arc<Vec<String>>,
    matches: MatchesCache,
    _events: Subscription,
    _keys: Subscription,
    _draft_events: Subscription,
    _invalidate: Subscription,
    _fonts: Task<()>,
}

impl Render for SettingsModalView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |s, cx| {
                let label = s.t(K::SearchSettings);
                if self.filter.read(cx).placeholder != label {
                    self.search
                        .update(cx, |i, cx| i.set_placeholder(label.clone(), w, cx));
                    self.filter.update(cx, |f, _| f.placeholder = label);
                }
                let hits = self.matches.get(s, &self.filter.read(cx).query);
                s.settings_body(self.filter.clone(), hits, w, cx)
            })
            .unwrap_or_else(|_| div())
    }
}

// While the sheet fades out the inert frame can still draw its tree and
// scroll positions. It cannot retain an input, subscription or font catalog.
pub(in crate::shell) struct Filter {
    input: WeakEntity<InputState>,
    exiting_matches: Option<Rc<RefCell<MatchesCache>>>,
    query: String,
    selected: Option<Category>,
    restore: Option<FocusHandle>,
    restore_slot: Option<SharedString>,
    remount: std::cell::Cell<Option<SharedString>>,
    placeholder: String,
    menu: bool,
    mac: bool,
    root: FocusHandle,
    sheet: FocusHandle,
    pages: [ScrollHandle; PAGES.len()],
    back: Vec<Category>,
    forward: Vec<Category>,
    last: [Option<Category>; GROUPS.len()],
    folded: [bool; GROUPS.len()],
    cursor: Option<Node>,
    saved_cursor: Option<Node>,
    slots: [Option<SharedString>; PAGES.len()],
    filtered_tree: ScrollHandle,
    results: ScrollHandle,
    tree: ScrollHandle,
}

impl SettingsModalView {
    fn new(
        owner: WeakEntity<Workbench>,
        placeholder: String,
        palette: Entity<InputState>,
        draft: &Entity<InputState>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(w, cx).placeholder(placeholder.clone()));
        let filter = cx.new(|cx| Filter::new(search.downgrade(), placeholder, cx));
        let events = cx.subscribe_in(&search, w, |view, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change) {
                view.filter.update(cx, |f, cx| {
                    f.refresh_query(w, cx);
                    cx.notify();
                });
            }
        });
        let draft_events =
            cx.subscribe_in(
                draft,
                w,
                |view, input, event: &InputEvent, w, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                        let _ = view.owner.update(cx, |s, cx| s.confirm_setting(w, cx));
                    }
                    _ => {}
                },
            );
        let weak = cx.weak_entity();
        let shell = owner.clone();
        let keys = cx.intercept_keystrokes(move |e, w, cx| {
            let _ = shell.update(cx, |s, cx| {
                if !matches!(s.overlay.modal, Some(Modal::Settings))
                    || !(s.focus.contains_focused(w, cx) || s.focus.is_focused(w))
                {
                    return;
                }
                let Some(view) = weak.upgrade() else {
                    return;
                };
                let Some(action) = view.read(cx).filter.read(cx).key_action(s, e, w, cx) else {
                    return;
                };
                let handled = if matches!(action, KeyAction::Dismiss) {
                    // Dismissal takes the sheet's cache during unmount.
                    s.finish_settings(w, cx);
                    true
                } else if matches!(
                    action,
                    KeyAction::Find | KeyAction::History(_) | KeyAction::Tree("enter")
                ) && !s.commit_pending(w, cx)
                {
                    false
                } else {
                    view.update(cx, |view, cx| {
                        view.filter.update(cx, |f, cx| {
                            let handled = f.key(s, &mut view.matches, action, w, cx);
                            if handled {
                                cx.notify();
                            }
                            handled
                        })
                    })
                };
                if handled {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            });
        });
        let invalidate = cx.observe(&filter, |_, _, cx| cx.notify());
        let fonts = Arc::clone(w.text_system());
        let fonts = cx.spawn(async move |view, cx| {
            let names = cx
                .background_spawn(async move { fonts.all_font_names() })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.system_fonts = Arc::new(names);
                let catalog = Arc::downgrade(&view.system_fonts);
                let mounted = cx.entity_id();
                let _ = view.owner.update(cx, |s, _| {
                    if s.overlay
                        .settings
                        .as_ref()
                        .is_some_and(|sheet| sheet.entity_id() == mounted)
                    {
                        s.settings.dialog.system_fonts = catalog;
                    }
                });
                cx.notify();
            });
        });
        Self {
            owner,
            filter,
            search,
            palette,
            system_fonts: Arc::default(),
            matches: MatchesCache::default(),
            _events: events,
            _keys: keys,
            _draft_events: draft_events,
            _invalidate: invalidate,
            _fonts: fonts,
        }
    }
}

impl Workbench {
    fn navigate_settings(
        &mut self,
        filter: &Entity<Filter>,
        w: &mut Window,
        cx: &mut Cx,
        navigate: impl FnOnce(&mut Filter, &mut Self, &mut MatchesCache, &mut Window, &mut App),
    ) {
        let Some(sheet) = self.overlay.settings.clone() else {
            return;
        };
        if sheet.read(cx).filter != *filter || !self.commit_pending(w, cx) {
            return;
        }
        sheet.update(cx, |view, cx| {
            filter.update(cx, |f, cx| {
                navigate(f, self, &mut view.matches, w, cx);
                cx.notify();
            });
        });
    }

    pub(in crate::shell) fn mount_settings(&mut self, w: &mut Window, cx: &mut Cx) {
        let owner = cx.weak_entity();
        let placeholder = self.t(K::SearchSettings);
        let draft = cx.new(|cx| InputState::new(w, cx));
        let palette = std::mem::replace(&mut self.overlay.input, draft.clone());
        self.overlay.settings =
            Some(cx.new(|cx| SettingsModalView::new(owner, placeholder, palette, &draft, w, cx)));
    }

    pub(in crate::shell) fn unmount_settings(&mut self, cx: &mut Cx) {
        if let Some(sheet) = self.overlay.settings.take() {
            let (palette, filter, matches) = sheet.update(cx, |view, _| {
                (
                    view.palette.clone(),
                    view.filter.clone(),
                    std::mem::take(&mut view.matches),
                )
            });
            self.overlay.input = palette;
            filter.update(cx, |f, _| {
                f.exiting_matches = Some(Rc::new(RefCell::new(matches)))
            });
            self.motion.exiting_sheet = Some(filter);
            let dialog = &mut self.settings.dialog;
            dialog.system_fonts = Default::default();
            dialog.tools.invalidate();
            dialog.source_menu = None;
            // The inert Agent page still indexes argument keys during its fade.
            // These identifiers follow the profile and contain no input state.
            dialog.focus_arg = None;
            self.settings.reset_input();
        }
    }

    pub(in crate::shell) fn settings_surface(&self, w: &mut Window, cx: &mut Cx) -> Div {
        if let Some(view) = &self.overlay.settings {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(view.clone())
        } else if let Some(filter) = &self.motion.exiting_sheet
            && let Some(cache) = filter.read(cx).exiting_matches.clone()
        {
            let mut cache = cache.borrow_mut();
            let hits = cache.get(self, &filter.read(cx).query);
            self.settings_body(filter.clone(), hits, w, cx)
        } else {
            div()
        }
    }
}

impl Filter {
    fn new(input: WeakEntity<InputState>, placeholder: String, cx: &mut Context<Self>) -> Self {
        Self {
            input,
            exiting_matches: None,
            query: String::new(),
            selected: None,
            restore: None,
            restore_slot: None,
            remount: Default::default(),
            placeholder,
            menu: false,
            mac: cfg!(target_os = "macos"),
            root: cx.focus_handle(),
            sheet: cx.focus_handle(),
            pages: Default::default(),
            back: vec![],
            forward: vec![],
            last: Default::default(),
            folded: Default::default(),
            cursor: None,
            saved_cursor: None,
            slots: Default::default(),
            filtered_tree: Default::default(),
            results: Default::default(),
            tree: Default::default(),
        }
    }
    fn page(&self, c: &AppSettings, hits: &Matches) -> Category {
        let page = self.selected.unwrap_or(c.dialog.category);
        if hits.pages.contains(&page) {
            page
        } else {
            hits.pages.first().copied().unwrap_or(page)
        }
    }
    fn nodes(&self, hits: &Matches) -> Vec<Node> {
        let mut nodes = Vec::new();
        for (i, (_, pages)) in GROUPS.iter().enumerate() {
            if pages.iter().any(|p| hits.pages.contains(p)) {
                nodes.push(Node::Group(i));
                if !self.folded[i] || !self.query.is_empty() {
                    nodes.extend(
                        pages
                            .iter()
                            .filter(|p| hits.pages.contains(p))
                            .copied()
                            .map(Node::Page),
                    );
                }
            }
        }
        if hits.pages.contains(&Shortcuts) {
            nodes.push(Node::Page(Shortcuts))
        }
        nodes
    }
    fn scroll(&self) -> &ScrollHandle {
        if self.query.is_empty() {
            &self.tree
        } else {
            &self.filtered_tree
        }
    }
    fn remember(&mut self, c: &AppSettings, w: &Window) {
        if self.query.is_empty()
            && let Some(slot) = w
                .context_stack()
                .iter()
                .find_map(|k| k.get("settings-field").cloned())
        {
            self.slots[c.dialog.category as usize] = Some(slot);
        }
    }
    fn open(&mut self, c: &mut AppSettings, page: Category) {
        if let Some(i) = page.parent() {
            self.last[i] = Some(page);
            self.folded[i] = false;
        }
        self.cursor = Some(Node::Page(page));
        self.menu = false;
        c.dialog.category = page;
        c.reset_input();
        c.dialog.source_menu = None;
    }
    fn choose(&mut self, c: &mut AppSettings, page: Category) {
        if self.query.is_empty() {
            if page != c.dialog.category {
                self.back.push(c.dialog.category);
                self.forward.clear();
            }
            self.open(c, page);
        } else {
            self.selected = Some(page);
            self.cursor = Some(Node::Page(page));
            self.menu = false;
            self.results.set_offset(Default::default());
        }
    }
    fn history(
        &mut self,
        s: &mut Workbench,
        cache: &mut MatchesCache,
        forward: bool,
        w: &mut Window,
        cx: &mut App,
    ) {
        self.remember(&s.settings, w);
        let (from, to) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        if let Some(page) = from.pop() {
            to.push(s.settings.dialog.category);
            if !self.query.is_empty() {
                self.clear(w, cx)
            }
            self.open(&mut s.settings, page);
            self.remount.set(self.slots[page as usize].clone());
            w.focus(&self.root, cx);
            self.reveal(cache.get(s, &self.query), Node::Page(page));
        }
    }
    fn reveal(&self, hits: &Matches, node: Node) {
        if let Some(i) = self.nodes(hits).iter().position(|n| *n == node) {
            self.scroll().scroll_to_item(i)
        }
    }
    fn activate(
        &mut self,
        settings: &mut AppSettings,
        hits: &Matches,
        node: Node,
        w: &mut Window,
        cx: &mut App,
    ) {
        self.remember(settings, w);
        let target = match node {
            Node::Page(p) => Some(p),
            Node::Group(i) => self.last[i]
                .filter(|p| hits.pages.contains(p))
                .or_else(|| GROUPS[i].1.iter().find(|p| hits.pages.contains(p)).copied()),
        };
        if let Some(p) = target {
            self.choose(settings, p);
            w.focus(&self.root, cx);
        }
    }
    fn bookmark(&mut self, w: &Window, cx: &App) {
        if self.query.is_empty()
            && self
                .input
                .upgrade()
                .is_some_and(|i| !i.focus_handle(cx).is_focused(w))
        {
            self.restore = w.focused(cx);
            self.restore_slot = w
                .context_stack()
                .iter()
                .find_map(|c| c.get("settings-field").cloned());
        }
    }
    fn refresh_query(&mut self, w: &mut Window, cx: &mut App) {
        if self.query.is_empty() {
            self.saved_cursor = self.cursor
        }
        let Some(input) = self.input.upgrade() else {
            return;
        };
        self.query = input.read(cx).value().trim().to_owned();
        self.cursor = if self.query.is_empty() {
            self.saved_cursor.take()
        } else {
            None
        };
        self.filtered_tree.set_offset(Default::default());
        self.results.set_offset(Default::default());
        self.selected = None;
        if self.query.is_empty()
            && let Some(focus) = self.restore.take()
        {
            self.remount.set(self.restore_slot.take());
            w.focus(&focus, cx);
        }
    }
    fn clear(&mut self, w: &mut Window, cx: &mut App) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        input.update(cx, |i, cx| i.set_value("", w, cx));
        // GPUI deliberately suppresses Change during a programmatic write.
        self.refresh_query(w, cx);
    }
    fn key_action<'a>(
        &self,
        s: &Workbench,
        e: &'a KeystrokeEvent,
        w: &Window,
        cx: &App,
    ) -> Option<KeyAction<'a>> {
        let k = &e.keystroke;
        let input = self.input.upgrade()?;
        let search = input.focus_handle(cx).is_focused(w);
        if input.read(cx).is_composing() || e.context_stack.iter().any(|c| c.contains("List")) {
            return None;
        }
        let navigation = s.focus.is_focused(w)
            || search
            || self.menu
            || self.root.is_focused(w)
            || e.context_stack.iter().any(|c| c.contains("SettingsTree"));
        Some(match k.key.as_str() {
            "f" if k.modifiers.secondary(cx) && !k.modifiers.alt => KeyAction::Find,
            "escape" if s.settings.dialog.source_menu.is_some() => KeyAction::CloseSource,
            "escape" if !self.query.is_empty() => KeyAction::Clear,
            "escape" if self.menu => KeyAction::CloseMenu,
            "escape" if self.root.contains_focused(w, cx) || self.root.is_focused(w) => {
                KeyAction::Dismiss
            }
            "left" | "right" if k.modifiers.alt => KeyAction::History(k.key == "right"),
            "left" | "right" if search => return None,
            "up" | "down" | "left" | "right" | "enter" if navigation => KeyAction::Tree(&k.key),
            "tab" => KeyAction::Tab(k.modifiers.shift),
            _ => return None,
        })
    }

    fn key(
        &mut self,
        s: &mut Workbench,
        cache: &mut MatchesCache,
        action: KeyAction<'_>,
        w: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(input) = self.input.upgrade() else {
            return false;
        };
        match action {
            KeyAction::Find => {
                self.bookmark(w, cx);
                self.menu = false;
                input.update(cx, |i, cx| {
                    i.focus(w, cx);
                    i.select_all(w, cx)
                });
            }
            KeyAction::CloseSource => s.settings.dialog.source_menu = None,
            KeyAction::Clear => self.clear(w, cx),
            KeyAction::CloseMenu => {
                self.menu = false;
                w.focus(&self.root, cx);
            }
            KeyAction::History(forward) => self.history(s, cache, forward, w, cx),
            KeyAction::Tree(key) => {
                let hits = cache.get(s, &self.query);
                let nodes = self.nodes(hits);
                if nodes.is_empty() {
                    return false;
                }
                let current = self
                    .cursor
                    .unwrap_or(Node::Page(self.page(&s.settings, hits)));
                let index = nodes.iter().position(|n| *n == current).unwrap_or(0);
                let current = nodes[index];
                let next = match (key, current) {
                    ("up", _) => nodes[index.saturating_sub(1)],
                    ("down", _) => nodes[(index + 1).min(nodes.len() - 1)],
                    ("left", Node::Page(p)) => p.parent().map(Node::Group).unwrap_or(current),
                    ("left", Node::Group(i)) => {
                        if self.query.is_empty() {
                            self.folded[i] = true
                        }
                        current
                    }
                    ("right", Node::Group(i)) if self.folded[i] && self.query.is_empty() => {
                        self.folded[i] = false;
                        current
                    }
                    ("right", Node::Group(_)) => nodes[(index + 1).min(nodes.len() - 1)],
                    ("enter", _) => {
                        self.activate(&mut s.settings, hits, current, w, cx);
                        if !s.settings.dialog.invalid {
                            w.focus(&self.sheet, cx);
                            w.focus_next(cx);
                        }
                        self.cursor.unwrap_or(current)
                    }
                    _ => current,
                };
                self.cursor = Some(next);
                self.reveal(hits, next);
            }
            KeyAction::Tab(backward) => {
                if backward {
                    w.focus_prev(cx)
                } else {
                    w.focus_next(cx)
                }
                if !self.root.contains_focused(w, cx) {
                    w.focus(&input.focus_handle(cx), cx);
                }
            }
            KeyAction::Dismiss => unreachable!("handled before updating the sheet"),
        }
        true
    }
}

impl Workbench {
    fn settings_search(&self, filter: &Entity<Filter>, cx: &mut Cx) -> Div {
        let f = filter.read(cx);
        let Some(input) = f.input.upgrade() else {
            return row()
                .flex_1()
                .h(px(26.))
                .gap(px(4.))
                .child(chrome::icon("search", 14., self.ui().text_secondary))
                .child(if f.query.is_empty() {
                    f.placeholder.clone()
                } else {
                    f.query.clone()
                });
        };
        let filtered = !f.query.is_empty();
        let clear = filter.clone();
        let bookmark = filter.clone();
        let label = self.t(K::SearchSettings);
        let ui = self.ui();
        div()
            .debug_selector(|| "settings-search".into())
            .capture_any_mouse_down(move |_, w, cx| bookmark.update(cx, |f, cx| f.bookmark(w, cx)))
            .min_w_0()
            .flex_1()
            .h(px(26.))
            .child({
                let clear_button = filtered.then(|| {
                    self.form_button(
                        "clear-settings",
                        "x",
                        self.t(K::ClearSearch),
                        false,
                        cx,
                        move |_, w, cx| {
                            clear.update(cx, |f, cx| {
                                f.clear(w, cx);
                                cx.notify();
                            })
                        },
                    )
                    .debug_selector(|| "clear-settings".into())
                    .size(px(18.))
                });
                controls::input_frame(&input, self.theme.mode(), cx, |input| {
                    input
                        .aria_label(label)
                        .prefix(
                            chrome::icon("search", 14., ui.text_secondary)
                                .debug_selector(|| "settings-search-icon".into()),
                        )
                        .when_some(clear_button, |input, button| input.suffix(button))
                })
            })
    }

    fn tree_detail(&self, node: Node, collapsed: bool) -> Option<Div> {
        let ui = self.ui();
        let (id, count) = match node {
            Node::Group(i) if collapsed && GROUPS[i].1 == [Agent] => {
                ("settings-profile-count", self.settings.profiles().len())
            }
            Node::Page(Agent) => ("settings-profile-count", self.settings.profiles().len()),
            Node::Page(Shortcuts) => ("settings-shortcut-count", dialogs::SHORTCUTS.len()),
            Node::Page(page @ (Compiler | Sources | Preview)) => {
                return Some(
                    row()
                        .debug_selector(move || format!("settings-scope-{}", page as usize))
                        .flex_shrink_0()
                        .size(px(12.))
                        .child(chrome::icon("settings", 12., ui.text_muted)),
                );
            }
            _ => return None,
        };
        Some(
            UiBadge::new(
                self.theme.mode(),
                ui.bg_sidebar,
                BadgeTone::Neutral,
                count.to_string(),
            )
            .tnum()
            .text_size(TextSize::Xs)
            .build()
            .debug_selector(move || id.into())
            .justify_center()
            .min_w(px(16.))
            .h(px(16.)),
        )
    }

    fn category_tree(
        &self,
        filter: &Entity<Filter>,
        hits: &Matches,
        page: Category,
        cx: &mut Cx,
    ) -> Div {
        let ui = self.ui();
        let colors = self.theme.mode().surfaces();
        let f = filter.read(cx);
        let tree = f.scroll().clone();
        let nodes = f.nodes(hits);
        let filtered = !f.query.is_empty();
        let scrollable = tree.max_offset().y > px(0.);
        col()
            .relative()
            .flex_1()
            .child(
                col()
                    .id("settings-tree")
                    .role(Role::Tree)
                    .key_context("SettingsTree")
                    .size_full()
                    .track_scroll(&tree)
                    .overflow_y_scroll()
                    .pl(px(6.))
                    .pr(px(if scrollable { 16. } else { 6. }))
                    .children(nodes.into_iter().map(|node| {
                        let (id, label, active, indent) = match node {
                            Node::Group(i) => (
                                format!("settings-group-{i}"),
                                self.t(GROUPS[i].0),
                                !filtered && f.folded[i] && page.parent() == Some(i),
                                0.,
                            ),
                            Node::Page(p) => (
                                format!("settings-tab-{}", p as usize),
                                self.t(p.title_key()),
                                page == p,
                                if p.parent().is_some() { 14. } else { 0. },
                            ),
                        };
                        let selected = f.cursor == Some(node);
                        let collapsed = matches!(node, Node::Group(i) if !filtered && f.folded[i]);
                        let state = filter.clone();
                        let hint = label.clone();
                        let item = row()
                            .id(SharedString::from(id.clone()))
                            .debug_selector(move || id)
                            .role(Role::TreeItem)
                            .aria_selected(active)
                            .aria_label(label.clone())
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                            .h(px(24.))
                            .flex_shrink_0()
                            .pl(px(6. + indent))
                            .pr(px(6.))
                            .gap(px(2.))
                            .rounded(px(ROW_RADIUS))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(rgb(ui.text_primary))
                            .when(!active, |d| d.hover(move |d| d.bg(rgb(ui.bg_elevated))))
                            .when(selected && !active, |d| d.bg(rgb(ui.bg_elevated)))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.navigate_settings(&state, w, cx, |f, s, cache, w, cx| {
                                    let hits = cache.get(s, &f.query);
                                    f.activate(&mut s.settings, hits, node, w, cx);
                                });
                            }));
                        let item = if let Node::Group(i) = node {
                            let state = filter.clone();
                            let expanded = filtered || !f.folded[i];
                            item.aria_expanded(expanded)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(
                                    UiDisclosure::new(
                                        ("disclosure", i),
                                        self.theme.mode(),
                                        if active {
                                            colors.tree_selected_bg
                                        } else {
                                            ui.bg_sidebar
                                        },
                                        label.clone(),
                                        expanded,
                                    )
                                    .size(ControlSize::Xs)
                                    .build()
                                    .tab_stop(false)
                                    .debug_selector(move || format!("settings-toggle-{i}"))
                                    .w(px(12.))
                                    .h_full()
                                    .p_0()
                                    .on_click(
                                        move |_, w, cx| {
                                            cx.stop_propagation();
                                            state.update(cx, |f, cx| {
                                                if !filtered {
                                                    f.folded[i] = !f.folded[i]
                                                }
                                                f.cursor = Some(node);
                                                w.focus(&f.root, cx);
                                                cx.notify()
                                            });
                                        },
                                    ),
                                )
                        } else {
                            item
                        };
                        item.when(active, |d| {
                            d.bg(rgb(colors.tree_selected_bg))
                                .font_weight(FontWeight::BOLD)
                        })
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .children(self.tree_detail(node, collapsed))
                    })),
            )
            .child(typeditor_theme::vertical_scrollbar!(
                "settings-tree-bar",
                &tree,
                ui.text_muted
            ))
    }

    fn history_button(&self, filter: &Entity<Filter>, forward: bool, cx: &mut Cx) -> Stateful<Div> {
        let f = filter.read(cx);
        let enabled = if forward {
            !f.forward.is_empty()
        } else {
            !f.back.is_empty()
        };
        let label = self.t(if forward {
            K::HistoryForward
        } else {
            K::HistoryBack
        });
        let id = if forward {
            "settings-forward"
        } else {
            "settings-back"
        };
        let state = filter.clone();
        let button = UiButton::new(id, self.theme.mode(), self.ui().bg_editor, label)
            .size(ControlSize::Sm)
            .icon_only(if forward { "forward" } else { "back" });
        let button = if enabled {
            Self::bind_action(button.build(), cx, move |s, w, cx| {
                s.navigate_settings(&state, w, cx, |f, s, cache, w, cx| {
                    f.history(s, cache, forward, w, cx)
                });
            })
        } else {
            button.disabled(self.disabled_hint(K::NoHistory)).build()
        };
        button.debug_selector(move || id.into())
    }

    pub(super) fn settings_done(&self, cx: &mut Cx) -> Stateful<Div> {
        Self::bind_action(
            UiButton::new(
                "settings-done",
                self.theme.mode(),
                self.ui().bg_sidebar,
                self.t(K::Done),
            )
            .variant(ButtonVariant::Primary)
            .build(),
            cx,
            Self::finish_settings,
        )
        .debug_selector(|| "settings-done".into())
        .px(px(12.))
    }

    fn settings_footer(&self, page: Category, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let mode = self.theme.mode();
        let reset_fill = mode.surfaces().combo_bg;
        row()
            .debug_selector(|| "settings-footer".into())
            .rounded_bl(px(DIALOG_RADIUS - 1.))
            .rounded_br(px(DIALOG_RADIUS - 1.))
            .h(px(50.))
            .flex_shrink_0()
            .bg(rgb(ui.bg_sidebar))
            .border_t_1()
            .border_color(rgb(ui.border_strong))
            .px(px(16.))
            .child(
                Self::bind_action(
                    UiButton::new("reset-settings", mode, reset_fill, self.t(K::RestorePage))
                        .variant(ButtonVariant::Outlined)
                        .build()
                        .bg(rgb(reset_fill)),
                    cx,
                    move |s, w, cx| s.reset_page(page, w, cx),
                )
                .debug_selector(|| "reset-settings".into())
                .px(px(12.)),
            )
            .child(spacer())
            .child(self.settings_done(cx))
    }
    fn settings_body(
        &self,
        filter: Entity<Filter>,
        hits: &Matches,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        let f = filter.read(cx);
        let page = f.page(&self.settings, hits);
        let layout = SheetLayout::new(f32::from(content_bounds(w).size.width));
        let compact = layout.nav == 0.;
        let root = f.root.clone();
        let sheet = f.sheet.clone();
        let scroll = if f.query.is_empty() {
            f.pages[page as usize].clone()
        } else {
            f.results.clone()
        };
        let filtered = !f.query.is_empty();
        let menu = compact && f.menu;
        let ui = self.ui();
        let name = self.t(page.title_key());
        let search = self.settings_search(&filter, cx);
        let ancestor = page.parent().map(|i| self.t(GROUPS[i].0));
        let state = filter.clone();
        let mut split = if compact {
            col().child(
                row()
                    .p(px(8.))
                    .gap(px(6.))
                    .bg(rgb(ui.bg_sidebar))
                    .child(search)
                    .child(
                        self.form_button(
                            "category-menu",
                            "chevron-down",
                            name.clone(),
                            layout.width > 400.,
                            cx,
                            move |_, w, cx| {
                                state.update(cx, |f, cx| {
                                    f.menu = !f.menu;
                                    w.focus(&f.root, cx);
                                    cx.notify()
                                })
                            },
                        )
                        .aria_expanded(menu)
                        .debug_selector(|| "category-menu".into()),
                    ),
            )
        } else {
            hbox().child(
                col()
                    .debug_selector(|| "settings-nav".into())
                    .w(px(layout.nav))
                    .h_full()
                    .flex_shrink_0()
                    .bg(rgb(ui.bg_sidebar))
                    .border_r_1()
                    .border_color(rgb(ui.border_subtle))
                    .child(row().flex_shrink_0().p(px(8.)).child(search))
                    .child(self.category_tree(&filter, hits, page, cx)),
            )
        };
        let count = hits.count;
        let state = filter.clone();
        let body = if count == 0 {
            row()
                .gap(px(6.))
                .flex_wrap()
                .child(self.t(K::NoResults))
                .child(
                    self.form_button(
                        "clear-empty",
                        "x",
                        self.t(K::ClearSearch),
                        true,
                        cx,
                        move |_, w, cx| {
                            state.update(cx, |f, cx| {
                                f.clear(w, cx);
                                cx.notify();
                            })
                        },
                    )
                    .debug_selector(|| "clear-empty".into()),
                )
        } else {
            self.property_sheet(layout, page, hits, &filter, w, cx)
        };
        let path = row()
            .debug_selector(|| "settings-breadcrumb".into())
            .h(px(36.))
            .flex_shrink_0()
            .px(px(16.))
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(rgb(ui.text_secondary))
            .when_some(ancestor, |d, group| {
                d.child(div().min_w_0().truncate().child(group))
                    .child(chrome::icon("chevron-right", 12., ui.text_secondary).flex_shrink_0())
            })
            .child(
                div()
                    .debug_selector(move || format!("breadcrumb-{page:?}"))
                    .truncate()
                    .flex_shrink_0()
                    .max_w(px((layout.width - 96.).max(32.)))
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .text_color(rgb(ui.text_primary))
                    .child(name),
            )
            .when(filtered, |d| {
                d.child(
                    UiBadge::new(
                        self.theme.mode(),
                        ui.bg_editor,
                        BadgeTone::Neutral,
                        format!("{} {count}", self.t(K::SettingsMatches)),
                    )
                    .tnum()
                    .build()
                    .debug_selector(|| "settings-count".into()),
                )
            })
            .child(spacer())
            .child(
                row()
                    .flex_shrink_0()
                    .gap(px(2.))
                    .child(self.history_button(&filter, false, cx))
                    .child(self.history_button(&filter, true, cx)),
            );
        split = split.child(
            col()
                .debug_selector(|| "settings-content".into())
                .flex_1()
                .bg(rgb(ui.bg_editor))
                .when(!compact, |d| d.h_full())
                .child(path)
                .child(
                    col()
                        .relative()
                        .flex_1()
                        .child(
                            div()
                                .id("settings-sheet")
                                .debug_selector(|| "settings-viewport".into())
                                .tab_group()
                                .track_focus(&sheet)
                                .track_scroll(&scroll)
                                .overflow_y_scroll()
                                .pl(px(20.))
                                .pr(px(30.))
                                .pt(px(8.))
                                .pb(px(16.))
                                .size_full()
                                .child(
                                    body.w(px(layout.width))
                                        .debug_selector(|| "property-sheet".into()),
                                ),
                        )
                        .child(typeditor_theme::vertical_scrollbar!(
                            "settings-bar",
                            &scroll,
                            ui.text_muted
                        )),
                ),
        );
        if menu {
            let state = filter.clone();
            split = split.child(
                typeditor_theme::tokens::popup_frame(self.theme.mode())
                    .absolute()
                    .right(px(8.))
                    .top(px(40.))
                    .w(px(220.))
                    .flex()
                    .flex_col()
                    .h(px(360.))
                    .max_w_full()
                    .max_h(px(
                        (f32::from(content_bounds(w).size.height) - 132.).clamp(36., 240.)
                    ))
                    .p(px(4.))
                    .occlude()
                    .on_mouse_down_out(move |_, _, cx| {
                        state.update(cx, |f, cx| {
                            f.menu = false;
                            cx.notify()
                        })
                    })
                    .child(self.category_tree(&filter, hits, page, cx)),
            );
        }
        div().flex_1().min_h_0().w_full().child(
            col()
                .id("settings-root")
                .size_full()
                .track_focus(&root)
                .tab_group()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    split
                        .relative()
                        .flex_1()
                        .w_full()
                        .debug_selector(|| "settings-columns".into())
                        .overflow_hidden()
                        .text_size(px(13.))
                        .line_height(px(18.)),
                )
                .child(self.settings_footer(page, cx)),
        )
    }

    fn property_sheet(
        &self,
        layout: SheetLayout,
        page: Category,
        hits: &Matches,
        filter: &Entity<Filter>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        let ui = self.ui();
        let f = filter.read(cx);
        let scroll = if f.query.is_empty() {
            f.pages[page as usize].clone()
        } else {
            f.results.clone()
        };
        let remount = f.remount.take();
        let master = layout;
        let layout = if page == Agent {
            layout.detail()
        } else {
            layout
        };
        let mut sheet = col();
        let mut previous = None;
        if page == Category::Shortcuts {
            sheet = sheet.child(self.shortcut_columns(layout, filter, cx));
        }
        for (index, entry) in hits
            .rows
            .iter()
            .filter(|r| r.page == page && r.field != Field::Profiles)
            .enumerate()
        {
            let heading = entry.section != previous;
            previous = entry.section;
            if heading && let Some(section) = entry.section {
                sheet = sheet.child(
                    row()
                        .min_h(px(20.))
                        .mt(px(if index == 0 { 0. } else { 16. }))
                        .mb(px(8.))
                        .gap(px(8.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(20.))
                        .child(self.t(section))
                        .child(div().flex_1().h(px(1.)).bg(rgb(ui.border_subtle))),
                );
            }
            let content = match entry.field {
                Field::Check(c) => self.check_row(c, entry, w, cx),
                Field::Fonts => self.font_directories(layout, w, cx),
                Field::Shortcut(i) => self.shortcut_line(
                    layout,
                    filter.read(cx).mac,
                    &entry.title,
                    dialogs::SHORTCUTS[i].1,
                ),
                field => {
                    let control = match page {
                        Category::General | Category::Interface => {
                            self.appearance_control(field, cx)
                        }
                        Category::Editor | Category::Typography | Category::Hints => {
                            self.editor_control(field, w, cx)
                        }
                        Category::Compiler | Category::Sources => {
                            self.compiler_control(field, w, cx)
                        }
                        Category::Preview if matches!(field, Field::Pdf | Field::Png) => {
                            self.compiler_control(field, w, cx)
                        }
                        Category::Preview => self.preview_control(field, cx),
                        Category::Agent => self.harness_control(entry, cx),
                        Category::Bibliography => self.bib_control(field, cx),
                        Category::Shortcuts => unreachable!(),
                    };
                    self.property_row(layout, entry, control)
                }
            };
            let gap = if index == 0 || heading || page == Category::Shortcuts {
                0.
            } else {
                6.
            };
            sheet = sheet.child(
                focus_slot(entry.field, &scroll, remount.as_ref(), filter, w, cx)
                    .mt(px(gap))
                    .child(content),
            );
            if entry.field == Field::Typography {
                sheet = sheet.child(self.font_sample().mt(px(6.)));
            }
        }
        if page == Agent {
            self.harness_browser(master, sheet, cx)
        } else {
            sheet
        }
    }
    fn bib_control(&self, field: Field, cx: &mut Cx) -> Div {
        let c = &self.settings;
        match field {
            Field::BibView => self.select(
                "bib-default-view",
                c.bib_view,
                [
                    (BibView::Entries, self.t(K::BibEntries)),
                    (BibView::Source, self.t(K::BibSource)),
                ],
                cx,
                |c, view| c.bib_view = view,
            ),
            Field::BibSort => self.select(
                "bib-default-sort",
                c.bib_sort,
                [
                    BibSort::Source,
                    BibSort::Year,
                    BibSort::Author,
                    BibSort::Title,
                    BibSort::Citations,
                ]
                .map(|sort| (sort, self.t(sort.label()))),
                cx,
                |c, sort| c.bib_sort = sort,
            ),
            Field::BibTagPresets if c.dialog.editing == EditField::BibTagPresets => self
                .edit_control(cx)
                .debug_selector(|| "bib-tag-presets-editor".into()),
            Field::BibTagPresets => {
                let mode = self.theme.mode();
                let host = mode.surfaces().input_bg;
                let label = if c.bib_tag_presets.is_empty() {
                    self.t(K::BibNoTagPresets)
                } else {
                    c.bib_tag_presets.clone()
                };
                let tip = label.clone();
                div().child(
                    UiButton::new("bib-tag-presets", mode, host, self.t(K::BibTagPresets))
                        .variant(ButtonVariant::Outlined)
                        .frame()
                        .debug_selector(|| "bib-tag-presets".into())
                        .justify_start()
                        .cursor_text()
                        .bg(rgb(host))
                        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                        .on_click(
                            cx.listener(|s, _, w, cx| {
                                s.start_edit(EditField::BibTagPresets, w, cx)
                            }),
                        )
                        .px(px(7.))
                        .text_size(px(12.))
                        .child(div().min_w_0().truncate().child(label)),
                )
            }
            _ => unreachable!(),
        }
    }

    fn appearance_control(&self, field: Field, cx: &mut Cx) -> Div {
        let c = &self.settings;
        match field {
            Field::Language => self.dropdown(
                "language-select",
                if c.translations.is_some() {
                    K::Language
                } else if c.english {
                    K::LanguageEnUs
                } else {
                    K::LanguageZhCn
                },
                [
                    (K::LanguageZhCn, self.t(K::LanguageZhCn)),
                    (K::LanguageEnUs, self.t(K::LanguageEnUs)),
                    (K::Language, self.t(K::CustomJson)),
                ],
                cx,
                Self::command,
            ),
            Field::Theme => self.dropdown(
                "theme-select",
                if c.light { K::ThemeLight } else { K::ThemeDark },
                [
                    (K::ThemeDark, self.t(K::Obsidian)),
                    (K::ThemeLight, self.t(K::ThemeLight)),
                ],
                cx,
                Self::command,
            ),
            Field::Sidebar => self.select(
                "sidebar-select",
                c.pinned,
                [(true, self.t(K::Docked)), (false, self.t(K::Floating))],
                cx,
                |c, v| c.pinned = v,
            ),
            _ => unreachable!(),
        }
    }
    fn preview_control(&self, field: Field, cx: &mut Cx) -> Div {
        let c = &self.settings;
        match field {
            Field::Sync => self.dropdown(
                "preview-sync",
                if c.click_only {
                    K::ClickOnly
                } else {
                    K::FollowCursor
                },
                [K::FollowCursor, K::ClickOnly].map(|k| (k, self.t(k))),
                cx,
                Self::command,
            ),
            Field::Zoom => self.select(
                "default-zoom",
                c.default_zoom,
                [
                    (Zoom::FitWidth, self.t(K::FitWidth)),
                    (Zoom::FitPage, self.t(K::FitPage)),
                    (Zoom::Actual, "100%".into()),
                ],
                cx,
                |c, v| c.default_zoom = v,
            ),
            Field::Resources => row()
                .gap(px(16.))
                .flex_wrap()
                .child(self.select(
                    "preview-budget",
                    c.budget,
                    CACHE_OPTIONS.map(|v| (v, format!("{v} MiB"))),
                    cx,
                    |c, v| c.budget = v,
                ))
                .child(
                    row()
                        .gap(px(10.))
                        .max_w_full()
                        .child(self.t(K::RasterThreads))
                        .child(
                            self.select(
                                "raster-workers",
                                c.render_workers,
                                std::iter::once((None, self.t(K::SystemDefault))).chain(
                                    typeditor_preview::layout::RenderEngine::worker_count_range()
                                        .map(|v| (Some(v), v.to_string())),
                                ),
                                cx,
                                |c, v| c.render_workers = v,
                            ),
                        ),
                ),
            _ => unreachable!(),
        }
    }
    fn shortcut_columns(&self, layout: SheetLayout, filter: &Entity<Filter>, cx: &mut Cx) -> Div {
        let state = filter.clone();
        let label = |mac| if mac { "macOS" } else { "Windows / Linux" };
        row()
            .min_h(px(26.))
            .text_color(rgb(self.ui().text_secondary))
            .child(div().flex_1().child(self.t(K::CommandColumn)))
            .map(|d| {
                if layout.width < 480. {
                    d.child(self.form_button(
                        "shortcut-platform",
                        "retry",
                        label(filter.read(cx).mac).into(),
                        true,
                        cx,
                        move |_, _, cx| {
                            state.update(cx, |f, cx| {
                                f.mac = !f.mac;
                                cx.notify()
                            })
                        },
                    ))
                } else {
                    d.children([false, true].map(|mac| div().w(px(136.)).child(label(mac))))
                }
            })
    }
    fn shortcut_line(&self, layout: SheetLayout, mac: bool, title: &str, binding: &str) -> Div {
        let ui = self.ui();
        col().children(binding.split(" / ").enumerate().map(|(i, chord)| {
            row()
                .min_h(px(26.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(i == 0, |d| d.child(title.to_owned())),
                )
                .children(
                    [false, true]
                        .into_iter()
                        .filter(|m| layout.width >= 480. || *m == mac)
                        .map(|m| {
                            row().w(px(136.)).gap(px(3.)).text_size(px(12.)).children(
                                chord.split('+').map(|key| {
                                    let text = match (m, key) {
                                        (true, "Ctrl") => "⌘",
                                        (true, "Shift") => "⇧",
                                        (true, "Alt") => "⌥",
                                        _ => key,
                                    };
                                    div()
                                        .rounded(px(ROW_RADIUS))
                                        .border_1()
                                        .border_color(rgb(ui.border_strong))
                                        .bg(rgb(ui.bg_elevated))
                                        .px(px(4.))
                                        .line_height(px(17.))
                                        .child(text.to_owned())
                                }),
                            )
                        }),
                )
        }))
    }
}

// Keep the focus halo inside the viewport. Only
// entering a slot scrolls it into view, so wheel scrolling remains free.
fn focus_slot(
    field: Field,
    scroll: &ScrollHandle,
    remount: Option<&SharedString>,
    filter: &Entity<Filter>,
    w: &mut Window,
    cx: &mut Cx,
) -> Stateful<Div> {
    let key = SharedString::from(format!("slot-{field:?}"));
    let state = w.use_keyed_state(key.clone(), cx, |_, cx| {
        (cx.focus_handle(), std::cell::Cell::new(false))
    });
    let (focus, previous) = state.read(cx);
    let focused = focus.contains_focused(w, cx);
    let reveal = !previous.replace(focused) && focused;
    let focus = focus.clone();
    let mut context = KeyContext::default();
    context.set("settings-field", key.clone());
    // A filtered-out component may have released its old focus handle.
    // Resolve the replacement only after the new tab order is available.
    if remount == Some(&key) {
        let target = focus.clone();
        w.defer(cx, move |w, cx| {
            if !target.contains_focused(w, cx) {
                w.focus(&target, cx);
                w.focus_next(cx);
            }
        });
    }

    div()
        .flex_shrink_0()
        .when(reveal, |d| {
            let scroll = scroll.clone();
            let filter = filter.downgrade();
            d.on_children_prepainted(move |boxes, w, cx| {
                let Some(bounds) = boxes.first() else {
                    return;
                };
                let view = scroll.bounds();
                let gap = px(typeditor_theme::tokens::FOCUS_CLEARANCE);
                let delta = if bounds.top() < view.top() + gap {
                    view.top() + gap - bounds.top()
                } else if bounds.bottom() > view.bottom() - gap {
                    view.bottom() - gap - bounds.bottom()
                } else {
                    return;
                };
                scroll.set_offset(scroll.offset() + point(px(0.), delta));
                let filter = filter.clone();
                w.defer(cx, move |_, cx| {
                    if let Some(filter) = filter.upgrade() {
                        filter.update(cx, |_, cx| cx.notify());
                    }
                });
            })
        })
        .id(key)
        .key_context(context)
        .track_focus(&focus)
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn bibliography_catalog_finds_each_preference_in_both_languages() {
    use crate::shell::tests::{WORKFLOW, project_window};

    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|_, cx| {
        shell.update(cx, |s, _| {
            let cases = [
                (Field::BibView, K::BibDisplay, "source", "源码"),
                (Field::BibSort, K::BibDisplay, "order", "排序"),
                (
                    Field::Check(Check::BibAuthors),
                    K::BibDisplay,
                    "authors",
                    "作者",
                ),
                (
                    Field::Check(Check::BibVenueYear),
                    K::BibDisplay,
                    "journal",
                    "期刊",
                ),
                (
                    Field::Check(Check::BibTags),
                    K::BibDisplay,
                    "keywords",
                    "关键词",
                ),
                (Field::Check(Check::BibDoiUrl), K::BibDisplay, "doi", "链接"),
                (
                    Field::Check(Check::BibAbstract),
                    K::BibDisplay,
                    "abstract",
                    "摘要",
                ),
                (
                    Field::Check(Check::BibCitedBadge),
                    K::BibDisplay,
                    "badge",
                    "徽标",
                ),
                (Field::BibTagPresets, K::BibEditing, "presets", "预设"),
                (
                    Field::Check(Check::BibStripPrivateFields),
                    K::BibExportSlim,
                    "private fields",
                    "私有字段",
                ),
            ];
            let group = Bibliography.parent().expect("bibliography group");
            assert_eq!(GROUPS[group].0, K::TypstEngine);
            for english in [false, true] {
                s.settings.use_builtin_locale(english);
                s.tr = s.settings.bundle();
                let title = s.t(K::BibSettings);
                let matches = Matches::new(s, &title);
                assert_eq!(matches.count, cases.len());
                assert_eq!(matches.pages, [Bibliography]);
                for (row, (field, section, en, zh)) in matches.rows.iter().zip(cases) {
                    assert_eq!(row.field, field);
                    assert_eq!(row.section, Some(section));
                    for term in [row.title.as_str(), if english { en } else { zh }] {
                        let query = format!("{title} {term}");
                        assert!(
                            Matches::new(s, &query)
                                .rows
                                .iter()
                                .any(|r| r.field == field),
                            "{query}"
                        );
                    }
                }
            }
        })
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn matches_cache_reuses_rows_and_tracks_catalog_dependencies() {
    use crate::shell::tests::{WORKFLOW, project_window};

    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|_, cx| {
        shell.update(cx, |s, _| {
            let mut cache = MatchesCache::default();
            let rows = cache.get(s, "").rows.as_ptr();
            s.settings.light = !s.settings.light;
            assert_eq!(cache.get(s, "").rows.as_ptr(), rows);
            assert_eq!(cache.get(s, "somemissingterm").count, 0);
            let rows = cache.get(s, "").rows.as_ptr();

            s.settings.english = true;
            s.tr = s.settings.bundle();
            assert_ne!(cache.get(s, "").rows.as_ptr(), rows);
            let query = "uniquehint";
            assert_eq!(cache.get(s, query).count, 0);
            s.settings
                .install_locale(
                    r#"{"ThemeHint":"uniquehint","Copied":"Clipboard saved","Enabled":"Harness active"}"#
                        .into(),
                )
                .unwrap();
            s.tr = s.settings.bundle();
            assert_eq!(s.t(K::Copied), "Clipboard saved");
            assert_eq!(s.t(K::Enabled), "Harness active");
            let harness_row = cache
                .get(s, "Harness active")
                .rows
                .iter()
                .find(|entry| entry.field == Field::Check(Check::Harness))
                .expect("localized harness setting");
            assert_eq!(harness_row.title, "Harness active");
            let tag = s.tr.locale().tag().to_owned();
            assert_eq!(cache.get(s, query).count, 1);
            s.settings
                .install_locale(r#"{"ThemeHint":"replacementhint"}"#.into())
                .unwrap();
            s.tr = s.settings.bundle();
            assert_eq!(s.tr.locale().tag(), tag);
            assert_eq!(cache.get(s, query).count, 0);

            let query = "uniqueprofilename";
            assert_eq!(cache.get(s, query).count, 0);
            let profile_count = s.settings.profiles().len();
            s.settings.dialog.editing = EditField::AgentName;
            assert!(s.settings.accept(query));
            assert_eq!(s.settings.profiles().len(), profile_count);
            assert_eq!(cache.get(s, query).count, 1);

            assert!(s.live.connected());
            let rows = cache.get(s, "").rows.as_ptr();
            s.live.snapshot.options[0].choices[0].label =
                typeditor_ai::ChoiceLabel::Peer("different label".into());
            assert_eq!(cache.get(s, "").rows.as_ptr(), rows);
            let query = "uniqueliveterm";
            assert_eq!(cache.get(s, query).count, 0);
            s.live.snapshot.options[0].name = typeditor_ai::ConfigName::Peer(query.into());
            assert_eq!(cache.get(s, query).count, 1);
            let query = "uniqueliveid";
            assert_eq!(cache.get(s, query).count, 0);
            s.live.snapshot.options[0].id = query.into();
            assert_eq!(cache.get(s, query).count, 1);
            let choices = std::mem::take(&mut s.live.snapshot.options[0].choices);
            assert_eq!(cache.get(s, query).count, 0);
            s.live.snapshot.options[0].choices = choices;
            assert_eq!(cache.get(s, query).count, 1);
            s.live.connecting = true;
            assert_eq!(cache.get(s, query).count, 0);
            assert!(
                cache
                    .get(s, "")
                    .rows
                    .iter()
                    .any(|r| r.field == Field::Model)
            );
            s.live.connecting = false;
            assert_eq!(cache.get(s, query).count, 1);
            s.settings.agent.active = "missing-profile".into();
            assert_eq!(cache.get(s, query).count, 0);
            assert!(
                !cache
                    .get(s, "")
                    .rows
                    .iter()
                    .any(|r| r.field == Field::Model)
            );
        })
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn navigation_notifies_the_sheet_without_notifying_workbench() {
    use crate::shell::tests::{WORKFLOW, welcome_window};
    use gpui::size;
    use std::cell::Cell;

    let _lane = WORKFLOW.lock();
    // A loaded project's background events can notify the shell independently.
    let mut settings = AppSettings {
        reduce: true,
        ..AppSettings::default()
    };
    settings.set_probe_state(false, true);
    let (app, mut v, shell) = welcome_window(settings, size(px(1440.), px(900.)));
    v.update(|w, cx| shell.update(cx, |s, cx| s.show(Modal::Settings, w, cx)));
    v.run_until_parked();

    let shell_notifications = Rc::new(Cell::new(0));
    let sheet_notifications = Rc::new(Cell::new(0));
    let observers = v.update(|_, cx| {
        let sheet = shell.read(cx).overlay.settings.clone().expect("open sheet");
        let shell_notifications = shell_notifications.clone();
        let sheet_notifications = sheet_notifications.clone();
        [
            cx.observe(&shell, move |_, _| {
                shell_notifications.set(shell_notifications.get() + 1);
            }),
            cx.observe(&sheet, move |_, _| {
                sheet_notifications.set(sheet_notifications.get() + 1);
            }),
        ]
    });
    for (id, page) in [
        ("settings-tab-3", Typography),
        ("settings-toggle-1", Typography),
        ("settings-tab-5", Compiler),
        ("settings-back", Typography),
        ("settings-forward", Compiler),
    ] {
        let bounds = v.debug_bounds(id).expect(id);
        v.simulate_click(bounds.center(), Default::default());
        v.run_until_parked();
        v.update(|_, cx| assert_eq!(shell.read(cx).settings.dialog.category, page));
        assert_eq!(shell_notifications.get(), 0, "{id}");
        assert!(sheet_notifications.replace(0) > 0, "{id}");
    }

    v.simulate_keystrokes("left left");
    v.run_until_parked();
    assert!(v.debug_bounds("settings-tab-5").is_none());
    assert_eq!(shell_notifications.get(), 0);
    assert!(sheet_notifications.replace(0) > 0);
    v.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    v.simulate_input("missingquery");
    v.run_until_parked();
    assert!(v.debug_bounds("clear-empty").is_some());
    assert_eq!(shell_notifications.get(), 0);
    assert!(sheet_notifications.replace(0) > 0);
    v.simulate_keystrokes("escape");
    v.run_until_parked();
    assert!(v.debug_bounds("clear-empty").is_none());
    assert_eq!(shell_notifications.get(), 0);
    assert!(sheet_notifications.replace(0) > 0);

    v.simulate_keystrokes("escape");
    v.run_until_parked();
    assert!(v.debug_bounds("settings-dialog").is_none());
    assert!(shell_notifications.get() > 0);
    drop(observers);
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn dismiss_releases_settings_and_draft_even_during_exit_motion() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.overlay.settings.is_none());
            s.settings.reduce = false;
            s.show(Modal::Settings, w, cx);
        })
    });
    v.run_until_parked();
    let (modal, search, draft, fonts) = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let sheet = s.overlay.settings.as_ref().unwrap();
            let modal = sheet.downgrade();
            let view = sheet.read(cx);
            let search = view.search.downgrade();
            let matches = view
                .matches
                .entry
                .as_ref()
                .expect("rendered sheet")
                .hits
                .rows
                .as_ptr();
            let draft = s.overlay.input.downgrade();
            let fonts = s.settings.dialog.system_fonts.clone();
            assert!(fonts.upgrade().is_some());
            s.dismiss(w, cx);
            assert!(s.overlay.settings.is_none());
            assert!(s.settings.dialog.system_fonts.upgrade().is_none());
            let exit = s.motion.exiting_sheet.as_ref().expect("exiting sheet");
            let filter = exit.read(cx);
            let mut cache = filter
                .exiting_matches
                .as_ref()
                .expect("exiting matches")
                .borrow_mut();
            assert_eq!(cache.get(s, &filter.query).rows.as_ptr(), matches);
            (modal, search, draft, fonts)
        })
    });
    v.run_until_parked();
    assert!(modal.upgrade().is_none());
    assert!(search.upgrade().is_none());
    assert!(draft.upgrade().is_none());
    assert!(fonts.upgrade().is_none());
    app.quit();
}
