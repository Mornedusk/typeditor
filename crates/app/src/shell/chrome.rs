use super::*;
use typeditor_theme::tokens::{ISLAND_GAP, RAIL_BUTTON_SIZE};

use typeditor_theme::contracts::PANE_PADDING_X;

use pane_grid::{Center, PaneGrid, SWITCHER_HEIGHT, WRITE_HEADER_HEIGHT};
pub(super) fn icon(id: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(format!("icons/{id}.svg"))
        .size(px(size))
        .text_color(rgb(color))
}

/// A command names the main entry without identifying a document in the tree.
pub(super) fn command_icon(id: &'static str, size: f32, color: u32) -> Div {
    div()
        .relative()
        .flex_shrink_0()
        .size(px(size))
        .child(icon(id, size, color))
        .when(id == "file-typst-main", |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .child(icon("main-mark", size, color)),
            )
        })
}

pub(super) fn breadcrumb_segments(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split(['/', '\\']).filter(|s| !s.is_empty())
}

/// Icon-only actions expose the same localized name to screen readers and hover.
pub(super) trait IconHint {
    fn icon_hint(self, label: impl Into<SharedString>) -> Self;
}
impl IconHint for Stateful<Div> {
    fn icon_hint(self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.role(Role::Button)
            .aria_label(label.clone())
            .tooltip(move |w, cx| {
                let text = label.clone();
                Tooltip::element(move |_, _| {
                    let hint = text.clone();
                    div()
                        .debug_selector(move || format!("icon-hint-{hint}"))
                        .child(text.clone())
                })
                .build(w, cx)
            })
            .tooltip_show_delay(Duration::ZERO)
    }
}

fn icon_caption(
    button: Stateful<Div>,
    glyph: &'static str,
    label: SharedString,
    color: u32,
) -> Stateful<Div> {
    button
        .gap(px(6.))
        .child(icon(glyph, 16., color).flex_shrink_0())
        .when(!label.is_empty(), |d| {
            d.child(div().min_w_0().truncate().child(label))
        })
}

impl Workbench {
    fn action_frame(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        hover: Option<u32>,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let ui = self.ui();
        row()
            .id(id)
            .role(Role::Button)
            .aria_label(label.into())
            .flex_shrink_0()
            .justify_center()
            .h(px(28.))
            .px(px(8.))
            .rounded(px(BUTTON_RADIUS))
            .whitespace_nowrap()
            .text_color(rgb(ui.text_secondary))
            .when(active, |d| {
                d.bg(rgb(ui.accent_selected))
                    .text_color(rgb(ui.text_primary))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .map(|button| {
                let Some(callback) = callback else {
                    return button
                        .cursor_default()
                        .text_color(rgb(ui.text_muted))
                        .aria_description(self.t(K::Disabled));
                };
                button
                    .when_some(hover.filter(|_| !active), |d, hover| {
                        d.hover(move |d| d.bg(rgb(hover)))
                    })
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, w, cx| {
                        w.prevent_default();
                        cx.stop_propagation()
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        callback(s, w, cx)
                    }))
            })
    }

    pub(super) fn action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let label = label.into();
        self.action_frame(
            id,
            label.clone(),
            active,
            Some(self.theme.toolbar_hover_bg()),
            cx,
            Some(callback),
        )
        .when(!label.is_empty(), |d| d.child(label))
    }

    pub(super) fn icon_button(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.action(id, "", active, cx, callback)
            .icon_hint(label)
            .tab_index(0)
            .size(px(24.))
            .p_0()
            .rounded(px(4.))
            .child(icon(glyph, 14., self.ui().text_secondary))
    }

    pub(super) fn icon_action(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let label = label.into();
        let button = self.action_frame(
            id,
            label.clone(),
            active,
            Some(self.theme.toolbar_hover_bg()),
            cx,
            Some(callback),
        );
        icon_caption(button, glyph, label, self.ui().text_secondary)
    }

    pub(super) fn primary_action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        glyph: &'static str,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.primary_action_if(id, label, glyph, cx, Some(callback))
    }

    pub(super) fn primary_action_if(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        glyph: &'static str,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let label = label.into();
        let enabled = callback.is_some();
        let button = self.action_frame(
            id,
            label.clone(),
            false,
            Some(theme.primary_button_bg(true)),
            cx,
            callback,
        );
        let s = theme.mode().surfaces();
        let ink = if enabled {
            s.primary_button_fg
        } else {
            self.ui().text_muted
        };
        icon_caption(button, glyph, label, ink)
            .text_color(rgb(ink))
            .when(enabled, |d| {
                d.font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(s.primary))
                    .active(move |d| d.bg(rgb(s.primary_pressed)))
                    .when_some(s.primary_border, |d, border| {
                        d.shadow(vec![
                            BoxShadow::new(px(0.), px(0.), rgb(border).into())
                                .spread_radius(px(1.))
                                .inset(),
                        ])
                    })
            })
    }
    pub(super) fn button(
        &self,
        k: K,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let id = ("action", k as usize);
        let command = move |s: &mut Self, w: &mut Window, cx: &mut Cx| s.command(k, w, cx);
        let glyph = match k {
            K::OpenFolder => "folder",
            K::OpenFile => "document",
            K::QuickOpen => "search",
            K::AcademicPaper => "academic",
            K::Book3000 | K::TogglePreview => "review",
            K::Resume => "resume",
            K::Slides => "slides",
            K::CloseDrawer | K::Close => {
                return self
                    .action(id, label, active, cx, command)
                    .rounded(px(ROW_RADIUS));
            }
            _ => return self.action(id, label, active, cx, command),
        };
        if active {
            return self.primary_action(id, label, glyph, cx, command);
        }
        self.icon_action(id, glyph, label, false, cx, command)
    }
    pub(super) fn section(&self, key: K) -> Div {
        div()
            .mt(px(12.))
            .mb(px(4.))
            .text_color(rgb(self.ui().text_primary))
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.t(key))
    }
    pub(super) fn track(&self) -> Div {
        row()
            .flex_shrink_0()
            .h(px(32.))
            .p(px(SEGMENT_TRACK_PADDING))
            .gap(px(PILL.gap))
            .rounded(px(SEGMENT_TRACK_RADIUS))
            .bg(rgb(self.ui().bg_window))
    }
    pub(super) fn pill(&self, id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
        let ui = self.ui();
        let style = self.theme.pill(active, false);
        let hover = self.theme.pill(active, true);
        row()
            .id(id)
            .role(Role::Tab)
            .aria_selected(active)
            .cursor_pointer()
            .flex_shrink_0()
            .h(px(PILL.slot_height - 2. * PILL.padding_y))
            .gap(px(PILL.gap))
            .px(px(PILL.padding_x))
            .py(px(PILL.padding_y))
            .rounded(px(PILL.radius))
            .whitespace_nowrap()
            .text_color(rgb(style.foreground))
            .font_weight(FontWeight(style.weight as f32))
            .when_some(style.background, |d, c| d.bg(rgb(c)))
            .border_1()
            .border_color(
                style
                    .border
                    .map(rgb)
                    .map(Hsla::from)
                    .unwrap_or_else(transparent_black),
            )
            .when(!active, |tab| {
                tab.hover(move |d| {
                    d.text_color(rgb(hover.foreground))
                        .bg(rgb(hover.background.unwrap_or(ui.bg_elevated)))
                })
            })
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation()
            })
    }
    /// A selected rail or panel control keeps its host's wash on hover.
    pub(super) fn panel_toggle(
        &self,
        id: impl Into<ElementId>,
        active: bool,
        host: u32,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.action_frame(
            id,
            "",
            false,
            (!active).then(|| self.theme.hover_surface(host)),
            cx,
            Some(run),
        )
        .relative()
        .aria_toggled(active.into())
        .when(active, |d| d.bg(rgb(self.theme.active_surface(host))))
    }

    pub(super) fn tool_toggle(
        &self,
        id: impl Into<ElementId>,
        active: bool,
        host: u32,
        cx: &mut Cx,
        run: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let enabled = run.is_some();
        let button = self.action_frame(id, "", false, None, cx, run);
        if enabled {
            typeditor_theme::tokens::toggle_frame(
                button.tab_index(0),
                self.theme.mode(),
                host,
                active,
            )
        } else {
            button
        }
    }

    fn rail(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let model = self.session.sidebar.read(cx).model();
        let active = model.placement().visible.then_some(model.active());
        let palette = self.theme.mode().surfaces();
        let mut rail = col()
            .debug_selector(|| "activity-rail".into())
            .w(px(METRICS.activity_rail_width))
            .h_full()
            .flex_shrink_0()
            .items_center()
            .py(px(6.))
            .gap(px(6.));
        for (tab, key, glyph) in [
            (Some(SidebarTab::Files), K::SidebarFiles, "files"),
            (Some(SidebarTab::Search), K::SearchInFiles, "search"),
            (Some(SidebarTab::Outline), K::SidebarOutline, "outline"),
            (Some(SidebarTab::Packages), K::SidebarPackages, "packages"),
            (Some(SidebarTab::Symbols), K::SidebarSymbols, "symbols"),
            (None, K::DrawerProblems, "problems"),
            (None, K::DrawerBuildLog, "build-log"),
            (None, K::Settings, "settings"),
        ] {
            if key == K::DrawerProblems {
                rail = rail
                    .child(spacer())
                    .child(div().w(px(24.)).h(px(1.)).bg(rgb(ui.border_strong)));
            }
            let drawer = matches!(key, K::DrawerProblems | K::DrawerBuildLog);
            if drawer && self.session.project.is_none() {
                continue;
            }
            let selected = (active == tab && tab.is_some()) || self.drawer_tab_active(key);
            let mut hint = self.t(key);
            if let Some((_, shortcut)) = dialogs::SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key || (*k == K::InsertSymbol && key == K::SidebarSymbols))
            {
                hint.push_str(&format!("  {}", dialogs::keys(shortcut)));
            }
            rail = rail.child(
                self.panel_toggle(
                    ("tool", key as usize),
                    selected,
                    ui.bg_window,
                    cx,
                    move |s, w, cx| {
                        if let Some(tab) = tab {
                            let visible = s.session.sidebar.update(cx, |v, cx| {
                                v.update_model(cx, |m| m.rail(tab));
                                let visible = v.model().placement().visible;
                                if visible {
                                    v.focus_search(w, cx)
                                }
                                visible
                            });
                            if !visible {
                                s.focus_editor(w, cx)
                            }
                        } else {
                            s.command(key, w, cx)
                        }
                    },
                )
                .debug_selector(move || format!("left-tool-{glyph}"))
                .when(selected, |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("rail-indicator-{glyph}"))
                            .absolute()
                            .left(px(2.))
                            .top(px((RAIL_BUTTON_SIZE - 14.) / 2.))
                            .w(px(2.))
                            .h(px(14.))
                            .rounded(px(1.))
                            .bg(rgb(palette.blue)),
                    )
                })
                .icon_hint(hint)
                .aria_label(self.t(key))
                .size(px(RAIL_BUTTON_SIZE))
                .rounded(px(TAB_RADIUS))
                .px_0()
                .relative()
                .tab_index(0)
                .focus_visible(move |d| d.border_2().border_color(rgb(palette.blue)))
                .child(icon(glyph, 18., ui.text_secondary)),
            )
        }
        rail
    }
    fn source(&self, cx: &mut Cx) -> Div {
        col()
            .size_full()
            .child(surface::island(self.theme, self.source_content(cx)))
    }
    fn breadcrumb(&self, p: &Project, tab: &Tab, cx: &mut Cx) -> Div {
        let path = tab.path.strip_prefix(p.root()).unwrap_or(&tab.path);
        let separator = || icon("chevron-right", 12., self.ui().text_muted).flex_shrink_0();
        let mut trail = row()
            .gap_1()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(icon("folder", 12., self.theme.icon_fg()).flex_shrink_0())
            .child(div().min_w_0().truncate().child(name(p.root())));
        let relative = path.to_string_lossy();
        let mut parts = breadcrumb_segments(&relative);
        let filename = parts.next_back().unwrap_or_default();
        if let Some(parent) = parts.next() {
            trail = trail.child(separator());
            if parts.next().is_some() {
                let full_path = relative.to_string();
                trail = trail.child(
                    div()
                        .id("breadcrumb-ancestors")
                        .debug_selector(|| "breadcrumb-ancestors".into())
                        .flex_shrink_0()
                        .aria_label(full_path.clone())
                        .tooltip(move |w, cx| Tooltip::new(full_path.clone()).build(w, cx))
                        .child("…"),
                );
            } else {
                trail = trail.child(div().min_w_0().truncate().child(parent.to_owned()));
            }
        }
        // Keep the extension outside the shrinking stem, even when a heading
        // and the main-entry action compete for space in a narrow pane.
        let (stem, extension) = filename
            .rfind('.')
            .filter(|&i| i > 0 && filename[i..].eq_ignore_ascii_case(".typ"))
            .map_or((filename, ""), |i| filename.split_at(i));
        trail = trail
            .child(separator())
            .child(self.document_icon(&tab.path))
            .child(
                row()
                    .min_w_0()
                    .child(
                        div()
                            .debug_selector(|| "breadcrumb-stem".into())
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_middle()
                            .child(stem.to_owned()),
                    )
                    .when(!extension.is_empty(), |d| {
                        d.child(
                            div()
                                .debug_selector(|| "breadcrumb-extension".into())
                                .flex_shrink_0()
                                .child(extension.to_owned()),
                        )
                    }),
            );
        let offset = tab.view.read(cx).selection().head_utf8;
        // Even a published error can have an index with only a partial read set.
        let current = p.compiler.search_index(p.wanted).ok();
        if let Some(h) = current
            .iter()
            .chain(&p.last_search_index)
            .find_map(|index| index.heading_at_source(tab.id, offset))
        {
            trail = trail.child(separator()).child(
                div()
                    .debug_selector(|| "breadcrumb-heading".into())
                    .min_w_0()
                    .truncate()
                    .child(h.title.clone()),
            );
        }
        row()
            .h(px(METRICS.breadcrumb_height))
            .px(px(PANE_PADDING_X))
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(rgb(self.ui().text_muted))
            .child(trail)
            .when(project::is_typ(path) && path != p.main(), |row| {
                let entry = tab.path.clone();
                row.child(
                    self.action(
                        "pin-active-entry",
                        self.t(K::SetMainEntry),
                        false,
                        cx,
                        move |s, w, cx| s.intent(AppIntent::SetMainEntry(entry.clone()), w, cx),
                    )
                    .h(px(21.))
                    .flex_shrink_0()
                    .text_color(rgb(self.ui().text_secondary)),
                )
            })
    }
    fn source_content(&self, cx: &mut Cx) -> Div {
        let mut panel = col()
            .size_full()
            .overflow_hidden()
            .bg(rgb(self.ui().bg_editor));
        if self.layout.preset != LayoutPreset::Write || self.active_media().is_some() {
            panel = panel.child(self.tabs(cx));
            if let Some(media) = self.active_media() {
                return panel.child(self.media_body(media, cx));
            }
            if let (Some(p), Some(tab)) = (&self.session.project, self.active()) {
                panel = panel.child(self.breadcrumb(p, tab, cx));
            }
        }
        if self.active().is_some_and(|t| t.conflict) {
            panel = panel.child(
                row()
                    .gap_2()
                    .px_2()
                    .child(self.t(K::FileChanged))
                    .child(
                        self.action("reload", self.t(K::ReloadDisk), false, cx, |s, w, cx| {
                            if let Some(TabId::Text(id)) = s.session.active {
                                s.show(Modal::Unsaved(Some(id)), w, cx)
                            }
                        }),
                    )
                    .child(self.primary_action(
                        "copy-local",
                        self.t(K::SaveAs),
                        "save",
                        cx,
                        Self::save_copy,
                    )),
            )
        }
        if let Some(editor) = self.editor() {
            panel = panel.child(
                col()
                    .debug_selector(|| "editor-viewport".into())
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .child(editor)
                    .children(self.find_widget(cx)),
            )
        } else {
            panel = panel.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(self.button(K::QuickOpen, self.t(K::QuickOpen), true, cx)),
            )
        }
        panel
    }
    fn preview_pane(&self) -> Div {
        col()
            .flex_1()
            .size_full()
            .child(surface::island(self.theme, self.preview_content()))
    }
    fn preview_content(&self) -> Div {
        let pane = col()
            .debug_selector(|| "preview-pane".into())
            .flex_1()
            .size_full()
            .overflow_hidden()
            .bg(rgb(self.ui().bg_editor));
        #[cfg(feature = "desktop")]
        if let Some(view) = &self.session.canvas {
            return pane.child(view.clone());
        }
        pane.items_center()
            .justify_center()
            .child(self.t(K::PreviewUnavailable))
    }
    fn preview_slot(&self) -> Div {
        let slot = self.layout.grid.preview_slot;
        let gap = self.layout.grid.gap;
        let track = self.motion.preview_dock;
        let width = (slot - gap).max(0.);
        col()
            .debug_selector(|| "preview-slot".into())
            .h_full()
            .flex_shrink_0()
            .w(px(width))
            .overflow_hidden()
            .child(surface::interactive(
                col()
                    .w(px(width.max(METRICS.preview_min_width)))
                    .h_full()
                    .child(self.preview_pane()),
                track.effectively_open(),
            ))
    }
    fn panes(&self, cx: &mut Cx) -> Div {
        let panes = hbox()
            .debug_selector(|| "workspace-panes".into())
            .relative()
            .flex_1()
            .size_full()
            .px(px(self.layout.grid.gap))
            .gap(px(self.layout.grid.gap.min(self.layout.grid.preview_slot)))
            .overflow_hidden();
        let editor = |width: f32| {
            col()
                .w(px(width))
                .flex_shrink_0()
                .h_full()
                .overflow_hidden()
        };
        match self.layout.grid.panes {
            Center::Preview => panes.child(self.preview_pane()),
            Center::Editor => panes.child(self.source(cx)),
            Center::Switcher => panes.child(self.narrow_pane(cx)),
            Center::Write(width) => {
                let toggle = self
                    .button(
                        K::TogglePreview,
                        self.t(K::TogglePreview),
                        self.layout.temporary,
                        cx,
                    )
                    .absolute()
                    .top(px(12.))
                    .right(px(12.));
                let panes = if let Some(width) = width {
                    let slot = col().flex_1().min_w_0().h_full();
                    panes.child(
                        slot.debug_selector(|| "writing-island".into())
                            .child(surface::island(
                                self.theme,
                                col()
                                    .size_full()
                                    .relative()
                                    .items_center()
                                    .pt(px(WRITE_HEADER_HEIGHT))
                                    .child(editor(width).child(self.source_content(cx)))
                                    .child(toggle),
                            )),
                    )
                } else {
                    panes.pt(px(WRITE_HEADER_HEIGHT)).child(toggle)
                };
                if width.is_none() {
                    panes.child(self.preview_pane())
                } else {
                    panes.when(self.layout.grid.preview_slot > 0., |d| {
                        d.child(self.preview_slot())
                    })
                }
            }
            Center::Pair(split) => panes
                .child(editor(split.editor).child(self.source(cx)))
                .child(self.preview_slot()),
        }
    }
    fn narrow_pane(&self, cx: &mut Cx) -> Div {
        col()
            .size_full()
            .child(
                row().h(px(SWITCHER_HEIGHT)).justify_center().child(
                    self.track()
                        .child(self.action(
                            "narrow-editor",
                            self.t(K::Editor),
                            !self.layout.temporary,
                            cx,
                            |s, w, cx| {
                                s.layout.temporary = false;
                                s.focus_editor(w, cx);
                                cx.notify()
                            },
                        ))
                        .child(self.action(
                            "narrow-preview",
                            self.t(K::Preview),
                            self.layout.temporary,
                            cx,
                            Self::show_preview,
                        )),
                ),
            )
            .child(col().flex_1().child(if self.layout.temporary {
                self.preview_pane()
            } else {
                self.source(cx)
            }))
    }
    fn sidebar_split(&self, content: Div, layout: &PaneGrid) -> Div {
        let side_width = self.layout.grid.sidebar_width;
        let sidebar = self.session.sidebar.clone();
        let slide = self.motion.sidebar_float;
        hbox()
            .debug_selector(|| "workspace-body".into())
            .flex_1()
            .relative()
            .h_full()
            .when(layout.dock > 0., |d| {
                d.child(
                    col()
                        .debug_selector(|| "sidebar-dock".into())
                        .flex_shrink_0()
                        .h_full()
                        .w(px(layout.dock))
                        .relative()
                        .items_end()
                        .overflow_hidden()
                        .when(!layout.overlay, |slot| {
                            slot.child(surface::interactive(
                                div()
                                    .h_full()
                                    .flex_shrink_0()
                                    .w(px(side_width))
                                    .py(px(layout.inset))
                                    .child(sidebar.clone()),
                                self.motion.sidebar_dock.effectively_open(),
                            ))
                        }),
                )
            })
            .child(content)
            .when(layout.overlay, |d| {
                let dx = motion::offset(typeditor_theme::contracts::MotionKind::Panel, slide);
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(self.layout.grid.gap))
                        .w(px(side_width))
                        .overflow_hidden()
                        .child(surface::interactive(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px(-dx))
                                .w(px(side_width))
                                .opacity(slide.value())
                                .py(px(layout.inset))
                                .child(sidebar),
                            slide.effectively_open(),
                        )),
                )
            })
    }

    fn workspace(&self, cx: &mut Cx) -> Div {
        let split = self.layout.preset == LayoutPreset::Split;
        let layout = self.layout.grid;
        let dock = self.motion.drawer_dock;
        let h = layout.drawer_height;
        let center = col()
            .flex_1()
            .min_w_0()
            .relative()
            .h_full()
            .py(px(layout.inset))
            .child(self.panes(cx))
            .when(dock.mounted(), |d| {
                d.child(
                    col()
                        .flex_shrink_0()
                        .pl(px(self.layout.grid.gap))
                        .pr(px(self.layout.grid.gap))
                        .overflow_hidden()
                        .h(px(layout.drawer_slot))
                        .pt(px(self.layout.grid.gap))
                        .when(layout.drawer_overlay, |d| {
                            d.absolute().bottom_0().left_0().occlude()
                        })
                        .debug_selector(|| "drawer-dock".into())
                        .w_full()
                        .child(surface::interactive(
                            col()
                                .h(px(h))
                                .flex_shrink_0()
                                .w_full()
                                .child(surface::island(self.theme, self.drawer_body(cx))),
                            dock.effectively_open(),
                        )),
                )
            });
        let body = self.sidebar_split(center, &layout);
        let (width, height) = layout.workspace_size();
        hbox()
            .debug_selector(|| "workspace".into())
            .flex_shrink_0()
            .w(px(width))
            .h(px(height))
            .when(split, |d| d.child(self.rail(cx)))
            .child(body)
    }
}

impl Workbench {
    fn window_frame(&self, width: f32, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        col()
            .id("workbench")
            .capture_any_mouse_up(cx.listener(|s, e: &MouseUpEvent, w, cx| {
                if e.button == MouseButton::Left {
                    s.finish_resize(w, cx);
                }
            }))
            .on_action(cx.listener(Self::menu_command))
            .on_action(cx.listener(|s, _: &gpui_component::dialog::Cancel, w, cx| {
                if matches!(s.overlay.modal, Some(Modal::Settings | Modal::About)) {
                    s.dismiss(w, cx)
                } else {
                    cx.propagate()
                }
            }))
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .text_size(px(METRICS.ui_font_size))
            .line_height(px(METRICS.ui_line_height))
            .text_color(rgb(ui.text_primary))
            .bg(rgb(ui.bg_window))
            .child(self.title(width, cx))
    }
    fn browse_body(
        &self,
        root: Stateful<Div>,
        width: f32,
        w: &Window,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        if let Some(folder) = &self.session.folder {
            let layout = self.layout.grid;
            let dir = folder.root.clone();
            let content = if self.active_media().is_some() {
                self.source(cx)
            } else {
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(self.action(
                        "create-in-folder",
                        self.t(K::NewTypstProject),
                        false,
                        cx,
                        move |s, w, cx| s.show(Modal::Create(dir.clone()), w, cx),
                    ))
            };
            root.child(
                hbox()
                    .flex_1()
                    .child(self.rail(cx))
                    .child(self.sidebar_split(content, &layout)),
            )
        } else if self.active_media().is_some() {
            root.child(col().flex_1().p(px(ISLAND_GAP)).child(self.source(cx)))
        } else {
            root.child(self.welcome(width, w, cx))
        }
    }
    fn selection_pill(
        &self,
        anchor: &typeditor_editor::view::SelectionAnchor,
        w: &Window,
        cx: &mut Cx,
    ) -> AnyElement {
        let track = self.motion.selection_pill;
        let identity = motion::SelectionKey::from(anchor);
        let guarded = move |action: fn(&mut Self, &mut Window, &mut Cx)| {
            move |s: &mut Self, w: &mut Window, cx: &mut Cx| {
                if s.selection_key(cx) == Some(identity)
                    && s.motion.dismissed_selection != Some(identity)
                {
                    action(s, w, cx);
                }
            }
        };
        let mut add = surface::ToolbarAction::new(
            "add-to-chat",
            "assistant",
            self.t(K::AddToChat),
            guarded(Self::add_to_chat),
        );
        add.shortcut = Some(dialogs::keys("Ctrl+L"));
        let mut preview = surface::ToolbarAction::new(
            "selection-preview",
            "preview",
            self.t(K::JumpToPreview),
            guarded(Self::jump_to_preview),
        );
        preview.shortcut = Some(dialogs::keys("F4"));
        self.floating_toolbar(
            "selection-pill",
            surface::AnchorArea {
                first: anchor.first_row,
                last: anchor.last_row,
                bounds: anchor.text_bounds,
            },
            track,
            vec![add, preview],
            w,
            cx,
        )
    }
    fn overlays(&self, mut root: Stateful<Div>, w: &mut Window, cx: &mut Cx) -> Stateful<Div> {
        if let Some(anchor) = &self.motion.selection_anchor {
            root = root.child(self.selection_pill(anchor, w, cx));
        }
        if self.selection_key(cx).is_some() && self.motion.dismissed_selection.is_none() {
            // Editor projection is committed during layout, after shell render.
            let weak = cx.weak_entity();
            root = root.child(
                canvas(
                    |_, _, _| (),
                    move |_, _, w, cx| {
                        w.defer(cx, move |w, cx| {
                            let _ = weak.update(cx, |s, cx| {
                                let next = s.selection_anchor(w, cx);
                                let shown = s
                                    .motion
                                    .selection_pill
                                    .effectively_open()
                                    .then_some(s.motion.selection_anchor.as_ref())
                                    .flatten();
                                if next.as_ref() != shown {
                                    cx.notify();
                                }
                            });
                        });
                    },
                )
                .absolute()
                .size_0(),
            );
        }
        let anchored = self.motion.selection_pill.mounted()
            || self.motion.selection.track.mounted()
            || self.motion.comment.track.mounted();
        if !anchored && (self.motion.loading.value() > 0. || self.session.loading) {
            root = root.child(
                surface::popover(
                    self.theme,
                    self.motion.loading,
                    surface::PopoverOrigin::AnchoredTop(METRICS.title_bar_height),
                )
                .right(px(14.))
                .max_w((w.viewport_size().width - px(28.)).max(px(0.)))
                .border_color(rgb(self.theme.action_border()))
                .p_2()
                .child(self.t(K::Indexing)),
            )
        }
        if let Some(modal) = self
            .overlay
            .modal
            .as_ref()
            .or(self.motion.exiting_modal.as_ref())
        {
            root = root.child(surface::interactive(
                self.dialog(modal, w, cx),
                self.overlay.modal.is_some(),
            ))
        }
        if !anchored && let Some(key) = self.motion.notice_key {
            root = root.child(surface::interactive(
                surface::popover(
                    self.theme,
                    self.motion.notice,
                    surface::PopoverOrigin::AnchoredBottom(34.),
                )
                .flex_row()
                .items_center()
                .right(px(12.))
                .max_w((w.viewport_size().width - px(24.)).max(px(0.)))
                .border_color(rgb(self.theme.action_border()))
                .p_2()
                .gap_2()
                .child(div().min_w_0().child(self.t(key)))
                .child(self.icon_button(
                    "dismiss-notice",
                    "x",
                    self.t(K::Close),
                    false,
                    cx,
                    |s, _, cx| {
                        s.overlay.notice = None;
                        cx.notify()
                    },
                )),
                self.overlay.notice.is_some(),
            ))
        }
        if let Some(menu) = &self.overlay.menu {
            root = root.child(menu.render(self.theme, self.motion.menu, w, cx));
        } else if let Some(menu) = &self.motion.exiting_menu {
            root = root.child(menu.render(None, self.motion.menu, self.theme, w, cx));
        }
        root
    }
}
impl Render for Workbench {
    fn render(&mut self, w: &mut Window, cx: &mut Cx) -> impl IntoElement {
        self.layout.window_active = w.is_window_active();
        self.schedule_activity(w, cx);
        if (self.assistant.open || matches!(self.overlay.modal, Some(Modal::Settings)))
            && self.settings.needs_harness_detection()
        {
            self.detect_harnesses(false, w, cx);
        }
        let size = w.viewport_size();
        self.layout.scale_factor = w.scale_factor();
        let width = f32::from(size.width);
        self.sync_chat(w, cx);
        self.solve_grid(w, cx);
        self.refresh_tabs(w, cx);
        self.sync_search(w, cx);
        let pane_grid::PaneGrid {
            assistant_docked: dock_assistant,
            assistant_slot,
            assistant_width,
            ..
        } = self.layout.grid;
        let hud_start = self.motion.hud.mounted().then(Instant::now);
        let mounted = self.motion.assistant_dock.mounted();
        let mut root = self.window_frame(width, cx);
        if let Some(p) = &self.session.project {
            if p.missing {
                root = root.child(
                    row()
                        .px(px(PANE_PADDING_X))
                        .gap_2()
                        .h(px(28.))
                        .flex_shrink_0()
                        .child(self.t(K::MissingEntry))
                        .child(self.button(K::SwitchMainEntry, self.t(K::ReselectEntry), true, cx)),
                )
            }
            root = root.child(
                hbox()
                    .w_full()
                    .flex_1()
                    .relative()
                    .child(self.workspace(cx))
                    .when(dock_assistant && mounted, |d| {
                        d.child(self.assistant_slot(assistant_width, assistant_slot, cx))
                    })
                    .children(self.handles(cx)),
            );
            root = root.children(self.status(width, cx));
        } else {
            root = self.browse_body(root, width, w, cx);
        }
        if mounted && !dock_assistant {
            root = root.child(
                div()
                    .absolute()
                    .right_0()
                    .top(px(METRICS.title_bar_height))
                    .bottom(px(METRICS.status_bar_height))
                    .child(self.assistant_slot(assistant_width, assistant_slot, cx)),
            );
        }
        if let Some(start) = hud_start.filter(|_| self.session.project.is_some()) {
            root = root.child(surface::interactive(
                self.performance(w, start, cx),
                self.motion.hud.effectively_open(),
            ));
        }
        if self.assistant.open {
            root = root.children(self.review_overlays(w, cx));
        }
        self.overlays(root, w, cx)
    }
}
