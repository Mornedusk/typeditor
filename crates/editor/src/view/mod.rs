//! One entity per open tab. Initialize gpui-component once in the shell, then
//! construct with `cx.new(|cx| EditorView::new(doc, &theme, window, cx))`.
//! Prepare [EditorDocument::from_rope] or [EditorDocument::from_source] on the
//! loader worker. Transfer both handles to the same entity on external reload.
//! Install [EditorView::set_lsp_client] after opening the LSP document.
//! Subscribe to [EditorEvent] and [LspEditorEvent]. Forward each
//! Committed delta in order, then call [EditorView::set_build] with the new
//! wanted generation, before compilation. Pass publications to
//! [EditorView::publish] even on failure. Subscribe to [CursorSettled] for
//! follow and [SaveReady] / [SaveAborted] for asynchronous VFS saves. Recheck the revision
//! before marking a saved tab clean. [EditorView::jump_to] emits OpenFile for
//! other tabs. Replay the same location and pulse on the newly active entity.
//! Route FormatDocument and Save to [EditorView::format_document] and
//! [EditorView::request_save]. Format-on-save is opt-in via
//! [EditorView::set_format_on_save]. The shell can observe [EditorView::format_status]
//! to display progress. For InsertText pass None to [EditorView::insert_text],
//! or provide an explicit UTF-8 destination for imports.

mod analysis;
mod autopair;
mod buffer;
mod chrome;
mod diagnostics;
mod diff;
mod drop_preview;
mod find;
mod format;
mod ide;
mod inlay;
mod input;
mod math;
mod math_service;
mod minimap;
mod paint;
mod projection;
mod semantic;
pub mod smart_paste;
mod syntax;
#[cfg(test)]
mod tests;
mod text;
mod vector;

use crate::contracts::{EditorEvent, EditorSelection, SyntaxMode, SyntaxSpan};
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontFallbacks, FontFeatures, SharedString,
    Subscription, Task, Window, prelude::*,
};
use gpui_component::input::{FoldRange, RopeExt};
use std::{
    ops::Range,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use typeditor_core::contracts::{
    AppIntent, BuildId, BuildPublication, CursorQuery, EditTxn, EditorPulseTarget, FileId, FileRev,
    PreviewSnapshot, Rope, SourceLocation, WorldProvider,
};
use typeditor_theme::contracts::{
    I18nBundle, LayoutMetrics, SyntaxColorTokens, SyntaxRole, TextKey, ThemeProvider, Translator,
    UiColorTokens,
};
use typst_syntax::Source;

pub use crate::{InlayHintsConfig, LspEditorEvent};
pub use buffer::{WorkspaceBufferEdit, WorkspaceHistoryAction, WorkspaceHistoryRequest};
pub use diff::{AppliedInlineHunk, InlineDiffHunk, ReviewHunkAction};
pub use find::{FindMatches, FindQuery, FindStatus, ReplaceOptions};
pub use format::{FormatStatus, SaveReady};
pub use ide::CitationCatalogEntry;
pub use math_service::{MathDialect, MathSnippetCompiler, MathSnippetKey, RenderedMathSnippet};
pub use text::{byte_to_utf16, utf16_to_byte};

/// Initial file identity and content. The file path should use the same
/// canonical spelling as the compiler's source map.
pub struct EditorDocument {
    id: FileId,
    path: PathBuf,
    rev: FileRev,
    build: BuildId,
    text: Rope,
    source: Source,
    clusters: projection::ClusterIndex,
}

impl EditorDocument {
    /// Reuse the parsed VFS source. The parser owns its copy on a worker.
    pub fn from_source(
        path: impl Into<PathBuf>,
        rev: FileRev,
        build: BuildId,
        source: Source,
    ) -> Self {
        let rope = Rope::from(source.text());
        Self::from_rope(path, rev, build, source, rope)
    }

    /// Called on the document loader with matching source and rope revisions.
    /// Mounting the document moves both handles directly into the view.
    pub fn from_rope(
        path: impl Into<PathBuf>,
        rev: FileRev,
        build: BuildId,
        source: Source,
        rope: Rope,
    ) -> Self {
        Self {
            clusters: projection::ClusterIndex::scan(source.text(), 0),
            id: source.id(),
            path: path.into(),
            rev,
            build,
            text: rope,
            source,
        }
    }
}

/// Only active user changes emit this event, after 120 ms of inactivity.
/// Delay querying the IDE until its lease matches this exact token.
#[derive(Debug, Clone, Copy)]
pub struct CursorSettled {
    pub query: CursorQuery,
    /// A deliberate pointer placement requests a beacon without moving focus.
    pub from_click: bool,
}

/// Explicit source-to-preview navigation, independent of follow mode.
#[derive(Debug, Clone, Copy)]
pub struct JumpToPreview(pub CursorQuery);

#[derive(Clone, Copy)]
struct Palette {
    mode: typeditor_theme::contracts::ThemeMode,
    surfaces: typeditor_theme::contracts::SurfaceTokens,
    ui: UiColorTokens,
    syntax: SyntaxColorTokens,
    metrics: LayoutMetrics,
}
impl Palette {
    fn new(theme: &dyn ThemeProvider) -> Self {
        Self {
            mode: theme.mode(),
            surfaces: theme.mode().surfaces(),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MathConcealMode {
    #[default]
    All,
    DisplayOnly,
    Off,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConcealmentConfig {
    pub math_mode: MathConcealMode,
    pub refs_and_citations: bool,
    pub footnotes: bool,
    pub image_hover: bool,
}
impl Default for ConcealmentConfig {
    fn default() -> Self {
        Self {
            math_mode: MathConcealMode::All,
            refs_and_citations: true,
            footnotes: true,
            image_hover: true,
        }
    }
}

#[derive(Clone)]
struct ConcealmentAtom {
    content_hash: u64,
    source: Range<usize>,
    visual: AtomVisual,
}
struct ProjectedAtom<'a> {
    source: Range<usize>,
    visual: &'a AtomVisual,
}

impl ConcealmentAtom {
    fn hash(text: &str) -> u64 {
        use std::hash::{BuildHasher, BuildHasherDefault};
        BuildHasherDefault::<rustc_hash::FxHasher>::default().hash_one(text)
    }
    fn new(text: &str, source: Range<usize>, visual: AtomVisual) -> Option<Self> {
        Some(Self {
            content_hash: Self::hash(text.get(source.clone())?),
            source,
            visual,
        })
    }
}
#[derive(Clone)]
enum AtomVisual {
    Math(Arc<vector::VectorMathDisplayList>),
    Hint(SharedString, typeditor_core::lsp::LspInlayKind),
    RefOrCitation {
        label: SharedString,
        hover: SharedString,
    },
    Footnote {
        label: SharedString,
        hover: SharedString,
    },
}

#[derive(Default)]
struct ImeState {
    preedit: Option<buffer::Preedit>,
    marked: Option<Range<usize>>,
    composing: bool,
    pending_input: bool,
    pending_selection: bool,
}

#[derive(Default)]
struct DocumentDecorationState {
    spans: Vec<SyntaxSpan>,
    pair: Option<[Range<usize>; 2]>,
    folds: Vec<FoldRange>,
    folded: Vec<Range<usize>>,
    diagnostics: Arc<diagnostics::Index>,
    diagnostics_serial: u64,
}

/// The single writer for an open document. All offsets are UTF-8 bytes
/// until they cross the platform input boundary.
pub struct EditorView {
    focus: FocusHandle,
    id: FileId,
    path: PathBuf,
    rev: FileRev,
    build: BuildId,
    committed: Rope,
    clusters: projection::ClusterIndex,
    selection: EditorSelection,
    history: buffer::History,
    find: find::State,
    ime: ImeState,
    auto_pair: bool,
    palette: Palette,
    strings: Arc<dyn Translator>,
    font: Option<SharedString>,
    typography: Option<Typography>,
    soft_wrap: bool,
    projection: projection::SourceProjection,
    scale: f32,
    decorations: DocumentDecorationState,
    document_epoch: u64,
    parser: Option<syntax::Parser>,
    dirty: text::Unchanged,
    analysis: analysis::State,
    review: diff::Review,
    hint_config: InlayHintsConfig,
    ide: ide::Queries,
    citations: Arc<[CitationCatalogEntry]>,
    follow: Option<Task<()>>,
    cursor_serial: u64,
    format: format::Formatting,
    pulse: Option<(usize, Instant)>,
    last_pulse: Option<u64>,
    reduced: bool,
    chrome: chrome::Chrome,
    drop_preview: drop_preview::DropPreview,
    dragging: bool,
    goal_x: Option<gpui::Pixels>,
    _subscriptions: Vec<Subscription>,
}

/// Selection identity and clipped visual edges, in window coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectionAnchor {
    pub file_id: FileId,
    pub rev: FileRev,
    pub range_utf8: Range<usize>,
    pub first_row: gpui::Bounds<gpui::Pixels>,
    pub last_row: gpui::Bounds<gpui::Pixels>,
    pub text_bounds: gpui::Bounds<gpui::Pixels>,
}

impl EventEmitter<LspEditorEvent> for EditorView {}
impl EventEmitter<EditorEvent> for EditorView {}
impl EventEmitter<ReviewHunkAction> for EditorView {}
impl EventEmitter<JumpToPreview> for EditorView {}
impl EventEmitter<CursorSettled> for EditorView {}

/// Image data from the clipboard or a file drop.
#[derive(Clone)]
pub enum AssetDropSource {
    Paths(Vec<PathBuf>),
    Image {
        format: gpui::ImageFormat,
        bytes: Vec<u8>,
    },
}

/// Requests an asset import. The editor changes the document only when the
/// recipient inserts the prepared snippet with [EditorView::insert_figure_snippet].
#[derive(Clone)]
pub struct EditorAssetDrop {
    /// Destination range measured in UTF-8 bytes in the committed document.
    pub range: Range<usize>,
    pub source: AssetDropSource,
}

impl EventEmitter<EditorAssetDrop> for EditorView {}

/// Checks the final extension against the supported image formats without I/O.
pub fn is_supported_image_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            [
                "png", "jpg", "jpeg", "webp", "gif", "svg", "bmp", "tif", "tiff",
            ]
            .iter()
            .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorContextMenuRequested {
    pub position: gpui::Point<gpui::Pixels>,
    pub has_selection: bool,
    pub has_cursor_jump: bool,
    pub can_paste: bool,
    pub inline_math: bool,
    pub minimap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveAborted {
    pub file_id: FileId,
}

impl EventEmitter<EditorContextMenuRequested> for EditorView {}
impl EventEmitter<SaveAborted> for EditorView {}
impl EventEmitter<SaveReady> for EditorView {}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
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
        math_service::warm_latex_commands(cx);

        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.on_blur(&focus, window, |this, window, cx| {
                this.dragging = false;
                this.chrome.dismiss();
                this.drop_preview = Default::default();
                this.cancel_preedit(window, cx);
                if !this.ide.renaming() {
                    this.ide.dismiss(cx);
                }
                this.follow = None;
                cx.notify();
            }),
            // A tab can close inside its own window update. App::drop_image
            // queues drops for borrowed windows, even when release_in cannot run.
            cx.on_release(|this, cx| {
                this.chrome.map.retire(None, cx);
                this.analysis.retire(None, cx);
                this.ide.retire(None, cx);
                let state = std::mem::take(&mut this.analysis);
                state.cancel();
                cx.background_spawn(async move { drop(state) }).detach();
            }),
        ];
        let committed = doc.text;
        let selection = EditorSelection {
            file_id: doc.id,
            rev: doc.rev,
            anchor_utf8: 0,
            head_utf8: 0,
            mode: SyntaxMode::Markup,
        };

        Self {
            focus,
            id: doc.id,
            path: doc.path,
            rev: doc.rev,
            build: doc.build,
            committed,
            clusters: doc.clusters,
            selection,
            palette,
            strings: Arc::new(I18nBundle::default()),
            font: None,
            typography: None,
            soft_wrap: true,
            document_epoch: 0,
            parser: Some(syntax::Parser::seeded(Some(doc.source))),
            dirty: Default::default(),
            analysis: Default::default(),
            review: Default::default(),
            hint_config: Default::default(),
            history: Default::default(),
            find: Default::default(),
            ime: Default::default(),
            auto_pair: true,
            projection: Default::default(),
            scale: window.scale_factor(),
            decorations: Default::default(),
            ide: Default::default(),
            citations: Arc::default(),
            follow: None,
            cursor_serial: 0,
            format: Default::default(),
            pulse: None,
            last_pulse: None,
            reduced: false,
            chrome: chrome::Chrome::default(),
            drop_preview: Default::default(),
            dragging: false,
            goal_x: None,
            _subscriptions: subscriptions,
        }
    }
    /// Replace a clean document without emitting an edit or losing GPUI focus.
    pub fn reload_document(&mut self, doc: EditorDocument, cx: &mut Context<Self>) {
        let selection = self.selection();
        let clamp = |at: usize| {
            let mut at = at.min(doc.text.len());
            while !doc.text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        self.selection = EditorSelection {
            file_id: doc.id,
            rev: doc.rev,
            anchor_utf8: clamp(selection.anchor_utf8),
            head_utf8: clamp(selection.head_utf8),
            mode: SyntaxMode::Markup,
        };
        self.document_epoch = self.document_epoch.wrapping_add(1);
        self.format.abort(self.id, cx);
        if self.path != doc.path {
            self.ide.binding = None;
        }
        self.id = doc.id;
        self.path = doc.path;
        self.rev = doc.rev;
        self.build = doc.build;
        let retired = (
            std::mem::replace(&mut self.committed, doc.text),
            std::mem::replace(&mut self.clusters, doc.clusters),
            self.parser.take(),
            std::mem::take(&mut self.history),
            std::mem::take(&mut self.ime),
            std::mem::take(&mut self.decorations),
            std::mem::take(&mut self.review),
        );
        cx.background_spawn(async move { drop(retired) }).detach();
        self.parser = Some(syntax::Parser::seeded(Some(doc.source)));
        self.dirty = Default::default();
        self.follow = None;
        self.cursor_serial = self.cursor_serial.wrapping_add(1);
        self.dragging = false;
        self.goal_x = None;
        self.pulse = None;
        self.last_pulse = None;
        self.chrome.reset_document(cx);
        self.drop_preview = Default::default();
        self.find = Default::default();
        self.ide.dismiss(cx);
        self.ide.reset_document();
        self.reset_hints(cx);
        self.analysis.incomplete = Vec::new();
        self.set_preview_snapshot(None, cx);
        self.analysis.reset(cx);
        self.projection = Default::default();
        self.projection.reveal(self.selection.head_utf8, false);
        cx.emit(EditorEvent::SelectionChanged(self.selection));
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: &dyn ThemeProvider, cx: &mut Context<Self>) {
        self.chrome.map.reset(cx);
        self.palette = Palette::new(theme);
        self.projection.invalidate();
        self.analysis.reset(cx);
        cx.notify();
    }
    pub fn set_translator(&mut self, strings: Arc<dyn Translator>, cx: &mut Context<Self>) {
        self.strings = strings;
        self.projection.invalidate();
        self.analysis.reset(cx);
        cx.notify();
    }
    pub fn set_font(&mut self, font: Option<SharedString>, cx: &mut Context<Self>) {
        self.font = font;
        self.projection.invalidate();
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

        if self.typography.as_ref().map_or(2, |t| t.tab_width) != typography.tab_width {
            self.chrome.map.reset(cx);
        }
        self.typography = Some(typography);
        self.projection.invalidate();
        cx.notify();
    }
    /// Enable paired typing, selection wrapping and matching Backspace/Enter.
    pub fn set_auto_pair(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.auto_pair != enabled {
            self.auto_pair = enabled;
            cx.notify();
        }
    }
    pub fn auto_pair(&self) -> bool {
        self.auto_pair
    }
    pub fn set_soft_wrap(&mut self, enabled: bool, _: &mut Window, cx: &mut Context<Self>) {
        if enabled != self.soft_wrap {
            self.soft_wrap = enabled;
            self.projection.invalidate();
            cx.notify();
        }
    }
    /// Invalidate earlier queries immediately. Revisions and builds are
    /// independent, for example when an included file changes on disk.
    pub fn set_build(&mut self, build: BuildId, cx: &mut Context<Self>) {
        if self.build != build {
            if self.build.project_epoch != build.project_epoch {
                self.set_preview_snapshot(None, cx);
                self.ide.dismiss(cx);
                self.ide.reset_document();
                self.analysis.reset(cx);
                self.projection.replacements_changed();
                self.clear_diagnostics();
            } else {
                self.analysis.refresh();
                // Discard late worker results, keeping translated diagnostics
                // until a matching publication replaces them.
                self.decorations.diagnostics_serial += 1;
            }
            self.build = build;
            cx.notify();
        }
    }

    pub fn revision(&self) -> FileRev {
        self.rev
    }
    /// The exact selected source and inclusive, one-based logical line numbers.
    /// Exclude the next line when the selection ends at its first byte.
    pub fn selected_text(&self) -> Option<(String, (u32, u32))> {
        let range = self.selected_range();
        if self.ime.composing || range.is_empty() {
            return None;
        }
        let line = |offset| u32::try_from(self.committed.offset_to_point(offset).row + 1).ok();
        let lines = (
            line(range.start)?,
            line(self.committed.floor_char_boundary(range.end - 1))?,
        );
        Some((self.committed.slice(range).to_string(), lines))
    }

    pub fn selection(&self) -> EditorSelection {
        if let Some(preedit) = &self.ime.preedit {
            let (anchor_utf8, head_utf8) = preedit.original;
            EditorSelection {
                anchor_utf8,
                head_utf8,
                ..self.selection
            }
        } else {
            self.selection
        }
    }
    /// Cheap immutable snapshot. Excludes uncommitted IME preedit.
    pub fn snapshot(&self) -> Rope {
        self.committed.clone()
    }

    pub fn is_composing(&self, _: &App) -> bool {
        self.ime.composing
    }
    fn text(&self) -> &Rope {
        self.ime
            .preedit
            .as_ref()
            .map_or(&self.committed, |p| &p.text)
    }
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }
    pub fn set_reduce_motion(&mut self, reduced: bool) {
        self.reduced = reduced;
    }
    pub fn jump_to(
        &mut self,
        loc: &SourceLocation,
        pulse: &EditorPulseTarget,
        _now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if pulse.file_path != loc.path
            || pulse.line_0based != loc.line
            || self
                .last_pulse
                .is_some_and(|last| last > pulse.started_at_ms)
        {
            return false;
        }
        if loc.file_id != self.id || loc.path != self.path {
            cx.emit(EditorEvent::Intent(AppIntent::OpenFile(loc.path.clone())));
            return false;
        }
        if self.ime.composing {
            return false;
        }
        let Some(byte) = text::location(&self.committed, loc) else {
            return false;
        };
        self.last_pulse = Some(pulse.started_at_ms);
        self.select_range(byte..byte, window, cx);
        true
    }

    /// Navigate to a source link without echoing a preview follow request.
    /// Keep the active caret at the first line even for multi-screen ranges.
    pub fn select_range(
        &mut self,
        range_utf8: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.composing {
            return;
        }
        let clamp = |byte: usize| {
            self.committed
                .floor_char_boundary(byte.min(self.committed.len()))
        };
        let start = clamp(range_utf8.start);
        let end = clamp(range_utf8.end).max(start);
        self.focus(window, cx);
        self.goal_x = None;
        self.select(end, start, false, window, cx);
        self.projection.reveal(start, true);
        self.pulse = Some((start, Instant::now()));
        cx.notify();
    }

    pub fn set_folded(&mut self, line: usize, folded: bool, cx: &mut Context<Self>) -> bool {
        if self.ime.composing {
            return false;
        }
        let Ok(idx) = self
            .decorations
            .folds
            .binary_search_by_key(&line, |f| f.start_line)
        else {
            return false;
        };
        let start = text::line_end(&self.committed, line);
        let end = text::line_end(
            &self.committed,
            self.decorations.folds[idx].end_line.saturating_sub(1),
        );
        if start >= end {
            return false;
        }
        if folded && intersects(&self.selection, &(start..end)) {
            return false;
        }
        self.decorations.folded.retain(|r| r.start != start);
        if folded {
            self.decorations.folded.push(start..end);
            self.decorations.folded.sort_unstable_by_key(|r| r.start);
        }
        self.projection.invalidate();
        self.analysis.refresh();
        cx.notify();
        true
    }
    fn fold_state(&self, line: usize) -> Option<bool> {
        if self.decorations.folds.is_empty() {
            return None;
        }
        // The gutter is indexed by displayed lines. Resolve the heading
        // back to source, including when a multiline preedit precedes it.
        let line = if let Some(pre) = &self.ime.preedit {
            let at = text::line_end(&pre.text, line);
            let byte = pre.source_window(self.committed.len(), at..at).end;
            let source_line = self.committed.offset_to_point(byte).row;
            if text::line_end(&self.committed, source_line) != byte {
                return None;
            }
            source_line
        } else {
            line
        };
        let idx = self
            .decorations
            .folds
            .binary_search_by_key(&line, |f| f.start_line)
            .ok()?;
        let start = text::line_end(&self.committed, line);
        if self.ime.preedit.is_some() {
            let end = text::line_end(
                &self.committed,
                self.decorations.folds[idx].end_line.saturating_sub(1),
            );
            self.display_shift().projected_range(&(start..end))?;
        }
        Some(
            self.decorations
                .folded
                .binary_search_by_key(&start, |f| f.start)
                .is_ok(),
        )
    }
    fn visible_folds(&self) -> impl Iterator<Item = Range<usize>> {
        let shift = self.display_shift();
        self.decorations
            .folded
            .iter()
            .filter_map(move |r| shift.projected_range(r))
            .filter(|r| !intersects(&self.selection, r))
    }
    // A broad diagnostic on a broken parent should not uncover every
    // verified child. Edits retire touched content in AtomStore instead.
    fn visible_atoms(&self) -> impl Iterator<Item = ProjectedAtom<'_>> {
        let shift = self.display_shift();
        self.analysis.atoms.iter().filter_map(move |a| {
            let source = shift.projected_range(&a.source)?;
            (!intersects(&self.selection, &source)).then_some(ProjectedAtom {
                source,
                visual: &a.visual,
            })
        })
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
}
fn intersects(s: &EditorSelection, r: &Range<usize>) -> bool {
    let (a, h) = (s.anchor_utf8, s.head_utf8);
    (r.start..=r.end).contains(&h) || a.min(h) < r.end && a.max(h) > r.start
}
