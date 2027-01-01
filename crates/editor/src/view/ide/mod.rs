//! Language service interactions are scoped to one tab. Workbench owns the
//! client and document notifications. No request depends on a compile lease.
mod citation;
mod citation_context;
mod edits;
mod icons;
mod layout;
mod lookup;
mod param_info;
mod quickdoc;
mod refactor;
mod scroll;
#[cfg(test)]
mod tests;

use super::*;
pub use citation::CitationCatalogEntry;
use gpui::{
    AnyElement, Bounds, Div, FontWeight, HighlightStyle, MouseButton, MouseMoveEvent, Pixels,
    ScrollHandle, StyledText, div, point, px, rgb, size,
};
use lookup::Menu;
use quickdoc::Document;
use refactor::{Actions, Rename};
use typeditor_core::lsp::*;
use typeditor_theme::contracts::{MotionKind, MotionTransition};

#[derive(Default)]
pub(super) struct Queries {
    pub binding: Option<(LspClient, PathBuf)>,
    pub hints: inlay::Fetch,
    pub bounds: Option<Bounds<Pixels>>,
    task: Option<Task<()>>,
    serial: u64,
    popup: Popup,
    hover: Option<usize>,
    hover_exit: Option<Task<()>>,
    signature_task: Option<Task<()>>,
    signature: Option<LspSignatureHelp>,
    actions: Actions,
    inserting: bool,
    auto_docs: bool,
    citation_active: bool,
}

enum Card {
    Completion(Menu),
    Documentation(usize, Document),
    Thumbnail(usize, Arc<gpui::RenderImage>),
    Rename(Rename),
}

/// Logical dismissal immediately releases input. Only the painted card and
/// its last caret rectangle outlive the query, until the exit frame.
#[derive(Default)]
struct Popup {
    card: Option<Card>,
    open: bool,
    anchor: Option<Bounds<Pixels>>,
    track: MotionTransition,
}

impl Popup {
    fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(Card::Thumbnail(_, image)) = self.card.take() {
            cx.drop_image(image, window);
        }
        self.anchor = None;
    }

    fn show(&mut self, card: Card, cx: &mut App) {
        if matches!(card, Card::Completion(_)) {
            lookup::install_bindings(cx);
        }
        self.retire(None, cx);
        self.card = Some(card);
        self.open = true;
    }

    fn sample(&mut self, now: Instant, reduced: bool) -> Pixels {
        self.track
            .sample(now, reduced, MotionKind::Popover, self.open);
        px(self.track.offset())
    }
}

impl Queries {
    pub fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.popup.retire(window, cx);
    }
    pub fn reset_document(&mut self) {
        self.hints = Default::default();
        self.actions = Default::default();
    }
    pub fn renaming(&self) -> bool {
        self.popup.open && matches!(self.popup.card, Some(Card::Rename(_)))
    }
    fn cancel_query(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        self.task = None;
        self.hover = None;
        self.hover_exit = None;
        self.citation_active = false;
    }
    fn close_card(&mut self, cx: &mut App) {
        // Hidden views may never paint an exit frame. Text cards can fade,
        // but thumbnails and catalog snapshots are released immediately.
        if (self.citation_active && self.popup.open)
            || matches!(self.popup.card, Some(Card::Thumbnail(..)))
        {
            self.popup.retire(None, cx);
        }
        self.popup.open = false;
        self.cancel_query();
    }
    pub fn dismiss(&mut self, cx: &mut App) {
        self.close_card(cx);
        self.signature = None;
        self.signature_task = None;
    }
    pub fn leave(&mut self, cx: &mut App) {
        if self.hover.is_some() {
            self.close_card(cx);
        }
    }
    fn current(&self) -> Option<&Card> {
        self.popup.card.as_ref().filter(|_| self.popup.open)
    }
}

impl EditorView {
    /// Supply a shared catalog snapshot for this document, or an empty snapshot
    /// on close. The host must notify the editor when a change needs repainting.
    pub fn set_citations(&mut self, entries: Arc<[CitationCatalogEntry]>) {
        if Arc::ptr_eq(&self.citations, &entries) {
            return;
        }
        self.citations = entries;
        if self.ide.citation_active {
            self.ide.cancel_query();
            if self.ide.popup.open
                && matches!(
                    self.ide.popup.card,
                    Some(Card::Completion(_) | Card::Documentation(..))
                )
            {
                self.ide.popup.card = None;
                self.ide.popup.open = false;
                self.ide.popup.anchor = None;
            }
        }
    }

    /// Set after didOpen. Forward Committed snapshots before the next query.
    /// Rebinding also fences late responses from an earlier client for this path.
    pub fn set_lsp_client(
        &mut self,
        client: Option<LspClient>,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.ide.dismiss(cx);
        self.ide.retire(None, cx);
        self.ide.reset_document();
        self.ide.binding = client.zip(path);
        self.reset_hints(cx);
        cx.notify();
    }

    pub fn set_auto_documentation(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.ide.auto_docs = enabled;
        cx.notify();
    }

    fn notice(&self, message: impl Into<String>, cx: &mut Context<Self>) {
        cx.emit(LspEditorEvent::LspNotice(message.into()));
    }

    /// A newer interaction drops the pending future and cancels the RPC.
    /// Never carry compiler BuildId across this boundary.
    fn request<T: 'static, F: Future<Output = Result<T, LspError>> + 'static>(
        &mut self,
        delay: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
        start: impl FnOnce(&LspClient, &std::path::Path) -> F + 'static,
        finish: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.ime.composing {
            return;
        }
        self.ide.close_card(cx);
        cx.notify();
        let Some((client, path)) = self.ide.binding.clone() else {
            if delay == 0 {
                self.notice(self.strings.text(TextKey::LanguageServiceUnavailable), cx);
            }
            return;
        };
        let serial = self.ide.serial;
        let rev = self.rev;
        let caret = self.selection.head_utf8;
        self.ide.task = Some(cx.spawn_in(window, async move |view, cx| {
            if delay != 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
            }
            let result = start(&client, &path).await;
            let _ = cx.update(|w, cx| {
                let _ = view.update(cx, |v, cx| {
                    if v.ide.serial != serial
                        || v.rev != rev
                        || v.selection.head_utf8 != caret
                        || v.ime.composing
                    {
                        return;
                    }
                    v.ide.task = None;
                    match result {
                        Ok(value) => finish(v, value, w, cx),
                        Err(e) if delay == 0 && e != LspError::Cancelled => {
                            v.notice(e.to_string(), cx)
                        }
                        Err(_) => {}
                    }
                    cx.notify();
                });
            });
        }));
    }

    pub(super) fn typed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let head = self.selection.head_utf8;
        if (self.ide.binding.is_none() && self.citations.is_empty())
            || head == 0
            || !self.selected_range().is_empty()
            || self.ime.composing
        {
            return;
        }
        let ch = self
            .committed
            .char(self.committed.floor_char_boundary(head - 1));
        if !self.ide.inserting
            && (matches!(
                ch,
                '#' | '@' | '"' | '(' | ',' | ':' | '/' | '.' | ' ' | '<' | '-'
            ) || typst_syntax::is_id_continue(ch))
        {
            self.complete(false, w, cx);
        }
        if self.ide.binding.is_some()
            && (matches!(ch, '(' | ',' | ':') || self.call_start().is_some())
        {
            self.signature(false, cx);
        }
    }

    pub(super) fn ide_key(
        &mut self,
        key: &str,
        mods: gpui::Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let cmd = mods.secondary(cx) || mods.control;
        if self.ide.renaming() {
            return false;
        }
        match key {
            "space" if cmd && mods.shift => self.trigger_signature_help(w, cx),
            "space" if cmd => self.trigger_completion(w, cx),
            "q" if cmd => self.toggle_doc(w, cx),
            "f12" if mods.shift => self.find_references(w, cx),
            "f12" => self.goto_definition(w, cx),
            "f2" => self.start_rename(w, cx),
            "enter" if mods.alt => self.trigger_code_actions(w, cx),
            "f8" => {
                let head = self.selection.head_utf8;
                let Some(text) = self.diagnostic_text(self.committed.offset_to_point(head).row)
                else {
                    return false;
                };
                self.ide.dismiss(cx);
                self.ide
                    .popup
                    .show(Card::Documentation(head, Document::plain(text)), cx);
            }
            "escape" => {
                if let Some(Card::Completion(menu)) = &mut self.ide.popup.card
                    && self.ide.popup.open
                    && menu.documentation.visible()
                {
                    menu.documentation = lookup::Documentation::Off;
                } else if self.ide.popup.open || self.ide.task.is_some() {
                    self.ide.close_card(cx);
                } else if self.ide.signature.is_some() || self.ide.signature_task.is_some() {
                    self.ide.dismiss(cx);
                } else {
                    return false;
                }
            }
            _ if self.menu_key(key, cx) => {}
            _ => return false,
        }
        w.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }
}
