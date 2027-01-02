use super::*;
use typeditor_theme::{
    contracts::CARD_RADIUS,
    ui::{BadgeTone, ControlSize, TextSize, UiBadge, UiToggle},
};

fn entry_type_tone(kind: &str) -> BadgeTone {
    match kind {
        "article" => BadgeTone::Teal,
        "conference" | "inproceedings" | "proceedings" => BadgeTone::Violet,
        "book" | "inbook" | "incollection" | "thesis" | "phdthesis" | "mastersthesis" => {
            BadgeTone::Warning
        }
        _ => BadgeTone::Slate,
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
            let grip = self
                .card_button("bib-reorder", "menu", self.t(K::BibReorder), Control::Card)
                .build()
                .debug_selector(move || format!("bib-reorder-{index}"))
                .tab_stop(false)
                .cursor_grab();
            let grip = if lifted {
                grip
            } else {
                let view = cx.weak_entity();
                grip.on_drag(drag_key, move |key, offset, w, cx| {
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
                    self.card_badge(key, BadgeTone::Accent)
                        .mono()
                        .build()
                        .flex_shrink_1()
                        .max_w(relative(0.6)),
                )
                .when(entry.duplicate_key, |d| {
                    d.child(
                        self.card_badge(self.t(K::BibDuplicateBadge), BadgeTone::Amber)
                            .build()
                            .debug_selector(move || format!("bib-duplicate-{index}")),
                    )
                })
                .child(
                    self.card_badge(entry.entry_type.clone(), entry_type_tone(&entry.entry_type))
                        .build()
                        .flex_shrink_1(),
                )
                .when(fields.show_cited_badge, |d| {
                    let badge = if count == 0 {
                        BadgeTone::Neutral
                    } else {
                        BadgeTone::Success
                    };
                    d.child(self.card_badge(citation_label, badge).build())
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
                        let (_, fill) = BadgeTone::Neutral.colors(theme.mode(), ui.bg_sidebar);
                        UiToggle::new(
                            ("bib-tag", i),
                            theme.mode(),
                            ui.bg_sidebar,
                            tag.clone(),
                            active,
                        )
                        .size(ControlSize::Xs)
                        .frame()
                        .px_0()
                        .when(!active, |d| d.bg(rgb(fill)))
                        .child(
                            self.card_badge(tag.clone(), BadgeTone::Neutral)
                                .build()
                                .h_full()
                                .bg(transparent_black()),
                        )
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

    pub(super) fn card_badge(&self, label: String, tone: BadgeTone) -> UiBadge {
        UiBadge::new(self.theme.mode(), self.theme.ui().bg_sidebar, tone, label)
            .text_size(TextSize::Sm)
    }

    pub(super) fn card_action(
        &self,
        id: &'static str,
        glyph: &'static str,
        key: K,
        control: Control,
        cx: &Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let stamp = self.stamp();
        self.card_button(id, glyph, self.t(key), control)
            .build()
            .debug_selector(move || id.into())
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
