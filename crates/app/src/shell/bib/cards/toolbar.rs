use super::*;
use gpui_component::{
    Selectable,
    button::Button,
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
};
use model::Status;
use typeditor_theme::{
    tokens::FocusInputFrame,
    ui::{BadgeTone, ButtonVariant, ControlSize, Elevation, UiCheckbox, UiPopoverFrame},
};

const SORTS: [BibSort; 5] = [
    BibSort::Source,
    BibSort::Year,
    BibSort::Author,
    BibSort::Title,
    BibSort::Citations,
];

type DisplayField = (K, fn(&mut BibFields) -> &mut bool);

const DISPLAY_FIELDS: [DisplayField; 6] = [
    (K::BibAuthors, |fields| &mut fields.show_authors),
    (K::BibVenueYear, |fields| &mut fields.show_venue_year),
    (K::BibTags, |fields| &mut fields.show_tags),
    (K::BibDoiUrl, |fields| &mut fields.show_doi_url),
    (K::BibAbstract, |fields| &mut fields.show_abstract),
    (K::BibCitedBadge, |fields| &mut fields.show_cited_badge),
];

#[derive(Clone)]
enum Choice {
    Status(Status),
    Type(Option<String>),
    Sort(BibSort),
}

enum MenuRow {
    Heading(String),
    Option(String, bool, Choice),
}

impl BibManagerView {
    pub(super) fn card_toolbar(&self, cx: &Context<Self>) -> Div {
        let mode = self.theme.mode();
        let label = self.t(K::BibSearch);
        let search = FocusInputFrame {
            field: self.list.search.entity_id(),
            focus: self.list.search.focus_handle(cx),
            mode,
            frame: div()
                .debug_selector(|| "bib-search".into())
                .flex_1()
                .min_w_0()
                .h(px(TOOLBAR_CONTROL))
                .rounded(px(BUTTON_RADIUS))
                .bg(rgb(mode.surfaces().input_bg))
                .child(
                    Input::new(&self.list.search)
                        .appearance(false)
                        .h_full()
                        .px(px(7.))
                        .py_0()
                        .text_size(px(METRICS.ui_font_size))
                        .line_height(px(METADATA_LINE))
                        .aria_label(label),
                ),
        };
        let mut filters: Vec<_> = Status::ALL
            .into_iter()
            .map(|status| {
                MenuRow::Option(
                    self.t(status.label()),
                    self.list.filter.status == status,
                    Choice::Status(status),
                )
            })
            .collect();
        filters.push(MenuRow::Heading(self.t(K::BibType)));
        filters.push(MenuRow::Option(
            self.t(K::BibAll),
            self.list.filter.kind.is_none(),
            Choice::Type(None),
        ));
        filters.extend(self.list.projection.kinds.iter().map(|kind| {
            MenuRow::Option(
                kind.clone(),
                self.list.filter.kind.as_ref() == Some(kind),
                Choice::Type(Some(kind.clone())),
            )
        }));
        let sort = SORTS
            .into_iter()
            .map(|sort| {
                MenuRow::Option(
                    self.t(sort.label()),
                    self.list.sort == sort,
                    Choice::Sort(sort),
                )
            })
            .collect();
        let filter_active =
            self.list.filter.status != Status::All || self.list.filter.kind.is_some();
        let filter = self
            .card_button(
                "bib-filter",
                "filter",
                self.t(K::BibFilter),
                Control::Toolbar,
            )
            .trigger()
            .debug_selector(|| "bib-filter".into())
            .selected(filter_active);
        let sort_label = format!(
            "{} · {}",
            self.t(K::BibSort),
            self.t(self.list.sort.label())
        );
        let sort = self.card_menu(
            self.card_button("bib-sort", "list", sort_label, Control::Toolbar)
                .trigger()
                .debug_selector(|| "bib-sort".into()),
            sort,
            cx,
        );

        let bar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .child(search)
            .child(self.card_menu(filter, filters, cx))
            .child(sort)
            .child(self.card_display(cx))
            .child(self.card_action(
                "bib-add",
                "plus",
                K::BibAdd,
                Control::Toolbar,
                cx,
                |s, w, cx| {
                    s.begin_form(None, w, cx);
                },
            ))
            .child(self.card_action(
                "bib-export",
                "export",
                K::BibExportSlim,
                Control::Toolbar,
                cx,
                |s, _, cx| {
                    s.export_slim(cx);
                },
            ));

        let mut toolbar = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(4.))
            .px(px(PANE_PADDING_X))
            .pt(px(CARD_GAP))
            .child(bar);
        if let Some(tag) = &self.list.filter.tag {
            let stamp = self.stamp();
            let active_tag = format!("{} · {tag}", self.t(K::BibTags));
            toolbar = toolbar.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        self.card_badge(active_tag, BadgeTone::Neutral)
                            .build()
                            .flex_shrink_1(),
                    )
                    .child(
                        self.card_button(
                            "bib-clear-tag",
                            "close",
                            self.t(K::BibAll),
                            Control::Toolbar,
                        )
                        .build()
                        .debug_selector(|| "bib-clear-tag".into())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if s.stamp() == stamp && s.is_current(cx) {
                                s.list.filter.tag = None;
                                s.reset_card_projection(cx);
                            }
                        })),
                    ),
            );
        }
        toolbar
    }

    pub(super) fn card_button(
        &self,
        id: &'static str,
        glyph: &'static str,
        label: String,
        control: Control,
    ) -> UiButton {
        let ui = self.theme.ui();
        let (host, size, icon_size, variant) = match control {
            Control::Card => (ui.bg_sidebar, ControlSize::Md, 15., ButtonVariant::Ghost),
            Control::Delete => (ui.bg_sidebar, ControlSize::Md, 15., ButtonVariant::Danger),
            Control::Toolbar => (ui.bg_editor, ControlSize::Lg, 16., ButtonVariant::Ghost),
        };
        UiButton::new(id, self.theme.mode(), host, label)
            .variant(variant)
            .size(size)
            .icon_only(glyph)
            .icon_size(icon_size)
    }

    fn card_menu(&self, trigger: Button, rows: Vec<MenuRow>, cx: &Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let stamp = self.stamp();
        trigger
            .dropdown_menu(move |mut menu, _, _| {
                for row in &rows {
                    match row {
                        MenuRow::Heading(label) => {
                            menu = menu.separator().item(PopupMenuItem::label(label.clone()));
                        }
                        MenuRow::Option(label, checked, choice) => {
                            let manager = view.clone();
                            let apply = choice.clone();
                            menu = menu.item(
                                PopupMenuItem::new(label.clone())
                                    .checked(*checked)
                                    .on_click(move |_, _, cx| {
                                        if let Err(error) = manager.update(cx, |s, cx| {
                                            if s.stamp() == stamp && s.is_current(cx) {
                                                match &apply {
                                                    Choice::Status(status) => s.list.filter.status = *status,
                                                    Choice::Type(kind) => s.list.filter.kind.clone_from(kind),
                                                    Choice::Sort(sort) => s.list.sort = *sort,
                                                }
                                                s.reset_card_projection(cx);
                                            }
                                        }) {
                                            tracing::trace!(%error, "bibliography menu owner closed");
                                        }
                                    }),
                            );
                        }
                    }
                }
                menu
            })
            .into_any_element()
    }

    fn card_display(&self, cx: &Context<Self>) -> Popover {
        let owner = cx.weak_entity();
        let stamp = self.stamp();
        let labels = DISPLAY_FIELDS.map(|(name, field)| (self.t(name), field));
        let mode = self.theme.mode();
        let host = self.theme.popup_bg();
        Popover::new("bib-display-popover")
            .trigger(
                self.card_button(
                    "bib-display",
                    "settings",
                    self.t(K::BibDisplay),
                    Control::Toolbar,
                )
                .trigger()
                .debug_selector(|| "bib-display".into()),
            )
            .appearance(false)
            .content(move |_, _, cx| {
                let frame = UiPopoverFrame::new(mode, Elevation::Floating)
                    .build()
                    .p(px(PANE_PADDING_X));
                let mut content = div().flex().flex_col().min_w(px(148.));
                let Ok(mut fields) = owner.read_with(cx, |s, _| s.list.fields) else {
                    return frame.child(content);
                };
                for (i, (label, field)) in labels.iter().enumerate() {
                    let view = owner.clone();
                    let field = *field;
                    content = content.child(
                        UiCheckbox::new(
                            ("bib-field", i),
                            mode,
                            host,
                            label.clone(),
                            *field(&mut fields),
                        )
                        .build()
                        .on_click(move |_, _, cx| {
                            if let Err(error) = view.update(cx, |s, cx| {
                                if s.stamp() == stamp && s.is_current(cx) {
                                    let checked = field(&mut s.list.fields);
                                    *checked = !*checked;
                                    s.list.fit_metadata(&s.doc.entries);
                                    s.list.drag = None;
                                    s.list.slides.clear();
                                    cx.notify();
                                }
                            }) {
                                tracing::trace!(%error, "bibliography display owner closed");
                            }
                        }),
                    );
                }
                frame.child(content)
            })
    }
}
