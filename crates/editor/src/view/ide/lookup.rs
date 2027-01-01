use super::*;
use TextKey as K;
use edits::Acceptance;
use gpui::{KeymapVersion, ScrollStrategy, UniformListScrollHandle, uniform_list};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

gpui::actions!(typeditor, [InsertCompletion, ReplaceCompletion]);

struct LookupBindings;
impl gpui::Global for LookupBindings {}

const LOOKUP: &str = "TypeditorLookup";
const MAX_VISIBLE_ROWS: usize = 10;
const QUICK_DOC_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-q"
} else {
    "ctrl-q"
};

pub(super) fn install_bindings(cx: &mut App) {
    if !cx.has_global::<LookupBindings>() {
        cx.set_global(LookupBindings);
        cx.bind_keys([
            gpui::KeyBinding::new("enter", InsertCompletion, Some(LOOKUP)),
            gpui::KeyBinding::new("tab", ReplaceCompletion, Some(LOOKUP)),
        ]);
    }
}

fn lookup_context() -> gpui::KeyContext {
    let mut context = gpui::KeyContext::default();
    context.add("Typeditor");
    context.add(LOOKUP);
    context
}

fn binding_label(w: &Window, action: &dyn gpui::Action) -> Option<String> {
    use gpui::AsKeystroke;
    let binding = w.highest_precedence_binding_for_action_in_context(action, lookup_context())?;
    Some(
        binding
            .keystrokes()
            .iter()
            .map(|k| gpui_component::kbd::Kbd::format(k.as_keystroke()))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn key_label(key: &'static str) -> String {
    gpui::Keystroke::parse(key)
        .map(|k| gpui_component::kbd::Kbd::format(&k))
        .unwrap_or_else(|_| key.to_owned())
}

struct FooterLabels {
    edit: [SharedString; 3],
    confirm: [SharedString; 3],
}

impl FooterLabels {
    fn new(
        enter: Option<&str>,
        tab: Option<&str>,
        [insert, replace, confirm]: [&str; 3],
        quick_doc: &str,
        escape: &str,
    ) -> Self {
        let mut edit = String::new();
        if let Some(key) = enter {
            edit = format!("{key} {insert}");
        }
        if let Some(key) = tab {
            if !edit.is_empty() {
                edit.push_str(" · ");
            }
            edit.push_str(key);
            edit.push(' ');
            edit.push_str(replace);
        }
        let keys = match (enter, tab) {
            (Some(a), Some(b)) => format!("{a} / {b}"),
            (Some(key), None) | (None, Some(key)) => key.to_owned(),
            (None, None) => String::new(),
        };
        let variants = |base: String| {
            let with_escape = format!("{base} · {escape}");
            let with_doc = format!("{base} · {quick_doc} · {escape}");
            [base.into(), with_escape.into(), with_doc.into()]
        };
        Self {
            edit: variants(edit),
            confirm: variants(format!("{keys} {confirm}")),
        }
    }

    fn label(&self, insert_range: bool, width: Pixels, has_doc: bool) -> SharedString {
        let variants = if insert_range {
            &self.edit
        } else {
            &self.confirm
        };
        let index = if width >= px(280.) && has_doc {
            2
        } else if width >= px(220.) {
            1
        } else {
            0
        };
        variants[index].clone()
    }
}

struct CachedFooter {
    version: KeymapVersion,
    strings: Arc<dyn Translator>,
    labels: FooterLabels,
}

pub(super) enum Choices {
    Lookup(Vec<LspCompletionItem>),
    Actions(Vec<LspCodeAction>),
}

impl Choices {
    fn len(&self) -> usize {
        match self {
            Self::Lookup(items) => items.len(),
            Self::Actions(items) => items.len(),
        }
    }

    pub(super) fn row<'a>(
        &'a self,
        i: usize,
        tr: &'a dyn Translator,
    ) -> (Cow<'a, str>, Option<&'a str>, Option<u32>) {
        match self {
            Self::Lookup(items) => {
                let item = &items[i];
                let tail = item
                    .detail
                    .as_deref()
                    .and_then(|s| s.lines().next())
                    .filter(|s| !s.is_empty() && *s != item.label);
                (Cow::Borrowed(&item.label), tail, item.kind)
            }
            Self::Actions(items) => {
                let title = items[i].title.as_str();
                (
                    refactor::action_title(tr, title).unwrap_or(Cow::Borrowed(title)),
                    None,
                    None,
                )
            }
        }
    }
}

/// Explicit requests may replace the list when docking is impossible.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Documentation {
    #[default]
    Off,
    Auto,
    Requested,
    Docked,
    AutoDockedCitation,
    Standalone,
}

impl Documentation {
    pub fn visible(self) -> bool {
        matches!(
            self,
            Self::Docked | Self::AutoDockedCitation | Self::Standalone
        )
    }
}

pub(super) struct Menu {
    pub choices: Rc<Choices>,
    pub start: usize,
    pub prefix: SharedString,
    pub width: Pixels,
    pub selected: usize,
    pub rows: usize,
    pub scroll: UniformListScrollHandle,
    rail: scroll::Rail,
    pub documentation: Documentation,
    pub preview: Option<Document>,
    local_citations: usize,
    footer: RefCell<Option<Box<CachedFooter>>>,
}

fn scan_matches(label: &str, prefix: &str, mut hit: impl FnMut(Range<usize>)) -> bool {
    let mut wanted = prefix.graphemes(true);
    let Some(mut next) = wanted.next() else {
        return false;
    };
    for (at, grapheme) in label.grapheme_indices(true) {
        if grapheme.eq_ignore_ascii_case(next)
            || grapheme
                .chars()
                .flat_map(char::to_lowercase)
                .eq(next.chars().flat_map(char::to_lowercase))
        {
            hit(at..at + grapheme.len());
            let Some(grapheme) = wanted.next() else {
                return true;
            };
            next = grapheme;
        }
    }
    false
}

pub(super) fn matches_prefix(label: &str, prefix: &str) -> bool {
    scan_matches(label, prefix, |_| {})
}

pub(super) fn matches(label: &str, prefix: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    if scan_matches(label, prefix, |range| ranges.push(range)) {
        ranges
    } else {
        Vec::new()
    }
}

fn filter_completions(
    mut items: Vec<LspCompletionItem>,
    prefix: &str,
    range: Range<usize>,
) -> Vec<LspCompletionItem> {
    items.retain(|item| {
        // Both ranges must contain the request position. The decoder already
        // checked that the insertion prefix fits in the replacement range.
        if item
            .insert_range_utf8
            .as_ref()
            .is_some_and(|r| range.end < r.start || range.end > r.end)
        {
            return false;
        }
        let candidate = item.filter_text.as_deref().unwrap_or(&item.label);
        // Contextual edits may replace a different prefix (e.g. paths).
        prefix.is_empty()
            || item
                .text_edit
                .as_ref()
                .is_some_and(|e| e.range_utf8.start != range.start)
            || matches_prefix(candidate, prefix)
    });
    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    items
}

impl Menu {
    pub fn new(
        choices: Choices,
        start: usize,
        prefix: String,
        w: &Window,
        v: &EditorView,
        cx: &App,
    ) -> Self {
        Self::with_citations(choices, start, prefix, 0, w, v, cx)
    }

    fn with_citations(
        choices: Choices,
        start: usize,
        prefix: String,
        local_citations: usize,
        w: &Window,
        v: &EditorView,
        cx: &App,
    ) -> Self {
        let count = choices.len().min(MAX_VISIBLE_ROWS);
        let width = Self::measure_width(&choices, 0..count, w, v, cx);
        let mut menu = Self {
            start,
            prefix: prefix.into(),
            width,
            selected: 0,
            rows: count,
            scroll: UniformListScrollHandle::new(),
            rail: Default::default(),
            documentation: if local_citations != 0
                || (v.ide.auto_docs && matches!(&choices, Choices::Lookup(_)))
            {
                Documentation::Auto
            } else {
                Documentation::Off
            },
            choices: Rc::new(choices),
            preview: None,
            local_citations,
            footer: RefCell::default(),
        };
        menu.select(0);
        menu
    }

    fn measure_width(
        choices: &Choices,
        rows: Range<usize>,
        w: &Window,
        v: &EditorView,
        cx: &App,
    ) -> Pixels {
        rows.map(|i| {
            let (name, tail, _) = choices.row(i, v.strings.as_ref());
            let label = v.measure(&name, 13., FontWeight::BOLD, w, cx);
            label
                + tail.map_or(px(56.), |s| {
                    v.measure(s, 12., FontWeight::NORMAL, w, cx) + px(64.)
                })
        })
        .max()
        .unwrap_or_default()
        .clamp(px(280.), px(560.))
    }
    pub fn actions(&self) -> bool {
        matches!(&*self.choices, Choices::Actions(_))
    }
    pub fn selected_citation(&self) -> bool {
        self.selected < self.local_citations
    }
    pub fn citation_lookup(&self) -> bool {
        self.local_citations != 0
    }
    pub fn metrics(&self) -> (usize, f32, f32) {
        let (row, extra) = if self.actions() {
            (26., 8.)
        } else {
            (24., 30.)
        };
        (self.choices.len().min(MAX_VISIBLE_ROWS), row, extra)
    }
    pub fn select(&mut self, i: usize) {
        self.selected = i;
        self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        self.preview = if let Choices::Lookup(items) = &*self.choices {
            let item = &items[i];
            item.documentation_markdown
                .as_ref()
                .filter(|body| !body.trim().is_empty())
                .map(|body| {
                    let signature = (!self.selected_citation()).then(|| {
                        item.detail
                            .as_ref()
                            .filter(|s| s.contains('('))
                            .unwrap_or(&item.label)
                            .clone()
                    });
                    Document::markdown(signature, body.clone())
                })
        } else {
            None
        };
    }
}

impl EditorView {
    /// GPUI's root binds Tab to focus traversal. Override it only while a
    /// visible list owns input, never for an IME or standalone QuickDoc.
    pub(in crate::view) fn lookup_events(&self, root: Div, cx: &mut Context<Self>) -> Div {
        if self.ime.composing
            || !matches!(self.ide.current(), Some(Card::Completion(m)) if m.documentation != Documentation::Standalone)
        {
            return root;
        }
        root.key_context(lookup_context())
            .on_action(
                cx.listener(|v, _: &InsertCompletion, w, cx| v.accept(Acceptance::Insert, w, cx)),
            )
            .on_action(
                cx.listener(|v, _: &ReplaceCompletion, w, cx| v.accept(Acceptance::Replace, w, cx)),
            )
    }

    pub fn trigger_completion(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.complete(true, w, cx);
    }

    pub(super) fn complete(&mut self, explicit: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.ime.composing || self.ide.renaming() {
            return;
        }
        let head = self.selection.head_utf8;
        if !self.citations.is_empty()
            && let Some(range) = self.citation_query(head)
        {
            self.complete_citations(range, explicit, w, cx);
            return;
        }
        if !explicit && self.ide.binding.is_none() {
            return;
        }
        let mut start = head;
        while start > 0 && head - start < 512 {
            let at = self.committed.floor_char_boundary(start - 1);
            if !typst_syntax::is_id_continue(self.committed.char(at)) {
                break;
            }
            start = at;
        }
        let prefix = self.committed.slice(start..head).to_string();
        let executor = cx.background_executor().clone();
        self.request(
            if explicit { 0 } else { 75 },
            w,
            cx,
            move |c, p| {
                let request = c.complete(p, head);
                async move {
                    let items = request.await?;
                    // Large standard-library and package lists must not sort on the UI thread.
                    executor
                        .spawn(async move {
                            let items = filter_completions(items, &prefix, start..head);
                            Ok((prefix, items))
                        })
                        .await
                }
            },
            move |v, (prefix, items), w, cx| {
                if items.is_empty() {
                    if explicit {
                        v.notice(v.strings.text(TextKey::NoResults), cx);
                    }
                    return;
                }
                let menu = Menu::new(Choices::Lookup(items), start, prefix, w, v, cx);
                v.ide.popup.show(Card::Completion(menu), cx);
            },
        );
    }

    fn complete_citations(
        &mut self,
        range: Range<usize>,
        explicit: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ide.close_card(cx);
        self.ide.citation_active = true;
        cx.notify();

        let serial = self.ide.serial;
        let rev = self.rev;
        let (start, head) = (range.start, range.end);
        let current = move |v: &Self| {
            v.ide.citation_active
                && v.ide.serial == serial
                && v.rev == rev
                && v.selection.head_utf8 == head
                && !v.ime.composing
        };
        let prefix = self.committed.slice(range.clone()).to_string();
        let suffix_end =
            citation_context::ref_end(&self.committed, start).filter(|&end| end > head);
        let entries = self.citations.clone();
        let binding = self.ide.binding.clone();
        self.ide.task = Some(cx.spawn_in(w, async move |view, cx| {
            let executor = cx.background_executor().clone();
            let bound = binding.is_some();
            let delay = (bound && !explicit).then(|| executor.timer(Duration::from_millis(75)));
            let query = prefix.clone();
            let (mut local, display) = executor
                .spawn(async move {
                    let mut local = citation::completions(&entries, &query, range);
                    if let Some(end) = suffix_end {
                        for item in &mut local {
                            if let Some(edit) = &mut item.text_edit {
                                item.insert_range_utf8 = Some(edit.range_utf8.clone());
                                edit.range_utf8.end = end;
                            }
                        }
                    }
                    let display = (bound && !local.is_empty()).then(|| local.clone());
                    (local, display)
                })
                .await;
            let local_count = local.len();
            let (prefix, remote) = if let Some((client, path)) = binding {
                let published = cx.update(|w, cx| {
                    view.update(cx, |v, cx| {
                        if !current(v) {
                            return false;
                        }
                        if let Some(display) = display {
                            v.publish_citations(display, start, prefix.clone(), local_count, w, cx);
                        }
                        true
                    })
                });
                if !matches!(published, Ok(Ok(true))) {
                    return;
                }
                if let Some(delay) = delay {
                    delay.await;
                }
                match client.complete(&path, head).await {
                    Ok(items) if !items.is_empty() => {
                        executor
                            .spawn(async move {
                                let items = filter_completions(items, &prefix, start..head);
                                citation::merge(&mut local, items);
                                (prefix, Ok(local))
                            })
                            .await
                    }
                    Ok(_) => (prefix, Ok(local)),
                    Err(error) => (prefix, Err(error)),
                }
            } else {
                (prefix, Ok(local))
            };
            // A disconnected window or editor has no result to update.
            drop(cx.update(|w, cx| {
                view.update(cx, |v, cx| {
                    if !current(v) {
                        return;
                    }
                    v.ide.task = None;
                    match remote {
                        Ok(items) if !items.is_empty() && (!bound || local_count == 0) => {
                            v.publish_citations(items, start, prefix, local_count, w, cx);
                        }
                        Ok(items) if items.len() > local_count => {
                            let count = items.len().min(MAX_VISIBLE_ROWS);
                            let choices = Choices::Lookup(items);
                            let added_width = (local_count < count).then(|| {
                                Menu::measure_width(&choices, local_count..count, w, v, cx)
                            });
                            if v.ide.popup.open
                                && let Some(Card::Completion(menu)) = &mut v.ide.popup.card
                            {
                                // Appending preserves each displayed index, the
                                // selection, scroll position and QuickDoc state.
                                if let Some(width) = added_width {
                                    menu.width = menu.width.max(width);
                                }
                                menu.choices = Rc::new(choices);
                                cx.notify();
                            }
                        }
                        other if local_count == 0 => {
                            v.ide.citation_active = false;
                            if explicit {
                                match other {
                                    Err(LspError::Cancelled) => {}
                                    Err(error) => v.notice(error.to_string(), cx),
                                    Ok(_) => v.notice(v.strings.text(TextKey::NoResults), cx),
                                }
                            }
                        }
                        _ => {}
                    }
                })
            }));
        }));
    }

    fn publish_citations(
        &mut self,
        items: Vec<LspCompletionItem>,
        start: usize,
        prefix: String,
        local_count: usize,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let menu = Menu::with_citations(
            Choices::Lookup(items),
            start,
            prefix,
            local_count,
            w,
            self,
            cx,
        );
        self.ide.popup.show(Card::Completion(menu), cx);
        cx.notify();
    }

    pub(in crate::view) fn commit_character(
        &mut self,
        ch: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Card::Completion(menu)) = self.ide.current() else {
            return false;
        };
        let Choices::Lookup(items) = &*menu.choices else {
            return false;
        };
        if ch.chars().count() != 1
            || !items[menu.selected]
                .commit_characters
                .iter()
                .any(|s| s == ch)
        {
            return false;
        }
        self.accept(Acceptance::Commit(ch), w, cx);
        true
    }

    fn accept(&mut self, mode: Acceptance<'_>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Card::Completion(menu)) = self.ide.current() else {
            return;
        };
        match &*menu.choices {
            Choices::Actions(items) => {
                let item = &items[menu.selected];
                if let Some(edit) = item.edit.clone() {
                    let title = menu
                        .choices
                        .row(menu.selected, self.strings.as_ref())
                        .0
                        .into_owned();
                    self.ide.dismiss(cx);
                    self.ide.actions = Default::default();
                    cx.emit(LspEditorEvent::ApplyWorkspaceEdit { title, edit });
                }
            }
            Choices::Lookup(items) => {
                let fallback = if self.selected_range().is_empty() {
                    menu.start..self.selection.head_utf8
                } else {
                    self.selected_range()
                };
                let edit = edits::insertion(&self.committed, &items[menu.selected], fallback, mode);
                self.ide.dismiss(cx);
                if let Some(edit) = edit {
                    self.ide.inserting = true;
                    self.apply_replacement(
                        edit.range,
                        &edit.text,
                        Some(edit.focus),
                        Some(w),
                        edit.gaps,
                        cx,
                    );
                    self.ide.inserting = false;
                } else {
                    self.notice(self.strings.text(TextKey::InvalidRange), cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !self.ide.popup.open {
            return false;
        }
        let Some(Card::Completion(menu)) = &mut self.ide.popup.card else {
            return self.doc_key(key, cx);
        };
        if menu.documentation == Documentation::Standalone {
            return self.doc_key(key, cx);
        }
        let n = menu.choices.len();
        let i = menu.selected;
        match key {
            "up" => menu.select((i + n - 1) % n),
            "down" => menu.select((i + 1) % n),
            "pageup" => menu.select(i.saturating_sub(menu.rows)),
            "pagedown" => menu.select((i + menu.rows).min(n - 1)),
            _ => return false,
        }
        true
    }

    pub(super) fn menu_view(
        &self,
        menu: &Menu,
        width: Pixels,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (_, row, _) = menu.metrics();
        let height = px(row * menu.rows as f32);
        let palette = self.palette;
        let ui = palette.ui;
        let surface = palette.surfaces;
        let hover =
            typeditor_theme::tokens::Theme::new(palette.mode).hover_surface(surface.popup_bg);
        let choices = menu.choices.clone();
        let selected = menu.selected;
        let prefix = menu.prefix.clone();
        let owner = cx.weak_entity();
        let serial = self.ide.serial;
        let actions = menu.actions();
        let font = self.mono(cx);
        let strings = self.strings.clone();
        let list = uniform_list("lsp-items", choices.len(), move |range, _, _| {
            range
                .map(|i| {
                    let (name, tail, kind) = choices.row(i, strings.as_ref());
                    let active = i == selected;
                    let highlights = matches(&name, &prefix).into_iter().map(|r| {
                        (
                            r,
                            HighlightStyle {
                                color: Some(rgb(ui.accent_brand).into()),
                                font_weight: Some(FontWeight::BOLD),
                                ..Default::default()
                            },
                        )
                    });
                    let owner = owner.clone();
                    let (icon, divider) = match &*choices {
                        Choices::Lookup(_) => (icons::kind(kind, &name), false),
                        Choices::Actions(items) => {
                            let group = refactor::action_group(&items[i]);
                            (
                                group.icon(),
                                i > 0 && group != refactor::action_group(&items[i - 1]),
                            )
                        }
                    };
                    let label = StyledText::new(name.into_owned()).with_highlights(highlights);
                    div()
                        .id(("lsp-row", i))
                        .flex()
                        .items_center()
                        .w_full()
                        .h(px(row))
                        .px(px(8.))
                        .rounded(px(4.))
                        .when(active, |d| {
                            d.bg(rgb(surface.active_bg(surface.popup_bg)))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(typeditor_theme::tokens::field_border(
                                    div().absolute().inset_0().rounded(px(4.)),
                                    palette.mode,
                                    active,
                                ))
                        })
                        .when(!active, |d| d.hover(move |s| s.bg(rgb(hover))))
                        .when(divider && !active, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left(px(4.))
                                    .right(px(4.))
                                    .h(px(1.))
                                    .bg(rgb(ui.border_subtle)),
                            )
                        })
                        .child(icons::draw(icon, ui.text_secondary))
                        .child(
                            div()
                                .ml(px(if actions { 8. } else { 6. }))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(!actions, |d| d.font_family(font.clone()))
                                .child(label),
                        )
                        .when_some(tail.filter(|_| width >= px(240.)), |d, s| {
                            d.child(
                                div()
                                    .ml(px(8.))
                                    .max_w((width - px(64.)) * 0.4)
                                    .truncate()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_size(px(12.))
                                    .text_color(rgb(ui.text_secondary))
                                    .child(s.to_owned()),
                            )
                        })
                        .on_mouse_down(MouseButton::Left, move |e, w, cx| {
                            w.prevent_default();
                            cx.stop_propagation();
                            let _ = owner.update(cx, |v, cx| {
                                if serial == v.ide.serial
                                    && v.ide.popup.open
                                    && let Some(Card::Completion(m)) = &mut v.ide.popup.card
                                {
                                    m.select(i);
                                    if actions || e.click_count >= 2 {
                                        v.accept(Acceptance::Insert, w, cx);
                                    }
                                    cx.notify();
                                }
                            });
                        })
                })
                .collect()
        })
        .track_scroll(&menu.scroll)
        .size_full();
        let base = menu.scroll.0.borrow().base_handle.clone();
        let mut column = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(width - px(2.))
            .pt(px(3.))
            .debug_selector(|| "lsp-list".into())
            .child(
                div()
                    .relative()
                    .h(height)
                    .mx(px(3.))
                    .pr(px(10.))
                    .child(list)
                    .child(menu.rail.render(base, ui.text_muted)),
            );
        if let Choices::Lookup(items) = &*menu.choices {
            let version = cx.key_bindings().borrow().version();
            let cached = &mut *menu.footer.borrow_mut();
            // Defaults are installed when the popup opens, after the menu is constructed.
            if cached.as_ref().is_some_and(|footer| {
                footer.version != version || !Arc::ptr_eq(&footer.strings, &self.strings)
            }) {
                *cached = None;
            }
            let footer = cached.get_or_insert_with(|| {
                let enter = binding_label(w, &InsertCompletion);
                let tab = binding_label(w, &ReplaceCompletion);
                Box::new(CachedFooter {
                    version,
                    strings: self.strings.clone(),
                    labels: FooterLabels::new(
                        enter.as_deref(),
                        tab.as_deref(),
                        [
                            self.strings.text(K::Insert),
                            self.strings.text(K::Replace),
                            self.strings.text(K::Confirm),
                        ],
                        &key_label(QUICK_DOC_KEY),
                        &key_label("escape"),
                    ),
                })
            });
            let hint = footer.labels.label(
                items[selected].insert_range_utf8.is_some(),
                width,
                menu.preview.is_some(),
            );
            column = column.child(
                div()
                    .mt(px(3.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .border_t_1()
                    .border_color(rgb(ui.border_subtle))
                    .text_size(px(11.5))
                    .text_color(rgb(ui.text_muted))
                    .truncate()
                    .child(hint),
            );
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_matches_share_grapheme_ranges() {
        let dotted_i = 0..2;
        let cases: &[(&str, &str, &[Range<usize>])] = &[
            ("", "", &[]),
            ("text", "", &[]),
            ("", "t", &[]),
            ("Te文xt", "T文x", &[0..1, 2..5, 5..6]),
            ("Te文xt", "tw", &[]),
            ("aA", "AAA", &[]),
            ("ϑΣ", "ϑσ", &[0..2, 2..4]),
            ("İ", "i\u{307}", std::slice::from_ref(&dotted_i)),
            ("İ", "i", &[]),
            ("E\u{301}日", "e\u{301}日", &[0..3, 3..6]),
            ("E\u{301}", "é", &[]),
            ("👩‍💻測", "👩‍💻測", &[0..11, 11..14]),
            ("👩‍💻測", "👩", &[]),
            ("x🇨🇳👍🏽", "🇨🇳👍🏽", &[1..9, 9..17]),
            ("x🇨🇳👍🏽", "🇨👍", &[]),
        ];
        for &(label, prefix, expected) in cases {
            let ranges = matches(label, prefix);
            assert_eq!(ranges.as_slice(), expected, "{label:?} / {prefix:?}");
            assert_eq!(
                matches_prefix(label, prefix),
                !ranges.is_empty(),
                "{label:?} / {prefix:?}",
            );
        }
    }

    #[test]
    fn footer_variants_follow_width_and_selected_item() {
        let labels = FooterLabels::new(
            Some("Return"),
            Some("Shift Tab"),
            ["插入", "替换", "确认"],
            "Quick Doc",
            "Esc",
        );
        for (insert_range, base) in [
            (true, "Return 插入 · Shift Tab 替换"),
            (false, "Return / Shift Tab 确认"),
        ] {
            for (width, has_doc, suffix) in [
                (219.5, true, ""),
                (220., true, " · Esc"),
                (279.5, true, " · Esc"),
                (280., false, " · Esc"),
                (280., true, " · Quick Doc · Esc"),
            ] {
                assert_eq!(
                    labels.label(insert_range, px(width), has_doc).as_ref(),
                    format!("{base}{suffix}"),
                );
            }
        }
    }

    #[test]
    fn footer_uses_only_bound_acceptance_keys() {
        for (enter, tab, edit, confirm) in [
            (None, Some("Tab"), "Tab Replace", "Tab Confirm"),
            (Some("Return"), None, "Return Insert", "Return Confirm"),
            (None, None, "", " Confirm"),
        ] {
            let labels =
                FooterLabels::new(enter, tab, ["Insert", "Replace", "Confirm"], "Doc", "Esc");
            assert_eq!(labels.label(true, px(200.), false).as_ref(), edit);
            assert_eq!(labels.label(false, px(200.), false).as_ref(), confirm);
        }
    }
}
