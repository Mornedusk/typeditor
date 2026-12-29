use super::*;
use typeditor_sidebar::panels::Placement;
use typeditor_theme::tokens::WORKSPACE_GAP;

use resize::{Axis, ResizableEdge};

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
    fn rail(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let model = self.sidebar.read(cx).model();
        let active = model.placement().visible.then_some(model.active());
        let mut rail = col()
            .debug_selector(|| "activity-rail".into())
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
                hbox().flex_wrap().gap_2().children(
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
        hbox()
            .relative()
            .flex_1()
            .w_full()
            .debug_selector(|| "welcome-body".into())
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
        let tabs = self
            .tabs
            .iter()
            .map(|t| (TabId::Text(t.id), &t.path))
            .chain(
                self.media
                    .iter()
                    .map(|t| (TabId::Media(t.id), &t.file.path)),
            );
        row()
            .id("tabs")
            .w_full()
            .h(px(PILL.slot_height))
            .flex_shrink_0()
            .gap(px(PILL.gap))
            .px(px(PILL.padding_x))
            .bg(rgb(ui.bg_sidebar))
            .overflow_x_scroll()
            .children(tabs.enumerate().map(|(i, (id, path))| {
                let active = self.active == Some(id);
                let dirty = self.tabs.get(i).is_some_and(|t| t.dirty(cx));
                let hint = path.display().to_string();
                let label = if dirty {
                    format!("{} · {}", name(path), self.t(K::Unsaved))
                } else {
                    name(path)
                };
                let glyph = if media::Kind::of(path) == Some(media::Kind::Image) {
                    "image"
                } else if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("typ"))
                {
                    "file-typst"
                } else {
                    "document"
                };
                self.pill(("file", i), active)
                    .relative()
                    .aria_label(label)
                    .py_0()
                    .pr(px(if active { 1. } else { 2. }))
                    .when(active, |tab| {
                        tab.bg(rgb(ui.active_file_surface()))
                            .border_color(rgb(ui.control_border()))
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.select_tab(id, w, cx)))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .when(active, |tab| {
                        tab.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(6.))
                                .right(px(6.))
                                .h(px(2.))
                                .rounded(px(1.))
                                .bg(rgb(ui.accent_fg)),
                        )
                    })
                    .child(icon(
                        glyph,
                        16.,
                        if active { ui.accent_fg } else { ui.text_muted },
                    ))
                    .child(div().truncate().max_w(px(160.)).child(name(path)))
                    .child(
                        self.action(
                            ("close-tab", i),
                            if dirty { "●" } else { "×" },
                            false,
                            cx,
                            move |s, w, cx| s.close_selected(id, w, cx),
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
        if self.layout != LayoutPreset::Write || self.active_media().is_some() {
            panel = panel.child(self.tabs(cx));
            if let Some(media) = self.active_media() {
                return panel.child(self.media_body(media, cx));
            }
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
                        .child(div().flex_1().min_w_0().truncate().child(text))
                        .when(project::is_typ(path) && path != p.main(), |row| {
                            let entry = tab.path.clone();
                            row.child(
                                self.action(
                                    "pin-active-entry",
                                    self.t(K::SetMainEntry),
                                    false,
                                    cx,
                                    move |s, w, cx| {
                                        s.intent(AppIntent::SetMainEntry(entry.clone()), w, cx)
                                    },
                                )
                                .h(px(21.))
                                .flex_shrink_0()
                                .text_color(rgb(self.ui().text_secondary)),
                            )
                        }),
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
                            if let Some(TabId::Text(id)) = s.active {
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
        let pane = col()
            .debug_selector(|| "preview-pane".into())
            .flex_1()
            .size_full()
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
        let gap = WORKSPACE_GAP;
        let inset = if layout.dock > 0. { 0. } else { gap };
        let mut panes = hbox()
            .debug_selector(|| "workspace-panes".into())
            .relative()
            .flex_1()
            .size_full()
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
        if !self.preview_visible {
            return panes.pl(px(inset)).pr(px(gap)).child(self.source(cx));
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
                ResizableEdge::new(
                    "split-resize",
                    Axis::X,
                    METRICS.editor_min_width,
                    width - METRICS.preview_min_width,
                )
                .reset(width * METRICS.editor_fraction)
                .handle(x, cx, move |s, x| s.fraction = x / width)
                .left(px(x - 4.))
                .top_0(),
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
                    ResizableEdge::new(
                        "drawer-resize",
                        Axis::Y,
                        120.,
                        (height - 60.) * METRICS.drawer_max_fraction,
                    )
                    .reversed()
                    .handle(h, cx, |s, value| s.drawer.height = value)
                    .bottom(px(h + WORKSPACE_GAP - 4.)),
                )
            });
        let body = hbox()
            .debug_selector(|| "workspace-body".into())
            .flex_1()
            .relative()
            .h_full()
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
        hbox()
            .debug_selector(|| "workspace".into())
            .flex_1()
            .h_full()
            .when(split, |d| d.child(self.rail(cx)))
            .child(body)
    }
}

impl Render for Workbench {
    fn render(&mut self, w: &mut Window, cx: &mut Cx) -> impl IntoElement {
        self.schedule_activity(w, cx);
        let size = w.viewport_size();
        self.scale_factor = w.scale_factor();
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        let dock_assistant = self.assistant_open && width >= 1090.;
        let assistant_width = self
            .settings
            .assistant_width
            .min(width - METRICS.activity_rail_width);
        let workspace_width = width - if dock_assistant { assistant_width } else { 0. };
        let ui = self.ui();
        if self.fit != workspace_width {
            self.fit = workspace_width;
            self.sidebar.update(cx, |s, cx| {
                s.update_model(cx, |m| m.fit(workspace_width - METRICS.single_pane_below))
            });
        }
        let mut root = col()
            .id("workbench")
            .capture_any_mouse_up(cx.listener(|s, e: &MouseUpEvent, _, cx| {
                if e.button == MouseButton::Left {
                    s.resize_origin = None;
                    if std::mem::take(&mut s.width_dirty) {
                        s.settings.persist(cx)
                    }
                }
            }))
            .on_action(cx.listener(Self::menu_command))
            .on_action(cx.listener(|s, _: &gpui_component::dialog::Cancel, w, cx| {
                if matches!(s.modal, Some(Modal::Settings)) {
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
            root = root.child(
                hbox()
                    .w_full()
                    .flex_1()
                    .child(self.workspace(workspace_width, height, cx))
                    .when(dock_assistant, |d| {
                        d.child(self.assistant(assistant_width, cx))
                    }),
            );
            if self.layout != LayoutPreset::Write {
                root = root.child(self.status(width, cx))
            }
            if self.hud {
                root = root.child(self.performance(cx))
            }
        } else {
            root = if self.active_media().is_some() {
                root.child(col().flex_1().p(px(WORKSPACE_GAP)).child(self.source(cx)))
            } else {
                root.child(self.welcome(cx))
            }
        }
        if self.assistant_open && (!dock_assistant || self.project.is_none()) {
            root = root.child(
                div()
                    .absolute()
                    .right_0()
                    .top(px(36.))
                    .bottom(px(24.))
                    .child(self.assistant(assistant_width, cx)),
            );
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
