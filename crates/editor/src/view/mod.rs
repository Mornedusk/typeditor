//! One entity per open tab. Initialize gpui-component once in the shell, then
//! construct with `cx.new(|cx| EditorView::new(doc, &theme, window, cx))`.
//! Prefer [EditorDocument::from_source] with the VFS source for this revision.
//! Install [EditorView::set_ide] and subscribe to [EditorEvent]. Forward each
//! Committed delta in order, then call [EditorView::set_build] with the new
//! wanted generation, before compilation. Pass publications to
//! [EditorView::publish] even on failure. Subscribe to [CursorSettled] for
//! follow and [SaveReady] for asynchronous VFS saves. Recheck the revision
//! before marking a saved tab clean. [EditorView::jump_to] emits OpenFile for
//! other tabs. Replay the same location and pulse on the newly active entity.
//! Route FormatDocument and Save to [EditorView::format_document] and
//! [EditorView::request_save]. Format-on-save is opt-in via
//! [EditorView::set_format_on_save]. The shell can observe [EditorView::format_status]
//! to display progress. For InsertText pass None to [EditorView::insert_text],
//! or provide an explicit UTF-8 destination for imports.
//! All text mutation, including shell insertions, goes through EditorState.
//! The input handler owns marked text, candidate geometry and undo history.

mod diagnostics;
mod format;
mod highlight;
mod ide;
mod paint;
mod syntax;
#[cfg(test)]
mod tests;
mod text;

use crate::contracts::{EditorEvent, EditorSelection, SyntaxMode, SyntaxSpan};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontFallbacks, FontFeatures,
    SharedString, Subscription, Task, Window, prelude::*,
};
use gpui_component::input::{EditorState, InputEditsEvent, InputEvent, Position, Rope, RopeExt};
use std::{
    cell::RefCell,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use typeditor_core::contracts::{
    AppIntent, BuildId, BuildPublication, CursorQuery, EditTxn, EditorPulseTarget, FileId, FileRev,
    IdeService, SourceLocation,
};
use typeditor_theme::contracts::{
    I18nBundle, LayoutMetrics, SyntaxColorTokens, SyntaxRole, TextKey, ThemeProvider, Translator,
    UiColorTokens,
};
use typst_syntax::Source;

pub use format::{FormatStatus, SaveReady};
pub use text::{byte_to_utf16, utf16_to_byte};

/// Initial file identity and content. The file path should use the same
/// canonical spelling as the compiler's source map.
pub struct EditorDocument {
    id: FileId,
    path: PathBuf,
    rev: FileRev,
    build: BuildId,
    text: SharedString,
    source: Option<Source>,
}

impl EditorDocument {
    /// For files without a parsed VFS source. Initial parsing runs off-thread.
    pub fn new(
        id: FileId,
        path: impl Into<PathBuf>,
        rev: FileRev,
        build: BuildId,
        text: impl Into<SharedString>,
    ) -> Self {
        Self {
            id,
            path: path.into(),
            rev,
            build,
            text: text.into(),
            source: None,
        }
    }

    /// Reuse the parsed VFS source. The parser owns its copy on a worker.
    pub fn from_source(
        path: impl Into<PathBuf>,
        rev: FileRev,
        build: BuildId,
        source: Source,
    ) -> Self {
        let mut doc = Self::new(source.id(), path, rev, build, source.text().to_owned());
        doc.source = Some(source);
        doc
    }
}

/// Only active user changes emit this event, after 120 ms of inactivity.
/// Delay querying the IDE until its lease matches this exact token.
#[derive(Debug, Clone, Copy)]
pub struct CursorSettled(pub CursorQuery);

#[derive(Clone, Copy)]
struct Palette {
    ui: UiColorTokens,
    syntax: SyntaxColorTokens,
    metrics: LayoutMetrics,
}
impl Palette {
    fn new(theme: &dyn ThemeProvider) -> Self {
        Self {
            ui: *theme.ui(),
            syntax: *theme.syntax(),
            metrics: *theme.metrics(),
        }
    }
}

/// Keep shared font data outside render so the gutter and editor can use
/// the same shaping settings without rebuilding either list on every frame.
#[derive(PartialEq, Eq)]
struct Typography {
    fallbacks: FontFallbacks,
    features: FontFeatures,
    tab_width: usize,
}

impl Typography {
    fn new(
        fallbacks: Vec<String>,
        ligatures: bool,
        tab_width: usize,
        inherited: &FontFeatures,
    ) -> Self {
        let mut families = Vec::<String>::with_capacity(fallbacks.len());
        for family in fallbacks {
            let name = family.trim();
            if !name.is_empty() && !families.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                families.push(name.to_owned());
            }
        }
        // Programming fonts commonly use contextual alternates for operators.
        // Keep the surrounding theme's unrelated features, e.g. stylistic sets.
        let mut features = inherited.tag_value_list().to_vec();
        for tag in ["calt", "liga", "clig"] {
            features.retain(|(name, _)| name != tag);
            features.push((tag.to_owned(), u32::from(ligatures)));
        }
        Self {
            fallbacks: FontFallbacks::from_fonts(families),
            features: FontFeatures(Arc::new(features)),
            tab_width: tab_width.clamp(1, 16),
        }
    }

    fn apply(&self, font: &mut gpui::Font) {
        font.fallbacks = Some(self.fallbacks.clone());
        font.features = self.features.clone();
    }
}

/// GPUI host for one document. Keep it alive across tab and layout switches.
pub struct EditorView {
    input: Entity<EditorState>,
    id: FileId,
    path: PathBuf,
    rev: FileRev,
    build: BuildId,
    committed: Rope,
    selection: EditorSelection,
    palette: Palette,
    strings: Arc<dyn Translator>,
    label: SharedString,
    paint_cache: paint::PaintCache,
    font: Option<SharedString>,
    typography: Option<Typography>,
    cache: Rc<RefCell<highlight::Cache>>,
    long_lines: gpui_component::input::TextDecorationCollection,
    parser: Option<syntax::Parser>,
    dirty: text::Unchanged,
    diagnostics_serial: u64,
    ide: ide::Queries,
    follow: Option<Task<()>>,
    cursor_serial: u64,
    format: format::Formatting,
    motion: paint::Motion,
    composing: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for EditorView {}
impl EventEmitter<CursorSettled> for EditorView {}
impl EventEmitter<SaveReady> for EditorView {}
impl Focusable for EditorView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl EditorView {
    pub fn new(
        doc: EditorDocument,
        theme: &dyn ThemeProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = Palette::new(theme);
        let cache = Rc::new(RefCell::new(highlight::Cache::new(palette)));
        let input = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("typst")
                .line_number(true)
                .folding(true)
                .soft_wrap(true)
                .match_brackets(false)
                .context_menu(false)
                .default_value(doc.text);
            let shared = cache.clone();
            state.set_highlighter_factory(
                Rc::new(move |_| Some(Box::new(highlight::Adapter(shared.clone())))),
                cx,
            );
            state.create_gutter_decorations_collection(Vec::new(), cx);
            state
                .create_line_decorations_collection(Rc::new(highlight::Adapter(cache.clone())), cx);
            state
        });
        let long_lines = input.update(cx, |s, cx| s.create_decorations_collection(Vec::new(), cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEditsEvent, window, cx| this.commit(event, window, cx),
            ),
            cx.observe_in(&input, window, |this, _, window, cx| {
                this.observe_input(window, cx)
            }),
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur) {
                    this.ide.dismiss();
                    this.follow = None;
                    cx.notify();
                }
            }),
        ];
        let committed = input.read(cx).text().clone();
        let selection = EditorSelection {
            file_id: doc.id,
            rev: doc.rev,
            anchor_utf8: 0,
            head_utf8: 0,
            mode: SyntaxMode::Markup,
        };
        let strings = I18nBundle::default();
        Self {
            input,
            id: doc.id,
            path: doc.path,
            rev: doc.rev,
            build: doc.build,
            committed,
            selection,
            palette,
            label: strings.text(TextKey::Editor).to_owned().into(),
            strings: Arc::new(strings),
            paint_cache: Default::default(),
            font: None,
            typography: None,
            cache,
            long_lines,
            parser: Some(syntax::Parser::seeded(doc.source)),
            dirty: Default::default(),
            diagnostics_serial: 0,
            ide: Default::default(),
            follow: None,
            cursor_serial: 0,
            format: Default::default(),
            motion: Default::default(),
            composing: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_theme(&mut self, theme: &dyn ThemeProvider, cx: &mut Context<Self>) {
        self.palette = Palette::new(theme);
        self.cache.borrow_mut().palette = self.palette;
        self.cache.borrow_mut().prepared = None;
        self.paint_cache = Default::default();
        self.refresh_long_lines(cx);
        cx.notify();
    }

    pub fn set_translator(&mut self, strings: Arc<dyn Translator>, cx: &mut Context<Self>) {
        self.label = strings.text(TextKey::Editor).to_owned().into();
        self.strings = strings;
        cx.notify();
    }

    pub fn set_font(&mut self, font: Option<SharedString>, cx: &mut Context<Self>) {
        self.font = font;
        cx.notify();
    }

    /// Apply an ordered fallback chain separately from the primary family.
    /// An empty chain clears custom fallbacks. Width is in spaces (1–16).
    /// Tab stops and indentation change without rewriting the document.
    pub fn set_typography(
        &mut self,
        fallbacks: Vec<String>,
        ligatures: bool,
        tab_width: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typography = Typography::new(
            fallbacks,
            ligatures,
            tab_width,
            &window.text_style().font_features,
        );
        if self.typography.as_ref() == Some(&typography) {
            return;
        }
        let mut tab = self.input.read(cx).indent_tab_size();
        if tab.tab_size != typography.tab_width {
            tab.tab_size = typography.tab_width;
            self.input
                .update(cx, |state, cx| state.set_tab_size(tab, cx));
        }
        self.typography = Some(typography);
        self.paint_cache = Default::default();
        cx.notify();
    }

    pub fn set_soft_wrap(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |s, cx| s.set_soft_wrap(enabled, window, cx));
    }

    pub fn set_ide(&mut self, service: Option<Arc<dyn IdeService>>, cx: &mut Context<Self>) {
        self.ide.dismiss();
        self.ide.service = service;
        cx.notify();
    }

    /// Invalidate earlier queries immediately. Revisions and builds are
    /// independent, for example when an included file changes on disk.
    pub fn set_build(&mut self, build: BuildId, cx: &mut Context<Self>) {
        if self.build != build {
            self.build = build;
            self.ide.new_build();
            self.clear_diagnostics();
            self.refresh_long_lines(cx);
            cx.notify();
        }
    }

    pub fn revision(&self) -> FileRev {
        self.rev
    }
    pub fn selection(&self) -> EditorSelection {
        self.selection
    }
    /// Cheap immutable snapshot. Excludes uncommitted IME preedit.
    pub fn snapshot(&self) -> Rope {
        self.committed.clone()
    }
    pub fn is_composing(&self, cx: &App) -> bool {
        self.input.read(cx).is_composing()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    /// Replace the current selection, or insert at a validated byte range.
    /// Returns false for stale/invalid ranges or an active composition.
    pub fn insert_text(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = self.input.read(cx);
        let range = range.unwrap_or_else(|| state.selected_range());
        if state.is_composing()
            || range.start > range.end
            || !text::valid(state.text(), range.start)
            || !text::valid(state.text(), range.end)
        {
            return false;
        }
        self.input.update(cx, |s, cx| {
            s.replace_ranges([(range, text)], window, cx);
            s.focus(window, cx);
        });
        true
    }

    fn commit(&mut self, event: &InputEditsEvent, window: &mut Window, cx: &mut Context<Self>) {
        let hints = std::mem::take(&mut self.cache.borrow_mut().hints);
        let Some(tx) = text::batch(self.id, self.rev, &self.committed, event.edits(), hints) else {
            return;
        };
        self.dirty.merge(
            tx.range_utf8.start,
            self.committed.len() - tx.range_utf8.end,
        );
        self.rev = tx.new_rev;
        self.committed = tx
            .rope_snapshot
            .clone()
            .expect("local transactions always include a snapshot");
        cx.emit(EditorEvent::Committed(tx));
        self.clear_diagnostics();
        self.long_lines.clear(cx);
        self.motion.cancel();
        self.ide.dismiss();
        self.ide.lease = Default::default();
        self.composing = false;
        let user = !self.format.applying;
        self.sync_selection(user, cx);
        if user {
            self.schedule_completion(false, window, cx);
        }
        cx.notify();
    }

    fn observe_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.input.read(cx);
        let composing = state.is_composing();
        if composing && !self.composing {
            self.long_lines.clear(cx);
            self.ide.dismiss();
            self.follow = None;
            self.motion.cancel();
        }
        self.cache.borrow_mut().composing = composing;
        if self.composing && !composing {
            // A Change, when present, consumes the hints before this deferred
            // check. A cancelled preedit needs its original caret direction.
            let rev = self.rev;
            let saved = self.selection;
            cx.defer_in(window, move |this, window, cx| {
                if this.rev == rev && !this.is_composing(cx) {
                    let (a, h) = (saved.anchor_utf8, saved.head_utf8);
                    // An empty preedit over a selection can leave the marked
                    // replacement deleted in gpui-base without a commit.
                    // Undo that composition through its own history, never
                    // create a second writable text model.
                    if a != h
                        && this.input.read(cx).text().len() + a.abs_diff(h) == this.committed.len()
                    {
                        this.focus_handle(cx).dispatch_action(
                            &gpui_component::input::Undo,
                            window,
                            cx,
                        );
                    }
                    this.input.update(cx, |s, cx| {
                        s.set_selected_range_with_direction(a.min(h)..a.max(h), a > h, cx)
                    });
                    this.cache.borrow_mut().hints = Default::default();
                    this.sync_selection(false, cx);
                }
            });
        } else if !composing && !self.format.applying {
            self.sync_selection(true, cx);
        }
        self.composing = composing;
        cx.notify();
    }

    fn sync_selection(&mut self, user: bool, cx: &mut Context<Self>) {
        let state = self.input.read(cx);
        if state.is_composing() {
            return;
        }
        let (anchor, head) = text::endpoints(state);
        let changed = (
            self.selection.anchor_utf8,
            self.selection.head_utf8,
            self.selection.rev,
        ) != (anchor, head, self.rev);
        if changed || !user {
            self.cache.borrow_mut().set_cursor(state.text(), head);
            self.cursor_serial += 1;
            self.ide.dismiss();
            self.follow = None;
            if user {
                self.motion.cancel();
                let serial = self.cursor_serial;
                self.follow = Some(cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    let _ = view.update(cx, |this, cx| {
                        if serial == this.cursor_serial
                            && !this.is_composing(cx)
                            && this.input.read(cx).cursor() == head
                        {
                            cx.emit(CursorSettled(this.query(serial, head)));
                        }
                    });
                }));
            }
        }
        let mode = self
            .cache
            .borrow()
            .analysis
            .as_ref()
            .filter(|a| a.request.rev == self.rev && a.request.cursor == head)
            .map_or(self.selection.mode, |a| a.mode);
        let selection = EditorSelection {
            file_id: self.id,
            rev: self.rev,
            anchor_utf8: anchor,
            head_utf8: head,
            mode,
        };
        if self.selection != selection {
            self.selection = selection;
            cx.emit(EditorEvent::SelectionChanged(selection));
        }
    }

    fn query(&self, query_id: u64, byte_offset: usize) -> CursorQuery {
        CursorQuery {
            build_id: self.build,
            query_id,
            file_id: self.id,
            rev: self.rev,
            byte_offset,
        }
    }

    // Called once after the component has requested the frame's visible runs.
    // At most one parser job per editor. While it runs, only the latest Rope
    // and the intersection of its unchanged edges need to be retained.
    fn analyze(&mut self, cx: &mut Context<Self>) {
        let mut cache = self.cache.borrow_mut();
        if self.composing || self.parser.is_none() {
            cache.requested.clear();
            return;
        }
        let Some(request) = cache.request(self.rev, self.selection.head_utf8) else {
            return;
        };
        let palette = self.palette;
        let diagnostics = cache.diagnostics.clone();
        drop(cache);
        let mut parser = self.parser.take().unwrap();
        let text = self.snapshot();
        let dirty = std::mem::take(&mut self.dirty);
        let id = self.id;
        let work = cx.background_spawn(async move {
            let (analysis, folds) = parser.analyze(id, text, request, dirty);
            let prepared = highlight::Prepared::new(&analysis, palette, &diagnostics);
            let folds = folds.map(|items| (items.clone(), items));
            (parser, analysis, folds, prepared, diagnostics)
        });
        cx.spawn(async move |view, cx| {
            let (parser, analysis, folds, prepared, diagnostics) = work.await;
            let _ = view.update(cx, |this, cx| {
                this.parser = Some(parser);
                if analysis.request.rev == this.rev && !this.is_composing(cx) {
                    let mut cache = this.cache.borrow_mut();
                    let fresh = Arc::ptr_eq(&cache.diagnostics, &diagnostics)
                        && palette.syntax == this.palette.syntax
                        && palette.ui == this.palette.ui;
                    cache.analysis = Some(analysis);
                    cache.prepared = fresh.then_some(prepared);
                    drop(cache);
                    if fresh {
                        this.refresh_long_lines(cx);
                    }
                    if let Some((saved, folds)) = folds {
                        this.cache.borrow_mut().folds = saved;
                        this.input
                            .update(cx, |s, cx| s.apply_highlighter_fold_candidates(folds, cx));
                    }
                    this.sync_selection(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
