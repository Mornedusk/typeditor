use super::*;
use edits::Acceptance;
use gpui::{ScrollStrategy, UniformListScrollHandle, uniform_list};
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

gpui::actions!(typeditor, [InsertCompletion, ReplaceCompletion]);

struct LookupBindings;
impl gpui::Global for LookupBindings {}

const LOOKUP: &str = "TypeditorLookup";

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
    fn row(&self, i: usize) -> (&str, Option<&str>, Option<u32>) {
        match self {
            Self::Lookup(items) => {
                let item = &items[i];
                let tail = item
                    .detail
                    .as_deref()
                    .and_then(|s| s.lines().next())
                    .filter(|s| !s.is_empty() && *s != item.label);
                (item.label.as_str(), tail, item.kind)
            }
            Self::Actions(items) => (&items[i].title, None, None),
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
    Standalone,
}

impl Documentation {
    pub fn visible(self) -> bool {
        matches!(self, Self::Docked | Self::Standalone)
    }
}

pub(super) struct Menu {
    pub choices: Rc<Choices>,
    pub start: usize,
    pub prefix: String,
    pub width: Pixels,
    pub selected: usize,
    pub rows: usize,
    pub scroll: UniformListScrollHandle,
    rail: scroll::Rail,
    pub documentation: Documentation,
    pub preview: Option<Document>,
}

pub(super) fn matches(label: &str, prefix: &str) -> Vec<Range<usize>> {
    let mut wanted = prefix.graphemes(true).peekable();
    let mut ranges = Vec::new();
    for (at, g) in label.grapheme_indices(true) {
        let Some(next) = wanted.peek() else { break };
        if g.eq_ignore_ascii_case(next) || g.to_lowercase() == next.to_lowercase() {
            ranges.push(at..at + g.len());
            wanted.next();
        }
    }
    if wanted.next().is_some() {
        Vec::new()
    } else {
        ranges
    }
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
        let count = choices.len().min(10);
        let width = (0..count)
            .map(|i| {
                let (name, tail, _) = choices.row(i);
                let label = v.measure(name, 13., FontWeight::BOLD, w, cx);
                label
                    + tail.map_or(px(56.), |s| {
                        v.measure(s, 12., FontWeight::NORMAL, w, cx) + px(64.)
                    })
            })
            .max()
            .unwrap_or_default()
            .clamp(px(280.), px(560.));
        let mut menu = Self {
            start,
            prefix,
            width,
            selected: 0,
            rows: count,
            scroll: UniformListScrollHandle::new(),
            rail: Default::default(),
            documentation: if v.ide.auto_docs && matches!(&choices, Choices::Lookup(_)) {
                Documentation::Auto
            } else {
                Documentation::Off
            },
            choices: Rc::new(choices),
            preview: None,
        };
        menu.select(0);
        menu
    }
    pub fn actions(&self) -> bool {
        matches!(&*self.choices, Choices::Actions(_))
    }
    pub fn metrics(&self) -> (usize, f32, f32) {
        let (row, extra) = if self.actions() {
            (26., 8.)
        } else {
            (24., 30.)
        };
        (self.choices.len().min(10), row, extra)
    }
    pub fn select(&mut self, i: usize) {
        self.selected = i;
        self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        self.preview = match &*self.choices {
            Choices::Lookup(items) => items[i]
                .documentation_markdown
                .as_ref()
                .filter(|d| !d.trim().is_empty())
                .map(|d| {
                    let item = &items[i];
                    let sig = item
                        .detail
                        .as_ref()
                        .filter(|s| s.contains('('))
                        .unwrap_or(&item.label);
                    Document::markdown(Some(sig.clone()), d.clone())
                }),
            Choices::Actions(_) => None,
        };
    }
}

impl EditorView {
    /// GPUI's root binds Tab to focus traversal. Override it only while a
    /// visible list owns input, never for an IME or standalone QuickDoc.
    pub(in crate::view) fn lookup_events(&self, root: Div, cx: &mut Context<Self>) -> Div {
        if self.composing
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
        if self.composing {
            return;
        }
        let head = self.selection.head_utf8;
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
                    let mut items = request.await?;
                    // Large standard-library and package lists must not sort on the UI thread.
                    executor
                        .spawn(async move {
                            items.retain(|item| {
                                // Both ranges must contain the request position. The
                                // decoder already checked that insert prefixes replace.
                                if item
                                    .insert_range_utf8
                                    .as_ref()
                                    .is_some_and(|r| head < r.start || head > r.end)
                                {
                                    return false;
                                }
                                let candidate = item.filter_text.as_deref().unwrap_or(&item.label);
                                // Contextual edits may replace a different prefix (e.g. paths).
                                prefix.is_empty()
                                    || item
                                        .text_edit
                                        .as_ref()
                                        .is_some_and(|e| e.range_utf8.start != start)
                                    || !matches(candidate, &prefix).is_empty()
                            });
                            items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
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
                    let title = item.title.clone();
                    self.ide.dismiss();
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
                self.ide.dismiss();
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
        let list = uniform_list("lsp-items", choices.len(), move |range, _, _| {
            range
                .map(|i| {
                    let (name, tail, kind) = choices.row(i);
                    let active = i == selected;
                    let highlights = matches(name, &prefix).into_iter().map(|r| {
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
                    let label = StyledText::new(name.to_owned()).with_highlights(highlights);
                    let (icon, divider) = match &*choices {
                        Choices::Lookup(_) => (icons::kind(kind, name), false),
                        Choices::Actions(items) => {
                            let group = refactor::action_group(&items[i]);
                            (
                                group.icon(),
                                i > 0 && group != refactor::action_group(&items[i - 1]),
                            )
                        }
                    };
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
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .rounded(px(4.))
                                        .border_2()
                                        .border_color(rgb(ui.accent_brand)),
                                )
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
            let enter = binding_label(w, &InsertCompletion);
            let tab = binding_label(w, &ReplaceCompletion);
            let mut hint = if items[selected].insert_range_utf8.is_some() {
                [
                    enter.map(|key| format!("{key} {}", self.localized("插入", "Insert"))),
                    tab.map(|key| format!("{key} {}", self.localized("替换", "Replace"))),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
            } else {
                let keys = enter.into_iter().chain(tab).collect::<Vec<_>>().join(" / ");
                format!("{keys} {}", self.strings.text(TextKey::Confirm))
            };
            if width >= px(280.) && menu.preview.is_some() {
                hint.push_str(" · ");
                hint.push_str(&key_label("ctrl-q"));
            }
            if width >= px(220.) {
                hint.push_str(" · ");
                hint.push_str(&key_label("escape"));
            }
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
