use super::*;
use gpui_component::{
    IndexPath, Sizable,
    input::{Textarea, TextareaState},
    select::{SearchableVec, Select, SelectEvent, SelectState},
};
use typeditor_core::bib::{
    BibEntryUpdate, NewBibEntry, patch_create_entry, patch_set_tags, patch_update_entry,
};
use typeditor_theme::{
    contracts::PANE_PADDING_X,
    tokens::FocusInputFrame,
    ui::{ButtonVariant, ToggleVariant, UiToggle},
};

#[cfg(test)]
mod tests;

const ENTRY_TYPES: [&str; 8] = [
    "article",
    "inproceedings",
    "book",
    "misc",
    "phdthesis",
    "mastersthesis",
    "techreport",
    "incollection",
];
const VENUE: &str = "journal";
const TAGS: &str = "keywords";
const ABSTRACT: &str = "abstract";
const FIELDS: [(K, &str); 7] = [
    (K::BibTitle, "title"),
    (K::BibAuthor, "author"),
    (K::BibYear, "year"),
    (K::BibVenue, VENUE),
    (K::BibDoi, "doi"),
    (K::BibUrl, "url"),
    (K::BibTags, TAGS),
];
const TAG_INDEX: usize = FIELDS.len() - 1;
const ROW_HEIGHT: f32 = 26.;
const LABEL_WIDTH: f32 = 86.;
const FIELD_GAP: f32 = 8.;
const FIELD_PAD_X: f32 = 7.;
const FIELD_LINE: f32 = 18.;

type EntryTypes = SearchableVec<SharedString>;
type Stamp = (u64, FileRev);

pub(super) struct Form {
    stamp: Stamp,
    index: Option<usize>,
    original: Draft,
    stored_venue: Option<&'static str>,
    entry_type: Entity<SelectState<EntryTypes>>,
    key: Entity<InputState>,
    fields: [Entity<InputState>; FIELDS.len()],
    abstract_text: Entity<TextareaState>,
    key_issue: Option<K>,
    presets: Vec<String>,
    selected_tags: Vec<String>,
    scroll: ScrollHandle,
    _events: Vec<Subscription>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Draft {
    entry_type: SharedString,
    key: SharedString,
    fields: [SharedString; FIELDS.len()],
    abstract_text: SharedString,
}

#[derive(Debug, PartialEq, Eq)]
enum Change {
    Unchanged,
    Tags { index: usize, value: String },
    Patch(TextPatch),
}

impl Draft {
    fn from_entry(entry: Option<&BibEntry>, stored_venue: Option<&str>) -> Self {
        let Some(entry) = entry else {
            return Self {
                entry_type: ENTRY_TYPES[0].into(),
                ..Self::default()
            };
        };
        let value = |name| {
            entry
                .field(name)
                .map_or_else(SharedString::default, |field| {
                    field.display_value.clone().into()
                })
        };
        Self {
            entry_type: entry.entry_type.clone().into(),
            key: entry.key.clone().into(),
            fields: FIELDS
                .map(|(_, name)| value(field_name(name, stored_venue, &entry.entry_type))),
            abstract_text: value(ABSTRACT),
        }
    }

    fn patch(
        &self,
        original: &Self,
        source: &str,
        doc: &BibDocument,
        index: Option<usize>,
        stored_venue: Option<&str>,
    ) -> Result<Change, BibEditError> {
        if index.is_some() && self == original {
            return Ok(Change::Unchanged);
        }
        let fields = FIELDS
            .iter()
            .zip(self.fields.iter().zip(&original.fields))
            .map(|((_, name), values)| (*name, values))
            .chain([(ABSTRACT, (&self.abstract_text, &original.abstract_text))])
            .filter_map(|(name, (value, before))| (value != before).then_some((name, value)));
        let entry_type =
            (self.entry_type != original.entry_type).then(|| self.entry_type.to_string());
        let key = (self.key != original.key).then(|| self.key.to_string());
        let mut changed = fields.clone();
        if let Some(index) = index
            && key.is_none()
            && entry_type.is_none()
            && let Some((TAGS, value)) = changed.next()
            && changed.next().is_none()
        {
            return Ok(Change::Tags {
                index,
                value: value.to_string(),
            });
        }
        let fields = fields
            .map(|(name, value)| {
                let name = field_name(name, stored_venue, &self.entry_type);
                let value = if name == TAGS {
                    split_tags(value).join(", ")
                } else {
                    value.to_string()
                };
                (name.to_owned(), (!value.trim().is_empty()).then_some(value))
            })
            .collect::<Vec<_>>();

        let Some(index) = index else {
            return patch_create_entry(
                source,
                &NewBibEntry {
                    entry_type: self.entry_type.to_string(),
                    key: self.key.to_string(),
                    fields: fields
                        .into_iter()
                        .filter_map(|(name, value)| value.map(|value| (name, value)))
                        .collect(),
                },
            )
            .map(Change::Patch);
        };
        patch_update_entry(
            source,
            doc,
            index,
            &BibEntryUpdate {
                entry_type,
                key,
                fields,
            },
        )
        .map(Change::Patch)
    }
}

fn venue_for_type(entry_type: &str) -> &'static str {
    match entry_type {
        "book" | "conference" | "inbook" | "incollection" | "inproceedings" | "proceedings" => {
            "booktitle"
        }
        _ => "journal",
    }
}

fn stored_venue(entry: &BibEntry) -> Option<&'static str> {
    entry.venue_field_name().or_else(|| {
        let preferred = venue_for_type(&entry.entry_type);
        [preferred, "journal", "booktitle", "publisher"]
            .into_iter()
            .find(|name| entry.field(name).is_some())
    })
}

fn field_name<'a>(name: &'a str, venue: Option<&'a str>, entry_type: &str) -> &'a str {
    if name == VENUE {
        venue.unwrap_or_else(|| venue_for_type(entry_type))
    } else {
        name
    }
}

fn split_tags(value: &str) -> Vec<String> {
    normalized_tags([value])
}

fn normalized_tags<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .flat_map(|value| value.split([',', ';']))
        .map(str::trim)
        .filter(|tag| !tag.is_empty() && seen.insert(*tag))
        .map(str::to_owned)
        .collect()
}

fn key_issue(key: &str, original: &Draft, index: Option<usize>, doc: &BibDocument) -> Option<K> {
    if index.is_some() && key == original.key.as_ref() {
        return None;
    }
    // Probe the core key grammar on an empty document, without reparsing the open library.
    let probe = NewBibEntry {
        entry_type: ENTRY_TYPES[0].to_owned(),
        key: key.to_owned(),
        ..NewBibEntry::default()
    };
    if patch_create_entry("", &probe).is_err() {
        return Some(K::BibInvalidKey);
    }
    doc.entries
        .iter()
        .enumerate()
        .any(|(i, entry)| index != Some(i) && entry.key == key)
        .then_some(K::BibDuplicateKey)
}

impl Form {
    fn is_composing(&self, cx: &App) -> bool {
        self.key.read(cx).is_composing()
            || self
                .fields
                .iter()
                .any(|state| state.read(cx).is_composing())
            || self.abstract_text.read(cx).is_composing()
    }

    fn draft(&self, cx: &App) -> Draft {
        Draft {
            entry_type: self
                .entry_type
                .read(cx)
                .selected_value()
                .cloned()
                .unwrap_or_else(|| self.original.entry_type.clone()),
            key: self.key.read(cx).value(),
            fields: std::array::from_fn(|i| self.fields[i].read(cx).value()),
            abstract_text: self.abstract_text.read(cx).value(),
        }
    }
}

impl BibManagerView {
    pub(super) fn begin_form(
        &mut self,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = index.and_then(|index| self.doc.entries.get(index));
        if !self.is_current(cx) || (index.is_some() && entry.is_none()) {
            self.notice = Some(K::BibStale);
            cx.notify();
            return;
        }
        let stored_venue = entry.and_then(stored_venue);
        let original = Draft::from_entry(entry, stored_venue);
        let mut types = ENTRY_TYPES.map(SharedString::from).to_vec();
        let selected = types
            .iter()
            .position(|value| value == &original.entry_type)
            .unwrap_or_else(|| {
                types.push(original.entry_type.clone());
                types.len() - 1
            });
        let entry_type = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(types),
                Some(IndexPath::new(selected)),
                w,
                cx,
            )
        });
        let key = cx.new(|cx| InputState::new(w, cx).default_value(original.key.clone()));
        let fields = std::array::from_fn(|i| {
            cx.new(|cx| InputState::new(w, cx).default_value(original.fields[i].clone()))
        });
        let abstract_text = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(3)
                .default_value(original.abstract_text.clone())
        });
        let id = key.entity_id();
        let tags_id = fields[TAG_INDEX].entity_id();
        let mut events = Vec::new();
        for input in std::iter::once(&key).chain(&fields) {
            events.push(
                cx.subscribe(input, move |s, input, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Change | InputEvent::Blur) {
                        return;
                    }
                    let Some(form) = s.form.as_mut().filter(|form| form.key.entity_id() == id)
                    else {
                        return;
                    };
                    let state = input.read(cx);
                    if !state.is_composing() {
                        if input.entity_id() == id {
                            form.key_issue =
                                key_issue(&state.value(), &form.original, form.index, &s.doc);
                        } else if input.entity_id() == tags_id {
                            form.selected_tags = split_tags(&state.value());
                        }
                        if matches!(event, InputEvent::Change) {
                            s.clear_form_error();
                        }
                    }
                    cx.notify();
                }),
            );
        }
        events.push(
            cx.subscribe(&abstract_text, move |s, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::Blur)
                    && s.form
                        .as_ref()
                        .is_some_and(|form| form.key.entity_id() == id)
                {
                    if matches!(event, InputEvent::Change) && !input.read(cx).is_composing() {
                        s.clear_form_error();
                    }
                    cx.notify();
                }
            }),
        );
        events.push(cx.subscribe(
            &entry_type,
            move |s, _, event: &SelectEvent<EntryTypes>, cx| {
                if matches!(event, SelectEvent::Confirm(_))
                    && s.form
                        .as_ref()
                        .is_some_and(|form| form.key.entity_id() == id)
                {
                    s.clear_form_error();
                    cx.notify();
                }
            },
        ));

        w.focus(&key.focus_handle(cx), cx);
        let selected_tags = split_tags(&original.fields[TAG_INDEX]);
        self.form = Some(Form {
            stamp: self.stamp(),
            index,
            original,
            stored_venue,
            entry_type,
            key,
            fields,
            abstract_text,
            key_issue: None,
            presets: split_tags(&self.presets),
            selected_tags,
            scroll: ScrollHandle::new(),
            _events: events,
        });
        self.notice = None;
        cx.notify();
    }

    fn clear_form_error(&mut self) {
        if matches!(
            self.notice,
            Some(K::BibDuplicateKey | K::BibInvalidKey | K::BibInvalidValue)
        ) {
            self.notice = None;
        }
    }

    pub(super) fn save_form(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.form else { return };
        if form.stamp != self.stamp() || !self.is_current(cx) {
            self.notice = Some(K::BibStale);
            cx.notify();
            return;
        }
        if form.is_composing(cx) {
            return;
        }
        let patch = form.draft(cx).patch(
            &form.original,
            &self.source,
            &self.doc,
            form.index,
            form.stored_venue,
        );
        match patch {
            Ok(Change::Unchanged) => {}
            Ok(Change::Tags { index, value }) => {
                self.notice = None;
                self.set_tags(index, &[value], w, cx);
                if self.notice.is_some() {
                    return;
                }
            }
            Ok(Change::Patch(patch)) => {
                if !self.apply(Ok(patch), w, cx) {
                    return;
                }
            }
            Err(error) => {
                self.apply(Err(error), w, cx);
                return;
            }
        }
        self.form = None;
        self.notice = None;
        cx.notify();
    }

    pub(super) fn set_tags(
        &mut self,
        index: usize,
        tags: &[String],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_current(cx) {
            self.notice = Some(K::BibStale);
            cx.notify();
            return;
        }
        let Some(entry) = self.doc.entries.get(index) else {
            self.notice = Some(K::BibStale);
            cx.notify();
            return;
        };
        let tags = normalized_tags(tags.iter().map(String::as_str));
        if entry.tags() == tags {
            return;
        }
        self.apply(patch_set_tags(&self.source, &self.doc, index, &tags), w, cx);
    }

    pub(super) fn render_form(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.form else {
            return div().into_any_element();
        };
        let mode = self.theme.mode();
        let ui = self.theme.ui();
        let palette = mode.surfaces();
        let stale = form.stamp != self.stamp() || !self.is_current(cx);
        let key = form.key.read(cx);
        let save_issue = if stale {
            Some(K::BibStale)
        } else if let Some(issue) = form.key_issue {
            Some(issue)
        } else if form.is_composing(cx) {
            Some(K::WaitingForInput)
        } else if form.index.is_none() && key.value().is_empty() {
            Some(K::BibExpectedKey)
        } else {
            None
        };

        let label = self.t(K::BibType);
        let entry_type = Select::new(&form.entry_type)
            .id("bib-form-entry-type")
            .accessibility_label(label.clone())
            .appearance(false)
            .border_0()
            .small()
            .w_full()
            .h(px(ROW_HEIGHT - 2.))
            .pl(px(FIELD_PAD_X))
            .pr(px(6.))
            .text_size(px(METRICS.ui_font_size))
            .scroll_bounce(!self.reduce);
        let frame = field_frame(
            form.entry_type.entity_id(),
            form.entry_type.focus_handle(cx),
            mode,
            div()
                .debug_selector(|| "bib-form-type-frame".into())
                .h(px(ROW_HEIGHT))
                .bg(rgb(palette.combo_bg))
                .child(entry_type),
        );

        let fields = div()
            .id("bib-form-fields")
            .debug_selector(|| "bib-form-fields".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(6.))
            .overflow_y_scroll()
            .track_scroll(&form.scroll)
            .px(px(PANE_PADDING_X))
            .py(px(6.))
            .child(property_row(label, frame))
            .child(self.form_input(K::BibKey, &form.key, cx))
            .when_some(form.key_issue, |fields, issue| {
                fields.child(
                    div()
                        .debug_selector(|| "bib-form-key-issue".into())
                        .ml(px(LABEL_WIDTH + FIELD_GAP))
                        .flex_shrink_0()
                        .text_color(rgb(ui.diagnostic_error))
                        .child(self.t(issue)),
                )
            })
            .children(
                FIELDS
                    .iter()
                    .zip(&form.fields)
                    .map(|((label, _), state)| self.form_input(*label, state, cx)),
            );
        let mut presets = div().flex().flex_wrap().gap(px(5.));
        for (index, preset) in form.presets.iter().enumerate() {
            let label = preset.clone();
            let tags = form.fields[TAG_INDEX].clone();
            let id = form.key.entity_id();
            presets = presets.child(
                UiToggle::new(
                    ("bib-form-preset", index),
                    mode,
                    ui.bg_sidebar,
                    label.clone(),
                    form.selected_tags.contains(preset),
                )
                .variant(ToggleVariant::Outlined)
                .build()
                .debug_selector(move || format!("bib-form-preset-{index}"))
                .on_click(cx.listener(move |s, _, w, cx| {
                    if s.form
                        .as_ref()
                        .is_none_or(|form| form.key.entity_id() != id)
                    {
                        return;
                    }
                    tags.update(cx, |input, cx| {
                        if input.is_composing() {
                            return;
                        }
                        let mut values = split_tags(&input.value());
                        if let Some(index) = values.iter().position(|tag| tag == &label) {
                            values.remove(index);
                        } else {
                            values.push(label.clone());
                        }
                        input.set_value(values.join(", "), w, cx);
                    });
                })),
            );
        }
        let label = self.t(K::BibAbstract);
        let abstract_input = Textarea::new(&form.abstract_text)
            .accessibility_id("bib-form-abstract")
            .aria_label(label.clone())
            .appearance(false)
            .bordered(false)
            .w_full()
            .text_size(px(METRICS.ui_font_size))
            .line_height(px(FIELD_LINE));
        let abstract_frame = field_frame(
            form.abstract_text.entity_id(),
            form.abstract_text.focus_handle(cx),
            mode,
            div()
                .bg(rgb(palette.input_bg))
                .px(px(FIELD_PAD_X))
                .py(px(3.))
                .child(abstract_input),
        );
        let fields = fields
            .when(!form.presets.is_empty(), |fields| {
                fields.child(property_row(String::new(), presets))
            })
            .child(property_row(label, abstract_frame));
        let id = form.key.entity_id();
        let cancel = UiButton::new("bib-form-cancel", mode, ui.bg_sidebar, self.t(K::Cancel))
            .variant(ButtonVariant::Outlined)
            .build()
            .debug_selector(|| "bib-form-cancel".into())
            .on_click(cx.listener(move |s, _, _, cx| {
                if s.form
                    .as_ref()
                    .is_some_and(|form| form.key.entity_id() == id)
                {
                    s.form = None;
                    s.notice = None;
                    cx.notify();
                }
            }));
        let save = UiButton::new("bib-form-save", mode, ui.bg_sidebar, self.t(K::Save))
            .variant(ButtonVariant::Primary);
        let save = match save_issue {
            Some(reason) => save.disabled(self.t(reason)).build(),
            None => save.build().on_click(cx.listener(move |s, _, w, cx| {
                if s.form
                    .as_ref()
                    .is_some_and(|form| form.key.entity_id() == id)
                {
                    s.save_form(w, cx);
                }
            })),
        }
        .debug_selector(|| "bib-form-save".into());
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(rgb(ui.bg_sidebar))
            .text_color(rgb(ui.text_primary))
            .text_size(px(METRICS.ui_font_size))
            .line_height(px(FIELD_LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(ROW_HEIGHT))
                    .px(px(PANE_PADDING_X))
                    .font_weight(FontWeight::SEMIBOLD)
                    .border_b_1()
                    .border_color(rgb(ui.border_subtle))
                    .child(self.t(if form.index.is_some() {
                        K::BibEdit
                    } else {
                        K::BibAdd
                    })),
            )
            .child(fields)
            .when(stale && self.notice != Some(K::BibStale), |d| {
                d.child(
                    div()
                        .px(px(PANE_PADDING_X))
                        .text_color(rgb(ui.diagnostic_error))
                        .child(self.t(K::BibStale)),
                )
            })
            .child(
                div()
                    .debug_selector(|| "bib-form-footer".into())
                    .flex()
                    .justify_end()
                    .flex_shrink_0()
                    .gap(px(6.))
                    .px(px(PANE_PADDING_X))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(rgb(ui.border_subtle))
                    .child(cancel)
                    .child(save),
            )
            .into_any_element()
    }

    fn form_input(&self, label: K, state: &Entity<InputState>, cx: &App) -> Div {
        let selector = match label {
            K::BibKey => Some("bib-form-key"),
            K::BibTitle => Some("bib-form-title"),
            K::BibYear => Some("bib-form-year"),
            _ => None,
        };
        let label = self.t(label);
        let mode = self.theme.mode();
        let input = Input::new(state)
            .aria_label(label.clone())
            .appearance(false)
            .bordered(false)
            .small()
            .h(px(ROW_HEIGHT - 2.))
            .w_full()
            .px(px(FIELD_PAD_X))
            .py_0()
            .text_size(px(METRICS.ui_font_size))
            .line_height(px(FIELD_LINE));
        property_row(
            label,
            field_frame(
                state.entity_id(),
                state.focus_handle(cx),
                mode,
                div()
                    .when_some(selector, |d, selector| {
                        d.debug_selector(move || selector.into())
                    })
                    .h(px(ROW_HEIGHT))
                    .bg(rgb(mode.surfaces().input_bg))
                    .child(input),
            ),
        )
    }

    #[cfg(test)]
    pub(super) fn fill_form(
        &mut self,
        key: &str,
        title: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = self.form.as_ref().expect("open bibliography form");
        form.key.update(cx, |input, cx| input.set_value(key, w, cx));
        form.fields[0].update(cx, |input, cx| input.set_value(title, w, cx));
    }
}

fn field_frame(
    field: EntityId,
    focus: FocusHandle,
    mode: ThemeMode,
    frame: Div,
) -> FocusInputFrame {
    FocusInputFrame {
        field,
        focus,
        mode,
        frame: frame.rounded(px(ROW_RADIUS)),
    }
}

fn property_row(label: String, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .flex_shrink_0()
        .gap(px(FIELD_GAP))
        .child(
            div()
                .flex_shrink_0()
                .w(px(LABEL_WIDTH))
                .pt(px((ROW_HEIGHT - FIELD_LINE) / 2.))
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(control))
}
