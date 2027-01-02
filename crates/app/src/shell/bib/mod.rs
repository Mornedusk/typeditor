use super::*;
use gpui_component::{
    FocusableExt,
    button::{Button, ButtonVariants},
};
use settings::{BibFields, BibSort};
use std::{borrow::Cow, collections::HashSet};
use typeditor_core::bib::{
    BibDiagnosticKind, BibDocument, BibEditError, BibEntry, TextPatch, parse_bibtex,
    patch_delete_entry, patch_reorder_entries,
};
use typeditor_theme::{contracts::PANE_PADDING_X, tokens::icon_svg};

mod cards;
mod catalog;
pub(super) use catalog::Catalog;
mod form;
mod storage;
mod tabs;
#[cfg(test)]
mod tests;

const DIAGNOSTIC_WASH_OPACITY: f32 = 0.08;

fn snapshot_text(text: &Rope) -> Cow<'_, str> {
    if let Some(contiguous) = text.as_str() {
        return Cow::Borrowed(contiguous);
    }
    let mut source = String::with_capacity(text.len());
    for chunk in text.chunks() {
        source.push_str(chunk);
    }
    Cow::Owned(source)
}

pub(super) struct BibManagerView {
    workbench: Option<WeakEntity<Workbench>>,
    editor: Editor,
    root: PathBuf,
    path: PathBuf,
    theme: Theme,
    tr: I18nBundle,
    reduce: bool,
    presets: String,
    strip: bool,
    source: Arc<str>,
    doc: Arc<BibDocument>,
    rev: FileRev,
    counts: Arc<HashMap<String, usize>>,
    pinned: HashSet<String>,
    form: Option<form::Form>,
    list: cards::Cards,
    notice: Option<K>,
    storage: storage::Storage,
    epoch: u64,
    parsed_epoch: u64,
    observed: (u64, FileRev),
    parsing: Option<Task<()>>,
    _editor_subscription: Subscription,
}

impl BibManagerView {
    pub(super) fn new(
        workbench: Option<WeakEntity<Workbench>>,
        editor: Editor,
        root: PathBuf,
        path: PathBuf,
        settings: &Settings,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rev = editor.read(cx).revision();
        let editor_subscription = cx.observe(&editor, |manager, _, cx| manager.source_changed(cx));
        let mut manager = Self {
            workbench,
            editor,
            root,
            path,
            theme: settings.theme(),
            tr: settings.bundle(),
            reduce: settings.reduce,
            presets: settings.bib_tag_presets.clone(),
            strip: settings.bib_strip_private_fields,
            source: Arc::from(""),
            doc: Arc::new(parse_bibtex("")),
            rev,
            counts: Arc::default(),
            pinned: HashSet::new(),
            form: None,
            list: cards::Cards::new(settings, w, cx),
            notice: None,
            storage: storage::Storage::default(),
            epoch: 0,
            parsed_epoch: 0,
            observed: (0, rev),
            parsing: None,
            _editor_subscription: editor_subscription,
        };
        manager.start_parse(cx);
        manager.load_pins(cx);
        manager
    }

    pub(super) fn settings_changed(
        &mut self,
        settings: &Settings,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme = settings.theme();
        self.tr = settings.bundle();
        self.reduce = settings.reduce;
        self.presets.clone_from(&settings.bib_tag_presets);
        self.strip = settings.bib_strip_private_fields;
        self.update_card_settings(settings, w, cx);
        cx.notify();
    }

    pub(super) fn set_counts(
        &mut self,
        counts: Arc<HashMap<String, usize>>,
        cx: &mut Context<Self>,
    ) {
        if !Arc::ptr_eq(&self.counts, &counts) {
            self.counts = counts;
            self.refresh_cards(cx);
            cx.notify();
        }
    }

    /// The shell calls this after replacing the editor document, which can reuse a revision.
    pub(super) fn reloaded(&mut self, cx: &mut Context<Self>) {
        self.epoch = self.epoch.wrapping_add(1);
        self.source_changed(cx);
    }

    fn t(&self, key: K) -> String {
        self.tr.text(key).to_owned()
    }

    fn stamp(&self) -> (u64, FileRev) {
        (self.parsed_epoch, self.rev)
    }

    fn live_stamp(&self, cx: &App) -> (u64, FileRev) {
        (self.epoch, self.editor.read(cx).revision())
    }

    fn is_current(&self, cx: &App) -> bool {
        self.parsing.is_none() && self.live_stamp(cx) == self.stamp()
    }

    fn diagnostic_message(&self) -> Option<String> {
        let first = self.doc.diagnostics.first()?;
        let reason = match first.kind {
            BibDiagnosticKind::DuplicateKey => K::BibDuplicateKey,
            BibDiagnosticKind::UnexpectedText => K::BibUnexpectedText,
            BibDiagnosticKind::ExpectedType => K::BibExpectedType,
            BibDiagnosticKind::ExpectedOpen => K::BibExpectedOpen,
            BibDiagnosticKind::UnterminatedComment => K::BibUnterminatedComment,
            BibDiagnosticKind::ExpectedMacroName => K::BibExpectedMacroName,
            BibDiagnosticKind::ExpectedEquals => K::BibExpectedEquals,
            BibDiagnosticKind::ExpectedClose => K::BibExpectedClose,
            BibDiagnosticKind::ExpectedKey => K::BibExpectedKey,
            BibDiagnosticKind::ExpectedCommaOrClose => K::BibExpectedCommaOrClose,
            BibDiagnosticKind::ExpectedFieldName => K::BibExpectedFieldName,
            BibDiagnosticKind::ExpectedValue => K::BibExpectedValue,
            BibDiagnosticKind::UnterminatedBrace => K::BibUnterminatedBrace,
            BibDiagnosticKind::UnterminatedQuote => K::BibUnterminatedQuote,
        };
        Some(
            self.tr
                .text(K::BibDiagnosticSummary)
                .replace("{count}", &self.doc.diagnostics.len().to_string())
                .replace("{line}", &first.line.to_string())
                .replace("{column}", &first.column.to_string())
                .replace("{reason}", self.tr.text(reason)),
        )
    }

    fn diagnostic_source_button(&self, id: &'static str, label: K, cx: &Context<Self>) -> Button {
        let stamp = self.stamp();
        let label = self.t(label);
        Button::new(id)
            .debug_selector(move || id.into())
            .ghost()
            .h(px(26.))
            .min_w(px(4. * METRICS.ui_font_size + 2. * PANE_PADDING_X))
            .px(px(PANE_PADDING_X))
            .rounded(px(BUTTON_RADIUS))
            .flex_shrink_0()
            .focus_ring(false)
            .map(|button| keyboard_focus(button, self.theme.mode()))
            .accessibility_label(label.clone())
            .child(
                div()
                    .flex_none()
                    .text_size(px(METRICS.ui_font_size))
                    .child(label),
            )
            .on_click(cx.listener(move |s, _, w, cx| s.open_diagnostic_source(stamp, w, cx)))
    }

    fn open_diagnostic_source(
        &self,
        stamp: (u64, FileRev),
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stamp() != stamp || !self.is_current(cx) {
            return;
        }
        let (Some(workbench), Some(first)) = (&self.workbench, self.doc.diagnostics.first()) else {
            return;
        };
        let manager = cx.entity_id();
        if let Err(error) = workbench.update(cx, |shell, cx| {
            shell.show_bib_diagnostic_source(manager, first.span.start, w, cx);
        }) {
            tracing::trace!(%error, "workbench closed before bibliography source navigation");
        }
    }

    fn diagnostic_banner(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.is_current(cx) {
            return None;
        }
        let message = self.diagnostic_message()?;
        let ui = self.theme.ui();
        let warning = rgb(ui.diagnostic_warning);
        Some(
            div()
                .mx(px(PANE_PADDING_X))
                .my(px(4.))
                .px(px(PANE_PADDING_X))
                .py(px(4.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(PANE_PADDING_X))
                .rounded(px(6.))
                .bg(rgb(ui.bg_editor).blend(warning.opacity(DIAGNOSTIC_WASH_OPACITY)))
                .border_1()
                .border_color(warning.opacity(0.35))
                .text_size(px(METRICS.ui_font_size))
                .text_color(rgb(ui.text_primary))
                .child(
                    div()
                        .flex_none()
                        .child(icon_svg("warning", 14., ui.diagnostic_warning)),
                )
                .child(div().flex_1().min_w_0().child(message))
                .child(self.diagnostic_source_button("bib-locate-source", K::BibLocateSource, cx)),
        )
    }

    fn parse_failure(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(PANE_PADDING_X))
            .p(px(PANE_PADDING_X))
            .text_size(px(METRICS.ui_font_size))
            .text_color(rgb(self.theme.ui().text_primary))
            .child(self.t(K::BibParseFailure))
            .child(self.diagnostic_source_button("bib-open-source", K::BibOpenSource, cx))
            .into_any_element()
    }

    fn source_changed(&mut self, cx: &mut Context<Self>) {
        let stamp = self.live_stamp(cx);
        if self.observed == stamp {
            return;
        }
        self.observed = stamp;
        if self.form.take().is_some() {
            self.notice = Some(K::BibStale);
        } else if self.notice == Some(K::BibDeleted) {
            self.notice = None;
        }
        if self.parsing.is_none() {
            self.start_parse(cx);
        }
        cx.notify();
    }

    fn start_parse(&mut self, cx: &mut Context<Self>) {
        let stamp = self.observed;
        let snapshot = self.editor.read(cx).snapshot();
        self.parsing = Some(cx.spawn(async move |view, cx| {
            let (source, doc) = cx
                .background_spawn(async move {
                    let source: Arc<str> = Arc::from(snapshot_text(&snapshot).as_ref());
                    let doc = Arc::new(parse_bibtex(&source));
                    (source, doc)
                })
                .await;
            if let Err(error) = view.update(cx, |view, cx| {
                // Read the editor directly in case its pending notification hasn't reached us.
                view.source_changed(cx);
                view.parsing = None;
                if view.observed != stamp {
                    view.start_parse(cx);
                    cx.background_spawn(async move { drop((source, doc)) })
                        .detach();
                    return;
                }
                (view.parsed_epoch, view.rev) = stamp;
                let old_source = std::mem::replace(&mut view.source, source);
                let old_doc = std::mem::replace(&mut view.doc, doc);
                view.refresh_cards(cx);
                cx.background_spawn(async move { drop((old_source, old_doc)) })
                    .detach();
                cx.notify();
            }) {
                tracing::trace!(%error, "bibliography manager closed before parse publication");
            }
        }));
    }

    fn apply(
        &mut self,
        patch: Result<TextPatch, BibEditError>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let failure = if !self.is_current(cx) {
            K::BibStale
        } else {
            match patch {
                Ok(patch) => {
                    let accepted = self.editor.update(cx, |editor, cx| {
                        editor.insert_text(Some(patch.range), &patch.replacement, w, cx)
                    });
                    if accepted {
                        self.notice = None;
                        cx.notify();
                        return true;
                    }
                    K::SaveFailed
                }
                Err(BibEditError::EmptyKey | BibEditError::InvalidKey) => K::BibInvalidKey,
                Err(BibEditError::DuplicateKey(_)) => K::BibDuplicateKey,
                Err(BibEditError::InvalidIndex | BibEditError::StaleDocument) => K::BibStale,
                Err(
                    BibEditError::InvalidEntryType
                    | BibEditError::InvalidFieldName
                    | BibEditError::InvalidValue
                    | BibEditError::AmbiguousField(_),
                ) => K::BibInvalidValue,
                Err(BibEditError::MalformedDocument) => K::Error,
            }
        };
        self.notice = Some(failure);
        cx.notify();
        false
    }

    fn delete(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let patch = patch_delete_entry(&self.source, &self.doc, index);
        if self.apply(patch, w, cx) {
            // Advance past our own commit before associating its success notice with the source.
            self.source_changed(cx);
            self.notice = Some(K::BibDeleted);
        }
    }

    fn reorder(&mut self, from: usize, to: usize, w: &mut Window, cx: &mut Context<Self>) {
        let patch = patch_reorder_entries(&self.source, &self.doc, from, to);
        self.apply(patch, w, cx);
    }
}

impl Render for BibManagerView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = *self.theme.ui();
        let row = |message: String, color| {
            div()
                .w_full()
                .h(px(METRICS.tree_row_height))
                .flex_none()
                .flex()
                .items_center()
                .px(px(PANE_PADDING_X))
                .text_size(px(METRICS.ui_font_size))
                .text_color(rgb(color))
                .child(div().min_w_0().truncate().child(message))
        };
        let notice = self.notice.map(|key| {
            let color = if key == K::BibDeleted {
                ui.diagnostic_success
            } else {
                ui.diagnostic_error
            };
            row(self.t(key), color)
        });
        let diagnostic = self.diagnostic_banner(cx);
        let body = if self.form.is_some() {
            self.render_form(w, cx)
        } else {
            self.render_cards(w, cx)
        };
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(ui.bg_editor))
            .children(notice)
            .children(diagnostic)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(body),
            )
    }
}
