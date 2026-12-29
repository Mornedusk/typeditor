use super::*;
use typeditor_sidebar::panels::Placement;
use typeditor_theme::tokens::WORKSPACE_GAP;

struct SplitDrag;
struct DrawerDrag;

/// Only the dock participates in the flex row. Its outside margin is already
/// included in its width, so adjacent panes need no second leading gutter.
struct WorkspaceLayout {
    dock: f32,
    overlay: bool,
    offset: f32,
}

impl WorkspaceLayout {
    fn new(layout: LayoutPreset, placement: Placement) -> Self {
        let split = layout == LayoutPreset::Split;
        let dock = if split {
            placement.occupied_width()
        } else {
            0.
        };
        Self {
            dock,
            overlay: split && placement.visible && !placement.pinned,
            offset: if split {
                METRICS.activity_rail_width + dock
            } else {
                0.
            },
        }
    }
}

fn icon(id: &'static str, size: f32, color: u32) -> Svg {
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

impl Workbench {
    pub(super) fn action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let ui = self.ui();
        let label = label.into();
        row()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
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
                button.hover(move |d| d.bg(rgb(ui.bg_elevated)).text_color(rgb(ui.text_primary)))
            })
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation()
            })
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                callback(s, w, cx)
            }))
            .child(label)
    }
    pub(super) fn primary_action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        glyph: &'static str,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let ui = self.ui();
        self.action(id, label, true, cx, callback)
            .gap_1()
            .bg(rgb(ui.primary_surface(false)))
            .hover(move |d| d.bg(rgb(ui.primary_surface(true))))
            .child(icon(glyph, 16., ui.accent_fg))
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
        self.action(id, label, false, cx, command)
            .gap_1()
            .child(icon(glyph, 16., self.ui().text_secondary))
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
        let style = ui.pill(active, false);
        let hover = ui.pill(active, true);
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
            .when_some(style.shadow, |d, shadow| {
                d.shadow(vec![BoxShadow {
                    offset: point(px(0.), px(shadow.offset_y)),
                    blur_radius: px(shadow.blur),
                    spread_radius: px(0.),
                    color: hsla(0., 0., 0., shadow.opacity),
                    inset: false,
                }])
            })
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
    fn title(&self, width: f32, cx: &mut Cx) -> TitleBar {
        let ui = self.ui();
        let mut bar =
            row()
                .w_full()
                .min_w_0()
                .gap_2()
                .pr(px(10.))
                .child(icon("mark", 23., ui.accent_fg));
        if let Some(p) = &self.project {
            if width > 740. {
                let file = self
                    .active()
                    .map(|t| name(&t.path))
                    .unwrap_or_else(|| name(p.main()));
                bar = bar.child(
                    div()
                        .max_w(px((width - 665.).clamp(80., 440.)))
                        .truncate()
                        .child(format!("{}  /  {file}", name(p.root()))),
                )
            }
            if width > 650. {
                let hint = self.t(K::SwitchMainEntry);
                bar = bar.child(
                    self.button(K::SwitchMainEntry, name(p.main()), true, cx)
                        .max_w(px(160.))
                        .h(px(24.))
                        .gap_1()
                        .truncate()
                        .child(icon("pin", 14., ui.accent_fg))
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
                )
            }
            bar = bar.child(spacer()).child(
                self.track().children(
                    [
                        (
                            K::LayoutSplit,
                            K::TooltipSplit,
                            LayoutPreset::Split,
                            "split",
                        ),
                        (
                            K::LayoutWrite,
                            K::TooltipWrite,
                            LayoutPreset::Write,
                            "write",
                        ),
                        (
                            K::LayoutReview,
                            K::TooltipReview,
                            LayoutPreset::Review,
                            "review",
                        ),
                    ]
                    .into_iter()
                    .map(|(key, tip, layout, shape)| {
                        let active = layout == self.layout;
                        let tooltip = self.t(tip);
                        self.pill(("layout", key as usize), active)
                            .aria_label(self.t(key))
                            .child(icon(
                                shape,
                                16.,
                                if active {
                                    ui.accent_fg
                                } else {
                                    ui.text_secondary
                                },
                            ))
                            .when(width > 645., |d| d.child(self.t(key)))
                            .tooltip(move |w, cx| Tooltip::new(tooltip.clone()).build(w, cx))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                cx.stop_propagation();
                                s.layout(layout, w, cx)
                            }))
                    }),
                ),
            )
        } else {
            bar = bar.child(self.t(K::AppName)).child(spacer())
        }
        TitleBar::new()
            .h(px(METRICS.title_bar_height))
            .on_close_window(cx.listener(|s, _, w, cx| {
                if s.can_close(w, cx) {
                    w.remove_window()
                }
            }))
            .child(bar)
    }

    fn rail(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let model = self.sidebar.read(cx).model();
        let active = model.placement().visible.then_some(model.active());
        let mut rail = col()
            .w(px(METRICS.activity_rail_width))
            .h_full()
            .flex_shrink_0()
            .p(px(4.))
            .gap(px(4.))
            .rounded(px(POPOVER_RADIUS));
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
                        let visible = s.sidebar.update(cx, |v, cx| {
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
                .size(px(36.))
                .px_0()
                .relative()
                .child(icon(
                    glyph,
                    20.,
                    if selected {
                        ui.accent_fg
                    } else {
                        ui.text_secondary
                    },
                ))
                .when(selected, |d| {
                    d.child(div().absolute().bottom(px(2.)).right(px(2.)).child(icon(
                        "check",
                        10.,
                        ui.accent_fg,
                    )))
                })
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
            )
        }
        rail
    }
    fn welcome(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let content = col()
            .gap_3()
            .w(px(530.))
            .max_w_full()
            .px_4()
            .child(icon("mark", 54., ui.accent_brand))
            .child(
                div()
                    .text_size(px(27.))
                    .line_height(px(38.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.t(K::Welcome)),
            )
            .child(
                row()
                    .gap_2()
                    .child(
                        self.button(K::OpenFolder, self.t(K::OpenFolder), true, cx)
                            .h(px(36.))
                            .gap_2(),
                    )
                    .child(self.button(K::OpenFile, self.t(K::OpenFile), false, cx)),
            )
            .child(self.section(K::NewFromTemplate))
            .child(
                row().flex_wrap().gap_2().children(
                    [K::AcademicPaper, K::Book3000, K::Resume, K::Slides]
                        .into_iter()
                        .map(|k| {
                            self.button(k, self.t(k), false, cx)
                                .h(px(44.))
                                .bg(rgb(ui.bg_sidebar))
                                .border_1()
                                .border_color(rgb(ui.border_subtle))
                        }),
                ),
            )
            .when(!self.settings.recent.is_empty(), |d| {
                d.child(self.section(K::RecentProjects))
            })
            .children(self.settings.recent.iter().enumerate().map(|(i, path)| {
                let path = path.clone();
                let label = path.display().to_string();
                row()
                    .gap_1()
                    .child(
                        self.action(("recent", i), label, false, cx, move |s, w, cx| {
                            s.open(path.clone(), w, cx)
                        })
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .justify_start(),
                    )
                    .child(
                        self.action(("remove", i), "×", false, cx, move |s, _, cx| {
                            if i < s.settings.recent.len() {
                                s.settings.recent.remove(i);
                                s.settings.persist(cx);
                                cx.notify()
                            }
                        })
                        .rounded(px(ROW_RADIUS))
                        .aria_label(self.t(K::RemoveRecent)),
                    )
            }));
        row()
            .relative()
            .flex_1()
            .min_h_0()
            .bg(rgb(ui.bg_editor))
            .child(
                div().id("welcome").size_full().overflow_y_scroll().child(
                    col()
                        .w_full()
                        .min_h_full()
                        .items_center()
                        .justify_center()
                        .py_6()
                        .child(content),
                ),
            )
            .child(
                self.button(K::Settings, self.t(K::Settings), false, cx)
                    .absolute()
                    .bottom(px(8.))
                    .left(px(8.))
                    .gap_1()
                    .child(icon("settings", 18., ui.text_secondary)),
            )
    }
    fn tabs(&self, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        row()
            .id("tabs")
            .w_full()
            .h(px(PILL.slot_height))
            .flex_shrink_0()
            .gap(px(PILL.gap))
            .px(px(PILL.padding_x))
            .bg(rgb(ui.bg_sidebar))
            .overflow_x_scroll()
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let id = t.id;
                let active = self.active == Some(id);
                let dirty = t.dirty(cx);
                let hint = t.path.display().to_string();
                let label = if dirty {
                    format!("{} · {}", name(&t.path), self.t(K::Unsaved))
                } else {
                    name(&t.path)
                };
                let glyph = if t
                    .path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("typ"))
                {
                    "file-typst"
                } else {
                    "document"
                };
                self.pill(("file", i), active)
                    .aria_label(label)
                    .py_0()
                    .pr(px(if active { 1. } else { 2. }))
                    .when(active, |tab| {
                        tab.bg(rgb(ui.active_file_surface()))
                            .border_color(rgb(ui.control_border()))
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.activate(id, w, cx)))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .child(
                        div()
                            .size(px(4.))
                            .rounded(px(2.))
                            .when(active, |d| d.bg(rgb(ui.accent_fg))),
                    )
                    .child(icon(
                        glyph,
                        16.,
                        if active { ui.accent_fg } else { ui.text_muted },
                    ))
                    .child(div().truncate().max_w(px(160.)).child(name(&t.path)))
                    .child(
                        self.action(
                            ("close-tab", i),
                            if dirty { "●" } else { "×" },
                            false,
                            cx,
                            move |s, w, cx| s.close_tab(id, false, w, cx),
                        )
                        .size(px(24.))
                        .rounded(px(ROW_RADIUS))
                        .px_0()
                        .aria_label(self.t(K::CloseTab))
                        .text_color(rgb(if dirty {
                            ui.accent_fg
                        } else {
                            ui.text_muted
                        })),
                    )
            }))
    }
    fn source(&self, cx: &mut Cx) -> Div {
        let mut panel = col()
            .size_full()
            .overflow_hidden()
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(rgb(self.ui().border_subtle))
            .bg(rgb(self.ui().bg_editor));
        if self.layout != LayoutPreset::Write {
            panel = panel.child(self.tabs(cx));
            if let (Some(p), Some(tab)) = (&self.project, self.active()) {
                let path = tab.path.strip_prefix(p.root()).unwrap_or(&tab.path);
                let mut text = format!("{}  ›  {}", name(p.root()), path.display());
                if let Ok(index) = p.compiler.search_index(p.wanted)
                    && let Some(h) =
                        index.heading_at_source(tab.id, tab.view.read(cx).selection().head_utf8)
                {
                    text.push_str(&format!("  ›  {}", h.title))
                }
                panel = panel.child(
                    row()
                        .h(px(METRICS.breadcrumb_height))
                        .px_3()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(rgb(self.ui().text_muted))
                        .child(div().truncate().child(text)),
                )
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
                            if let Some(id) = s.active {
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
            panel = panel.child(col().flex_1().child(editor))
        } else {
            panel = panel.child(row().size_full().justify_center().child(self.button(
                K::QuickOpen,
                self.t(K::QuickOpen),
                true,
                cx,
            )))
        }
        panel
    }
    fn preview_pane(&self) -> Div {
        let pane = col()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(rgb(self.ui().border_subtle))
            .bg(rgb(self.ui().bg_canvas));
        #[cfg(feature = "desktop")]
        if let Some(view) = &self.canvas {
            return pane.child(view.clone());
        }
        pane.items_center()
            .justify_center()
            .child(self.t(K::PreviewUnavailable))
    }
    fn panes(&self, width: f32, layout: &WorkspaceLayout, cx: &mut Cx) -> Div {
        let offset = layout.offset;
        let gap = WORKSPACE_GAP;
        let inset = if layout.dock > 0. { 0. } else { gap };
        let mut panes = row()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .py(px(gap))
            .overflow_hidden();
        if self.layout == LayoutPreset::Review {
            return panes.px(px(gap)).child(self.preview_pane());
        }
        if self.layout == LayoutPreset::Write {
            panes = panes.px(px(gap)).gap(px(gap)).justify_center().pt(px(48.));
            if !self.temporary || width >= METRICS.single_pane_below {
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
                            .min(if self.temporary { width * 0.55 } else { width })))
                        .child(self.source(cx)),
                )
            }
            if self.temporary {
                panes = panes.child(self.preview_pane())
            }
            return panes.child(
                self.button(
                    K::TogglePreview,
                    self.t(K::TogglePreview),
                    self.temporary,
                    cx,
                )
                .absolute()
                .top(px(12.))
                .right(px(12.)),
            );
        }
        if width < 720. {
            return panes.pl(px(inset)).pr(px(gap)).child(
                col()
                    .size_full()
                    .child(
                        row().h(px(36.)).justify_center().child(
                            self.track()
                                .child(self.action(
                                    "narrow-editor",
                                    self.t(K::Editor),
                                    !self.temporary,
                                    cx,
                                    |s, w, cx| {
                                        s.temporary = false;
                                        s.focus_editor(w, cx);
                                        cx.notify()
                                    },
                                ))
                                .child(self.action(
                                    "narrow-preview",
                                    self.t(K::Preview),
                                    self.temporary,
                                    cx,
                                    Self::show_preview,
                                )),
                        ),
                    )
                    .child(col().flex_1().child(if self.temporary {
                        self.preview_pane()
                    } else {
                        self.source(cx)
                    })),
            );
        }
        let x = split_width(width, self.fraction);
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
                div()
                    .id("split-resize")
                    .absolute()
                    .left(px(x - 4.))
                    .top_0()
                    .h_full()
                    .w(px(8.))
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            if e.click_count == 2 {
                                s.fraction = METRICS.editor_fraction;
                                cx.notify()
                            }
                        }),
                    )
                    .on_drag(SplitDrag, |_, _, _, cx| cx.new(|_| Empty))
                    .on_drag_move(cx.listener(move |s, e: &DragMoveEvent<SplitDrag>, _, cx| {
                        s.fraction =
                            split_width(width, (f32::from(e.event.position.x) - offset) / width)
                                / width;
                        cx.notify()
                    })),
            )
    }
    fn workspace(&self, width: f32, height: f32, cx: &mut Cx) -> Div {
        let placement = self.sidebar.read(cx).model().placement();
        let split = self.layout == LayoutPreset::Split;
        let layout = WorkspaceLayout::new(self.layout, placement);
        let drawer = self.drawer.open && self.layout != LayoutPreset::Write;
        let h = self
            .drawer
            .height
            .min((height - 60.) * METRICS.drawer_max_fraction);
        let center = col()
            .flex_1()
            .min_w_0()
            .relative()
            .h_full()
            .child(self.panes(width - layout.offset, &layout, cx))
            .when(drawer, |d| {
                d.child(
                    col()
                        .flex_shrink_0()
                        .pl(px(if layout.dock > 0. { 0. } else { WORKSPACE_GAP }))
                        .pr(px(WORKSPACE_GAP))
                        .pb(px(WORKSPACE_GAP))
                        .child(self.drawer_body(h, cx)),
                )
                .child(
                    div()
                        .id("drawer-resize")
                        .absolute()
                        .bottom(px(h + WORKSPACE_GAP - 4.))
                        .w_full()
                        .h(px(8.))
                        .cursor_row_resize()
                        .on_drag(DrawerDrag, |_, _, _, cx| cx.new(|_| Empty))
                        .on_drag_move(cx.listener(
                            move |s, e: &DragMoveEvent<DrawerDrag>, _, cx| {
                                s.drawer.height =
                                    (height - 24. - WORKSPACE_GAP - f32::from(e.event.position.y))
                                        .clamp(120., ((height - 60.) * 0.45).max(120.));
                                cx.notify()
                            },
                        )),
                )
            });
        let body = row()
            .flex_1()
            .relative()
            .h_full()
            .min_w_0()
            .when(layout.dock > 0., |d| {
                d.child(
                    col()
                        .flex_shrink_0()
                        .h_full()
                        .w(px(layout.dock))
                        .child(self.sidebar.clone()),
                )
            })
            .child(center)
            .when(layout.overlay, |d| d.child(self.sidebar.clone()));
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(split, |d| d.child(self.rail(cx)))
            .child(body)
    }
}

impl Render for Workbench {
    fn render(&mut self, w: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let size = w.viewport_size();
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        let ui = self.ui();
        if self.fit != width {
            self.fit = width;
            self.sidebar.update(cx, |s, cx| {
                s.update_model(cx, |m| m.fit(width - METRICS.single_pane_below))
            });
        }
        let mut root = col()
            .id("workbench")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .text_size(px(METRICS.ui_font_size))
            .line_height(px(METRICS.ui_line_height))
            .text_color(rgb(ui.text_primary))
            .bg(rgb(ui.bg_window))
            .child(self.title(width, cx));
        if let Some(p) = &self.project {
            if p.missing {
                root = root.child(
                    row()
                        .px_3()
                        .gap_2()
                        .child(self.t(K::MissingEntry))
                        .child(self.button(K::SwitchMainEntry, self.t(K::ReselectEntry), true, cx)),
                )
            }
            root = root.child(self.workspace(width, height, cx));
            if self.layout != LayoutPreset::Write {
                root = root.child(self.status(width, cx))
            }
            if self.hud {
                root = root.child(self.performance(cx))
            }
        } else {
            root = root.child(self.welcome(cx))
        }
        if self.loading {
            root = root.child(
                div()
                    .absolute()
                    .top(px(36.))
                    .right(px(14.))
                    .bg(rgb(ui.bg_sidebar))
                    .p_2()
                    .rounded(px(BUTTON_RADIUS))
                    .child(self.t(K::Indexing)),
            )
        }
        if let Some(modal) = &self.modal {
            root = root.child(self.dialog(modal, w, cx))
        }
        if let Some((key, _)) = &self.notice {
            root = root.child(
                row()
                    .absolute()
                    .bottom(px(34.))
                    .right(px(12.))
                    .rounded(px(POPOVER_RADIUS))
                    .shadow_md()
                    .p_2()
                    .gap_2()
                    .bg(rgb(ui.bg_elevated))
                    .child(self.t(*key))
                    .child(
                        self.action("dismiss-notice", "×", false, cx, |s, _, cx| {
                            s.notice = None;
                            cx.notify()
                        })
                        .rounded(px(ROW_RADIUS)),
                    ),
            )
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::{LayoutPreset, WorkspaceLayout};
    use typeditor_sidebar::panels::SidebarModel;

    #[test]
    fn only_visible_pinned_sidebar_reserves_the_editor_and_preview_width() {
        let mut sidebar = SidebarModel::default();
        let layout = |s: &SidebarModel| WorkspaceLayout::new(LayoutPreset::Split, s.placement());
        let docked = layout(&sidebar);
        assert_eq!(
            (docked.dock, docked.offset, docked.overlay),
            (240., 284., false)
        );
        sidebar.resize(336.);
        assert_eq!(layout(&sidebar).offset, 380.);
        sidebar.toggle();
        assert_eq!(layout(&sidebar).offset, 44.);
        assert!(!layout(&sidebar).overlay);
        sidebar.toggle();
        sidebar.set_pinned(false);
        let overlay = layout(&sidebar);
        assert_eq!(
            (overlay.dock, overlay.offset, overlay.overlay),
            (0., 44., true)
        );
        for mode in [LayoutPreset::Review, LayoutPreset::Write] {
            let layout = WorkspaceLayout::new(mode, sidebar.placement());
            assert_eq!(
                (layout.dock, layout.offset, layout.overlay),
                (0., 0., false)
            );
        }
        sidebar.set_pinned(true);
        sidebar.fit(160.);
        assert_eq!(layout(&sidebar).offset, 44.);
        sidebar.toggle();
        assert!(layout(&sidebar).overlay);
        sidebar.fit(400.);
        assert_eq!(layout(&sidebar).offset, 380.);
        assert!(!layout(&sidebar).overlay);
    }
}
