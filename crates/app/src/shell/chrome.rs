use super::*;
use typeditor_sidebar::panels::{Placement, SidebarModel};
use typeditor_theme::tokens::ISLAND_GAP;

use resize::{Axis, ResizableEdge};

/// The dock reserves exactly its animated slot. While unpinning, the old
/// slot shrinks underneath the single floating instance of the sidebar.
struct WorkspaceLayout {
    dock: f32,
    overlay: bool,
    offset: f32,
    inset: f32,
}
impl WorkspaceLayout {
    fn new(layout: LayoutPreset, placement: Placement, progress: f32, floating: f32) -> Self {
        let split = layout == LayoutPreset::Split;
        let dock = if progress > 0.001 { progress } else { 0. };
        let progress = (dock / placement.width).min(1.);
        Self {
            dock,
            overlay: floating > 0.001,
            offset: dock
                + if split {
                    METRICS.activity_rail_width
                } else {
                    0.
                },
            inset: ISLAND_GAP * (1. - progress),
        }
    }
}

pub(super) fn icon(id: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(format!("icons/{id}.svg"))
        .size(px(size))
        .text_color(rgb(color))
}

pub(super) fn split_width(available: f32, fraction: f32) -> f32 {
    (available * fraction).round().clamp(
        METRICS.editor_min_width,
        (available - METRICS.preview_min_width).max(METRICS.editor_min_width),
    )
}

pub(super) fn breadcrumb_segments(path: &str) -> impl Iterator<Item = &str> {
    path.split(['/', '\\']).filter(|s| !s.is_empty())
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
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let ui = self.ui();
        let hover = self.theme.toolbar_hover_bg();
        row()
            .id(id)
            .role(Role::Button)
            .aria_label(label.into())
            .flex_shrink_0()
            .justify_center()
            .cursor_pointer()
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
            .when(!active, |button| {
                button.hover(move |d| d.bg(rgb(hover)).text_color(rgb(ui.text_primary)))
            })
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation()
            })
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                callback(s, w, cx)
            }))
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
        self.action_frame(id, label.clone(), active, cx, callback)
            .when(!label.is_empty(), |d| d.child(label))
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
        let button = self.action_frame(id, label.clone(), active, cx, callback);
        icon_caption(button, glyph, label, self.ui().text_primary)
    }

    pub(super) fn primary_action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        glyph: &'static str,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let label = label.into();
        let button = self.action_frame(id, label.clone(), true, cx, callback);
        icon_caption(
            button,
            glyph,
            label,
            theme.mode().surfaces().primary_button_fg,
        )
        .text_color(rgb(theme.mode().surfaces().primary_button_fg))
        .bg(rgb(theme.primary_button_bg(false)))
        .hover(move |d| d.bg(rgb(theme.primary_button_bg(true))))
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
            .bg(rgb(self.ui().bg_canvas))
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
            .when_some(style.border, |d, c| d.border_1().border_color(rgb(c)))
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
    fn rail(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let model = self.session.sidebar.read(cx).model();
        let active = model.placement().visible.then_some(model.active());
        let mut rail = col()
            .debug_selector(|| "activity-rail".into())
            .w(px(METRICS.activity_rail_width))
            .h_full()
            .flex_shrink_0()
            .px(px(5.))
            .py(px(6.))
            .gap(px(10.));
        for (tab, key, glyph) in [
            (Some(SidebarTab::Files), K::SidebarFiles, "files"),
            (Some(SidebarTab::Outline), K::SidebarOutline, "outline"),
            (Some(SidebarTab::Packages), K::SidebarPackages, "packages"),
            (Some(SidebarTab::Symbols), K::SidebarSymbols, "symbols"),
            (None, K::Settings, "settings"),
        ] {
            if tab.is_none() {
                rail = rail.child(spacer())
            }
            let selected = active == tab && tab.is_some();
            let mut hint = self.t(key);
            if let Some((_, shortcut)) = dialogs::SHORTCUTS
                .iter()
                .find(|(k, _)| *k == key || (*k == K::InsertSymbol && key == K::SidebarSymbols))
            {
                hint.push_str(&format!("  {}", dialogs::keys(shortcut)));
            }
            rail = rail.child(
                self.action(("tool", key as usize), "", selected, cx, move |s, w, cx| {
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
                        s.command(K::Settings, w, cx)
                    }
                })
                .aria_label(self.t(key))
                .size(px(typeditor_theme::tokens::RAIL_BUTTON_SIZE))
                .rounded(px(TAB_RADIUS))
                .px_0()
                .relative()
                .child(icon(
                    glyph,
                    20.,
                    if selected {
                        ui.text_primary
                    } else {
                        ui.text_secondary
                    },
                ))
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
            )
        }
        rail
    }
    fn right_rail(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        #[cfg(feature = "desktop")]
        let thumbs = self
            .session
            .canvas
            .as_ref()
            .is_some_and(|v| v.read(cx).thumbnails());
        #[cfg(not(feature = "desktop"))]
        let thumbs = false;
        let mut rail = col()
            .debug_selector(|| "right-rail".into())
            .w(px(METRICS.activity_rail_width))
            .flex_shrink_0()
            .h_full()
            .px(px(5.))
            .py(px(6.))
            .gap(px(10.));
        use title::MenuCommand::{Assistant, Run};
        for (command, glyph, on) in [
            (Run(K::Thumbnails), "thumbnails", thumbs),
            (Assistant, "assistant", self.assistant.open),
            (
                Run(K::DrawerProblems),
                "problems",
                self.session.drawer.open && self.session.drawer.tab == K::DrawerProblems,
            ),
            (
                Run(K::DrawerBuildLog),
                "build-log",
                self.session.drawer.open && self.session.drawer.tab == K::DrawerBuildLog,
            ),
        ] {
            if command == Run(K::DrawerProblems) {
                rail = rail.child(spacer())
            }
            let hint = match command {
                Assistant => self.settings.label(settings::Label::Assistant),
                Run(k) => self.t(k),
            };
            rail = rail.child(
                self.action(
                    SharedString::from(format!("right-tool-{glyph}")),
                    "",
                    on,
                    cx,
                    move |s, w, cx| match command {
                        Run(K::Thumbnails) => {
                            s.show_preview(w, cx);
                            #[cfg(feature = "desktop")]
                            if let Some(view) = &s.session.canvas {
                                view.update(cx, |v, cx| {
                                    v.set_thumbnails(!thumbs);
                                    cx.notify()
                                })
                            }
                        }
                        Assistant => s.menu_command(&Assistant, w, cx),
                        Run(key) => s.command(if on { K::CloseDrawer } else { key }, w, cx),
                    },
                )
                .debug_selector(move || format!("right-tool-{glyph}"))
                .size(px(typeditor_theme::tokens::RAIL_BUTTON_SIZE))
                .rounded(px(TAB_RADIUS))
                .px_0()
                .aria_label(hint.clone())
                .child(icon(
                    glyph,
                    20.,
                    if on { ui.text_primary } else { ui.text_muted },
                ))
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
            );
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
        for part in breadcrumb_segments(&path.to_string_lossy()) {
            trail = trail
                .child(separator())
                .child(div().min_w_0().truncate().child(part.to_owned()));
        }
        if let Ok(index) = p.compiler.search_index(p.wanted)
            && let Some(h) =
                index.heading_at_source(tab.id, tab.view.read(cx).selection().head_utf8)
        {
            trail = trail
                .child(separator())
                .child(div().truncate().child(h.title.clone()));
        }
        row()
            .h(px(METRICS.breadcrumb_height))
            .px_3()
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
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .child(editor),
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
            .bg(rgb(self.ui().bg_canvas));
        #[cfg(feature = "desktop")]
        if let Some(view) = &self.session.canvas {
            return pane.child(view.clone());
        }
        pane.items_center()
            .justify_center()
            .child(self.t(K::PreviewUnavailable))
    }
    fn panes(&self, width: f32, layout: &WorkspaceLayout, cx: &mut Cx) -> Div {
        let gap = ISLAND_GAP;
        let inset = layout.inset;
        let panes = hbox()
            .debug_selector(|| "workspace-panes".into())
            .relative()
            .flex_1()
            .size_full()
            .py(px(typeditor_theme::tokens::FRAME_INSET_Y))
            .overflow_hidden();
        if self.layout.preset == LayoutPreset::Review {
            return panes.px(px(gap)).child(self.preview_pane());
        }
        if self.layout.preset == LayoutPreset::Write {
            return self.writing_panes(panes, width, cx);
        }
        if !self.layout.preview_visible {
            return panes.pl(px(inset)).pr(px(gap)).child(self.source(cx));
        }
        if width < METRICS.single_pane_below {
            return panes.pl(px(inset)).pr(px(gap)).child(self.narrow_pane(cx));
        }
        let x = split_width(width, self.layout.fraction);
        panes
            .child(
                col()
                    .w(px(x))
                    .pl(px(inset))
                    .pr(px(gap / 2.))
                    .flex_shrink_0()
                    .h_full()
                    .overflow_hidden()
                    .child(self.source(cx)),
            )
            .child(
                col()
                    .flex_1()
                    .h_full()
                    .pl(px(gap / 2.))
                    .pr(px(gap))
                    .child(self.preview_pane()),
            )
            .child(
                ResizableEdge::new(
                    "split-resize",
                    Axis::X,
                    METRICS.editor_min_width,
                    width - METRICS.preview_min_width,
                )
                .reset(width * METRICS.editor_fraction)
                .handle(self.theme, x, cx, move |s, x, _| {
                    s.layout.fraction = x / width
                })
                .left(px(x - 4.))
                .top_0(),
            )
    }
    fn writing_panes(&self, mut panes: Div, width: f32, cx: &mut Cx) -> Div {
        let gap = ISLAND_GAP;
        panes = panes.px(px(gap)).gap(px(gap)).justify_center().pt(px(48.));
        if !self.layout.temporary || width >= METRICS.single_pane_below {
            panes = panes.child(
                col()
                    .h_full()
                    .w(px((self
                        .settings
                        .editor_theme()
                        .metrics()
                        .editor_font_size
                        * 48.
                        + 110.)
                        .min(if self.layout.temporary {
                            width * 0.55
                        } else {
                            width
                        })))
                    .child(self.source(cx)),
            )
        }
        if self.layout.temporary {
            panes = panes.child(self.preview_pane())
        }
        panes.child(
            self.button(
                K::TogglePreview,
                self.t(K::TogglePreview),
                self.layout.temporary,
                cx,
            )
            .absolute()
            .top(px(12.))
            .right(px(12.)),
        )
    }
    fn narrow_pane(&self, cx: &mut Cx) -> Div {
        col()
            .size_full()
            .child(
                row().h(px(36.)).justify_center().child(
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
    fn sidebar_split(&self, content: Div, layout: &WorkspaceLayout, cx: &mut Cx) -> Div {
        let placement = self.session.sidebar.read(cx).model().placement();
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
                                sidebar.clone(),
                                self.motion.sidebar_dock.effectively_open(),
                            ))
                            .when(
                                self.motion.sidebar_dock.effectively_open(),
                                |slot| {
                                    slot.child(
                                        ResizableEdge::new(
                                            "sidebar-width",
                                            Axis::X,
                                            SidebarModel::MIN_WIDTH,
                                            SidebarModel::MAX_WIDTH,
                                        )
                                        .dock(resize::Dock::Sidebar)
                                        .handle(self.theme, layout.dock, cx, |s, value, cx| {
                                            s.session.sidebar.update(cx, |side, cx| {
                                                side.update_model(cx, |m| m.resize(value))
                                            });
                                        })
                                        .right_0()
                                        .top_0(),
                                    )
                                },
                            )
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
                        .left_0()
                        .w(px(placement.width))
                        .overflow_hidden()
                        .child(surface::interactive(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px(-dx))
                                .w(px(placement.width))
                                .opacity(slide.value())
                                .child(sidebar),
                            slide.effectively_open(),
                        )),
                )
            })
    }

    fn sidebar_layout(&self, preset: LayoutPreset, cx: &Cx) -> WorkspaceLayout {
        WorkspaceLayout::new(
            preset,
            self.session.sidebar.read(cx).model().placement(),
            self.motion.sidebar_dock.value(),
            self.motion.sidebar_float.value(),
        )
    }

    pub(super) fn drawer_height(&self, height: f32) -> f32 {
        self.session.drawer.height.min(
            (height - METRICS.title_bar_height - METRICS.status_bar_height).max(0.)
                * METRICS.drawer_max_fraction,
        )
    }
    pub(super) fn assistant_width(&self, width: f32) -> f32 {
        self.settings
            .assistant_width
            .min((width - METRICS.activity_rail_width).max(0.))
    }
    fn workspace(&self, width: f32, height: f32, cx: &mut Cx) -> Div {
        let split = self.layout.preset == LayoutPreset::Split;
        let layout = self.sidebar_layout(self.layout.preset, cx);
        let dock = self.motion.drawer_dock;
        let h = self.drawer_height(height);
        let center = col()
            .flex_1()
            .min_w_0()
            .relative()
            .h_full()
            .child(self.panes(width - layout.offset, &layout, cx))
            .when(dock.mounted(), |d| {
                d.child(
                    col()
                        .flex_shrink_0()
                        .pl(px(layout.inset))
                        .pr(px(ISLAND_GAP))
                        .overflow_hidden()
                        .h(px(dock.value()))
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
                .when(dock.effectively_open(), |d| {
                    d.child(
                        ResizableEdge::new(
                            "drawer-resize",
                            Axis::Y,
                            120.,
                            (height - METRICS.title_bar_height - METRICS.status_bar_height)
                                * METRICS.drawer_max_fraction,
                        )
                        .reversed()
                        .dock(resize::Dock::Drawer)
                        .handle(self.theme, dock.value() - ISLAND_GAP, cx, |s, value, _| {
                            s.session.drawer.height = value
                        })
                        .bottom(px(dock.value() - 4.)),
                    )
                })
            });
        let body = self.sidebar_split(center, &layout, cx);
        hbox()
            .debug_selector(|| "workspace".into())
            .flex_1()
            .h_full()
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
                if matches!(s.overlay.modal, Some(Modal::Settings)) {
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
    fn browse_body(&self, root: Stateful<Div>, width: f32, cx: &mut Cx) -> Stateful<Div> {
        if let Some(folder) = &self.session.folder {
            let layout = self.sidebar_layout(LayoutPreset::Split, cx);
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
                    .child(self.sidebar_split(content, &layout, cx)),
            )
        } else if self.active_media().is_some() {
            root.child(col().flex_1().p(px(ISLAND_GAP)).child(self.source(cx)))
        } else {
            root.child(self.welcome(width, cx))
        }
    }
    fn overlays(&self, mut root: Stateful<Div>, w: &mut Window, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        if self.motion.loading.value() > 0. || self.session.loading {
            root = root.child(
                surface::popover(
                    self.theme,
                    self.motion.loading,
                    surface::PopoverOrigin::AnchoredTop(METRICS.title_bar_height),
                )
                .right(px(14.))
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
        if let Some(key) = self.motion.notice_key {
            root = root.child(surface::interactive(
                surface::popover(
                    self.theme,
                    self.motion.notice,
                    surface::PopoverOrigin::AnchoredBottom(34.),
                )
                .flex_row()
                .items_center()
                .right(px(12.))
                .p_2()
                .gap_2()
                .child(self.t(key))
                .child(
                    self.action("dismiss-notice", "", false, cx, |s, _, cx| {
                        s.overlay.notice = None;
                        cx.notify()
                    })
                    .rounded(px(ROW_RADIUS))
                    .child(icon("x", 14., ui.text_secondary)),
                ),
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
        let size = w.viewport_size();
        self.layout.scale_factor = w.scale_factor();
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        let dock_assistant = self.session.project.is_some() && width >= 1090.;
        let assistant_width = self.assistant_width(width);
        let available = width
            - if self.layout.preset == LayoutPreset::Split {
                METRICS.activity_rail_width
            } else {
                0.
            };
        let workspace_width = available
            - if dock_assistant && self.assistant.open {
                assistant_width
            } else {
                0.
            };
        if self.layout.fit != workspace_width {
            self.layout.fit = workspace_width;
            self.session.sidebar.update(cx, |s, cx| {
                s.update_model(cx, |m| m.fit(workspace_width - METRICS.single_pane_below))
            });
        }
        self.sync_motion(w, cx);
        let hud_start = self.motion.hud.mounted().then(Instant::now);
        let assistant_slot = self.motion.assistant_dock.value();
        let mounted = self.motion.assistant_dock.mounted();
        let workspace_width = available
            - if dock_assistant && mounted {
                assistant_slot
            } else {
                0.
            };
        let mut root = self.window_frame(width, cx);
        if let Some(p) = &self.session.project {
            if p.missing {
                root = root.child(
                    row()
                        .px_3()
                        .gap_2()
                        .child(self.t(K::MissingEntry))
                        .child(self.button(K::SwitchMainEntry, self.t(K::ReselectEntry), true, cx)),
                )
            }
            root = root.child(
                hbox()
                    .w_full()
                    .flex_1()
                    .child(self.workspace(workspace_width, height, cx))
                    .when(dock_assistant && mounted, |d| {
                        d.child(self.assistant_slot(assistant_width, assistant_slot, cx))
                    })
                    .when(self.layout.preset == LayoutPreset::Split, |d| {
                        d.child(self.right_rail(cx))
                    }),
            );
            if self.layout.preset != LayoutPreset::Write {
                root = root.child(self.status(width, cx))
            }
        } else {
            root = self.browse_body(root, width, cx);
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
        self.overlays(root, w, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{LayoutPreset, SidebarModel, WorkspaceLayout};

    #[test]
    fn only_visible_pinned_sidebar_reserves_the_editor_and_preview_width() {
        let mut sidebar = SidebarModel::default();
        let layout = |s: &SidebarModel| {
            let p = s.placement();
            WorkspaceLayout::new(
                LayoutPreset::Split,
                p,
                p.occupied_width(),
                if p.visible && !p.pinned { 1. } else { 0. },
            )
        };
        let docked = layout(&sidebar);
        assert_eq!(
            (docked.dock, docked.offset, docked.overlay),
            (240., 280., false)
        );
        sidebar.resize(336.);
        assert_eq!(layout(&sidebar).offset, 376.);
        sidebar.toggle();
        assert_eq!(layout(&sidebar).offset, 40.);
        assert!(!layout(&sidebar).overlay);
        sidebar.toggle();
        sidebar.set_pinned(false);
        let overlay = layout(&sidebar);
        assert_eq!(
            (overlay.dock, overlay.offset, overlay.overlay),
            (0., 40., true)
        );
        for mode in [LayoutPreset::Review, LayoutPreset::Write] {
            let layout = WorkspaceLayout::new(mode, sidebar.placement(), 0., 0.);
            assert_eq!(
                (layout.dock, layout.offset, layout.overlay),
                (0., 0., false)
            );
        }
        sidebar.set_pinned(true);
        sidebar.fit(160.);
        assert_eq!(layout(&sidebar).offset, 40.);
        sidebar.toggle();
        assert!(layout(&sidebar).overlay);
        sidebar.fit(400.);
        assert_eq!(layout(&sidebar).offset, 376.);
        assert!(!layout(&sidebar).overlay);
    }
}
