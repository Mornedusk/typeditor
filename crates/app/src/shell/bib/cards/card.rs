use super::*;
use gpui_component::button::Button;
use typeditor_theme::{contracts::CARD_RADIUS, tokens::icon_svg};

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
        usize::from(self.authors || self.venue_year)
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

        let mut header = div().flex().items_center().gap(px(4.)).h(px(CONTROL));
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
                .size(px(CONTROL))
                .rounded(px(BUTTON_RADIUS))
                .child(icon_svg("menu", 14., ui.text_secondary))
                .aria_label(label.clone())
                .cursor_grab();
            let grip = if lifted {
                grip
            } else {
                let view = cx.weak_entity();
                control_hover(grip, theme.mode())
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
                .flex_1()
                .min_w_0()
                .truncate()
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
                .child(
                    self.card_action("bib-pin", pin.1, pin.0, cx, move |s, _, cx| {
                        s.toggle_pin(index, cx);
                    }),
                )
                .child(
                    self.card_action("bib-copy", "copy", K::BibCopyKey, cx, move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    }),
                )
                .child(
                    self.card_action("bib-edit", "write", K::BibEdit, cx, move |s, w, cx| {
                        s.begin_form(Some(index), w, cx);
                    }),
                )
                .child(self.card_action(
                    "bib-delete",
                    "close",
                    K::BibDelete,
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
        let mut body = div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(LINE))
                    .min_w_0()
                    .child(
                        self.card_badge(key)
                            .font_family("monospace")
                            .max_w(relative(0.6)),
                    )
                    .child(self.card_badge(entry.entry_type.clone()))
                    .when(fields.show_cited_badge, |d| {
                        d.child(self.card_badge(citation_label).flex_shrink_0())
                    }),
            );
        if lines.authors || lines.venue_year {
            body = body.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .h(px(LINE))
                    .min_w_0()
                    .when(lines.authors, |d| {
                        d.child(metadata(entry.author().to_owned(), ui.text_secondary).flex_1())
                    })
                    .when(lines.venue_year, |d| {
                        let venue_year = match (entry.venue(), entry.year()) {
                            ("", year) => year.to_owned(),
                            (venue, "") => venue.to_owned(),
                            (venue, year) => format!("{venue} · {year}"),
                        };
                        d.child(metadata(venue_year, ui.text_secondary).flex_1())
                    }),
            );
        }
        if lines.tags {
            body = body.child(
                div()
                    .id("bib-tags")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .h(px(LINE))
                    .overflow_x_scroll()
                    .children(entry.tags().into_iter().enumerate().map(|(i, tag)| {
                        let active = self.list.filter.tag.as_ref() == Some(&tag);
                        let chip = self
                            .card_badge(tag.clone())
                            .flex_shrink_0()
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
                    .h(px(LINE))
                    .min_w_0()
                    .when(!doi.is_empty(), |d| {
                        d.child(metadata(format!("DOI {doi}"), ui.text_secondary).flex_1())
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
            body = body.child(metadata(excerpt, ui.text_secondary));
        }

        div()
            .id(("bib-card", index))
            .absolute()
            .left(px(PANE_PADDING_X))
            .right(px(PANE_PADDING_X))
            .top(top)
            .h(px(self.list.row_height() - CARD_GAP))
            .rounded(px(CARD_RADIUS))
            .border_1()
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
            .p(px(CARD_PAD))
            .text_sm()
            .text_color(rgb(ui.text_primary))
            .child(body)
    }

    pub(super) fn card_badge(&self, label: String) -> Div {
        div()
            .min_w_0()
            .rounded(px(BUTTON_RADIUS))
            .px(px(4.))
            .bg(rgb(self.theme.ui().bg_elevated))
            .text_xs()
            .text_color(rgb(self.theme.ui().text_secondary))
            .truncate()
            .child(label)
    }

    pub(super) fn card_action(
        &self,
        id: &'static str,
        glyph: &'static str,
        key: K,
        cx: &Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        let stamp = self.stamp();
        self.card_button(id, glyph, self.t(key))
            .on_click(cx.listener(move |s, _, w, cx| {
                if s.stamp() == stamp && s.is_current(cx) {
                    run(s, w, cx);
                }
            }))
    }
}

fn metadata(text: String, color: u32) -> Div {
    div()
        .h(px(LINE))
        .min_w_0()
        .truncate()
        .text_xs()
        .text_color(rgb(color))
        .child(text)
}
