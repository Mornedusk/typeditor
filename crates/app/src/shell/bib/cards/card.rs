use super::*;
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use typeditor_theme::{contracts::CARD_RADIUS, tokens::icon_svg};

#[derive(Clone, Copy)]
pub(super) enum Badge {
    Key,
    Article,
    Conference,
    Book,
    Other,
    Cited,
    Neutral,
    Duplicate,
}

impl Badge {
    fn entry_type(kind: &str) -> Self {
        match kind {
            "article" => Self::Article,
            "conference" | "inproceedings" | "proceedings" => Self::Conference,
            "book" | "inbook" | "incollection" | "thesis" | "phdthesis" | "mastersthesis" => {
                Self::Book
            }
            _ => Self::Other,
        }
    }

    pub(super) fn colors(self, theme: Theme) -> (u32, u32) {
        let surface = theme.mode().surfaces();
        match self {
            Self::Key => (theme.link(), theme.pair(0x27354D, 0xDEE9FC)),
            Self::Article => (surface.teal, theme.pair(0x213B3D, 0xDBEFEF)),
            Self::Conference => (surface.violet, theme.pair(0x332D47, 0xEDE5FB)),
            Self::Book => (surface.amber, theme.pair(0x383226, 0xF5EBDA)),
            Self::Other => (
                theme.pair(0xBBC8DC, 0x445671),
                theme.pair(0x2B3443, 0xE4EAF3),
            ),
            Self::Cited => (surface.emerald, theme.pair(0x243A30, 0xE0EFE6)),
            Self::Neutral => (surface.neutral, theme.ui().bg_elevated),
            Self::Duplicate => (surface.amber, theme.pair(0x49391F, 0xFCE5B9)),
        }
    }
}

pub(super) struct CardLines {
    authors: bool,
    venue_year: bool,
    tags: bool,
    links: bool,
    abstract_text: bool,
}

impl CardLines {
    pub(super) fn for_entry(entry: &BibEntry, fields: BibFields) -> Self {
        Self {
            authors: fields.show_authors && !entry.author().is_empty(),
            venue_year: fields.show_venue_year
                && (!entry.venue().is_empty() || !entry.year().is_empty()),
            tags: fields.show_tags
                && entry.field("keywords").is_some_and(|field| {
                    field
                        .display_value
                        .split([',', ';'])
                        .any(|tag| !tag.trim().is_empty())
                }),
            links: fields.show_doi_url && (!entry.doi().is_empty() || !entry.url().is_empty()),
            abstract_text: fields.show_abstract && !entry.abstract_text().is_empty(),
        }
    }

    pub(super) fn len(&self) -> usize {
        usize::from(self.authors)
            + usize::from(self.venue_year)
            + usize::from(self.tags)
            + usize::from(self.links)
            + usize::from(self.abstract_text)
    }
}

impl BibManagerView {
    pub(super) fn card_at(
        &self,
        slot: usize,
        top: Pixels,
        lifted: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let ui = theme.ui();
        let index = self.list.projection.indices[slot];
        let entry = &self.doc.entries[index];
        let key = format!("@{}", entry.key);
        let pinned = self.pinned.contains(&entry.key);
        let fields = self.list.fields;
        let lines = CardLines::for_entry(entry, fields);
        let title = if entry.title().is_empty() {
            key.clone()
        } else {
            entry.title().to_owned()
        };
        let count = model::citation_count(&self.counts, entry);
        let stamp = self.stamp();

        let mut header = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(CARD_CONTROL))
            .flex_shrink_0();
        if self.list.reorder_enabled() {
            let drag_key = DragKey {
                scope: self.card_scope(cx),
                slot,
                index,
            };
            let label = self.t(K::BibReorder);
            let grip = div()
                .id("bib-reorder")
                .debug_selector(move || format!("bib-reorder-{index}"))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(CARD_CONTROL))
                .rounded(px(BUTTON_RADIUS))
                .child(icon_svg("menu", 15., ui.text_secondary))
                .aria_label(label.clone())
                .cursor_grab();
            let grip = if lifted {
                grip
            } else {
                let view = cx.weak_entity();
                let hover_bg = theme.hover_surface(ui.bg_sidebar);
                grip.hover(move |style| style.bg(rgb(hover_bg)))
                    .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                    .on_drag(drag_key, move |key, offset, w, cx| {
                        if let Err(error) = view.update(cx, |s, cx| {
                            s.start_card_drag(*key, offset.y, w, cx);
                        }) {
                            tracing::debug!(%error, "Bibliography manager closed before drag");
                        }
                        cx.new(|_| Empty)
                    })
            };
            header = header.child(grip);
        }
        header = header.child(
            div()
                .debug_selector(move || format!("bib-card-title-{index}"))
                .flex_1()
                .min_w_0()
                .h(px(TITLE_LINE))
                .truncate()
                .text_size(px(15.))
                .line_height(px(TITLE_LINE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
        {
            let pin = if pinned {
                (K::BibUnpin, "unpin")
            } else {
                (K::BibPin, "pin")
            };
            let copy = key.clone();
            header = header
                .child(self.card_action(
                    "bib-pin",
                    pin.1,
                    pin.0,
                    Control::Card,
                    cx,
                    move |s, _, cx| {
                        s.toggle_pin(index, cx);
                    },
                ))
                .child(self.card_action(
                    "bib-copy",
                    "copy",
                    K::BibCopyKey,
                    Control::Card,
                    cx,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    },
                ))
                .child(self.card_action(
                    "bib-edit",
                    "write",
                    K::BibEdit,
                    Control::Card,
                    cx,
                    move |s, w, cx| {
                        s.begin_form(Some(index), w, cx);
                    },
                ))
                .child(self.card_action(
                    "bib-delete",
                    "close",
                    K::BibDelete,
                    Control::Delete,
                    cx,
                    move |s, w, cx| {
                        s.delete(index, w, cx);
                    },
                ));
        }

        let citation_label = if count == 0 {
            self.t(K::BibUncited)
        } else {
            self.t(K::BibCitedCount)
                .replace("{count}", &count.to_string())
        };
        let mut body = div().flex().flex_col().min_w_0().child(header).child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(METADATA_LINE))
                .mt(px(BADGE_INSET_TOP))
                .flex_shrink_0()
                .min_w_0()
                .child(
                    self.card_badge(key, Badge::Key)
                        .font_family("monospace")
                        .flex_shrink_1()
                        .max_w(relative(0.6)),
                )
                .when(entry.duplicate_key, |d| {
                    d.child(
                        self.card_badge(self.t(K::BibDuplicateBadge), Badge::Duplicate)
                            .debug_selector(move || format!("bib-duplicate-{index}")),
                    )
                })
                .child(
                    self.card_badge(
                        entry.entry_type.clone(),
                        Badge::entry_type(&entry.entry_type),
                    )
                    .flex_shrink_1(),
                )
                .when(fields.show_cited_badge, |d| {
                    let badge = if count == 0 {
                        Badge::Neutral
                    } else {
                        Badge::Cited
                    };
                    d.child(self.card_badge(citation_label, badge))
                }),
        );
        if lines.authors {
            body = body.child(metadata(entry.author().to_owned(), ui.text_secondary));
        }
        if lines.venue_year {
            let venue_year = match (entry.venue(), entry.year()) {
                ("", year) => year.to_owned(),
                (venue, "") => venue.to_owned(),
                (venue, year) => format!("{venue} · {year}"),
            };
            body = body.child(metadata(venue_year, ui.text_secondary));
        }
        if lines.tags {
            body = body.child(
                div()
                    .id("bib-tags")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .h(px(METADATA_LINE))
                    .flex_shrink_0()
                    .overflow_x_scroll()
                    .children(entry.tags().into_iter().enumerate().map(|(i, tag)| {
                        let active = self.list.filter.tag.as_ref() == Some(&tag);
                        let chip = self
                            .card_badge(tag.clone(), Badge::Neutral)
                            .id(("bib-tag", i));
                        typeditor_theme::tokens::toggle_frame(
                            chip,
                            theme.mode(),
                            ui.bg_sidebar,
                            active,
                        )
                        .cursor_pointer()
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if s.stamp() == stamp && s.is_current(cx) {
                                s.list.filter.tag =
                                    (s.list.filter.tag.as_ref() != Some(&tag)).then(|| tag.clone());
                                s.reset_card_projection(cx);
                            }
                        }))
                    })),
            );
        }
        if lines.links {
            let doi = entry.doi();
            let url = entry.url();
            body = body.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .h(px(METADATA_LINE))
                    .flex_shrink_0()
                    .min_w_0()
                    .when(!doi.is_empty(), |d| {
                        d.child(metadata(format!("DOI {doi}"), theme.link()).flex_1())
                    })
                    .when(!url.is_empty(), |d| {
                        d.child(metadata(url.to_owned(), ui.text_secondary).flex_1())
                    }),
            );
        }
        if lines.abstract_text {
            let text = entry.abstract_text();
            let excerpt = match text.char_indices().nth(160) {
                Some((end, _)) => format!("{}…", text[..end].trim_end()),
                None => text.to_owned(),
            };
            body = body.child(
                metadata(excerpt, ui.text_secondary)
                    .debug_selector(move || format!("bib-card-abstract-{index}")),
            );
        }

        div()
            .id(("bib-card", index))
            .debug_selector(move || format!("bib-card-{index}"))
            .absolute()
            .left(px(PANE_PADDING_X))
            .right(px(PANE_PADDING_X))
            .top(top)
            .h(px(self.list.row_height() - CARD_GAP))
            .rounded(px(CARD_RADIUS))
            .border(px(CARD_BORDER))
            .border_color(rgb(if lifted {
                theme.grip_hover()
            } else {
                theme.control_border()
            }))
            .bg(rgb(if lifted {
                theme.selected_bg()
            } else {
                ui.bg_sidebar
            }))
            .px(px(CARD_PAD_X))
            .py(px(CARD_PAD_Y))
            .text_color(rgb(ui.text_primary))
            .child(body)
    }

    pub(super) fn card_badge(&self, label: String, badge: Badge) -> Div {
        let (ink, fill) = badge.colors(self.theme);
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .min_w_0()
            .h(px(METADATA_LINE))
            .rounded(px(BUTTON_RADIUS))
            .px(px(4.))
            .bg(rgb(fill))
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(rgb(ink))
            .child(div().min_w_0().truncate().child(label))
    }

    pub(super) fn card_action(
        &self,
        id: &'static str,
        glyph: &'static str,
        key: K,
        control: Control,
        cx: &Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        let stamp = self.stamp();
        self.card_button(id, glyph, self.t(key), control)
            .when(matches!(control, Control::Delete), |button| {
                let surface = self.theme.mode().surfaces();
                button.custom(
                    ButtonCustomVariant::new(cx)
                        .hover(rgb(surface.diff_deleted).into())
                        .active(rgb(surface.diff_deleted_emphasis).into()),
                )
            })
            .on_click(cx.listener(move |s, _, w, cx| {
                if s.stamp() == stamp && s.is_current(cx) {
                    run(s, w, cx);
                }
            }))
    }
}

fn metadata(text: String, color: u32) -> Div {
    div()
        .h(px(METADATA_LINE))
        .flex_shrink_0()
        .min_w_0()
        .truncate()
        .text_size(px(METRICS.ui_font_size))
        .line_height(px(METADATA_LINE))
        .text_color(rgb(color))
        .child(text)
}
