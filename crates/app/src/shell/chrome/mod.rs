use super::*;
use typeditor_editor::view::{AssetDropSource, EditorAssetDrop, is_supported_image_path};
use typeditor_sidebar::panels::DraggedWorkspacePath;
use typeditor_theme::tokens::{ISLAND_GAP, RAIL_BUTTON_SIZE, RAIL_ICON_SIZE};
use typeditor_theme::ui::{ControlSize, ToggleVariant, UiToggle};

use typeditor_theme::contracts::PANE_PADDING_X;

use pane_grid::{Center, PaneGrid, SWITCHER_HEIGHT, WRITE_HEADER_HEIGHT};

mod controls;
pub(super) use controls::command_icon;
pub(super) use typeditor_theme::tokens::{IconHint, icon_svg as icon};

fn is_workspace_image(item: &DraggedWorkspacePath) -> bool {
    !item.is_dir && is_supported_image_path(&item.path)
}

pub(super) fn breadcrumb_segments(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split(['/', '\\']).filter(|s| !s.is_empty())
}

pub(super) struct Breadcrumb {
    key: (BuildId, Option<u64>, FileId, usize),
    heading: Option<SharedString>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Signal {
    Good,
    Attention,
    Failed,
}
impl Signal {
    pub(super) fn color(self, theme: Theme) -> u32 {
        let palette = theme.mode().surfaces();
        match self {
            Self::Good => palette.emerald,
            Self::Attention => palette.amber,
            Self::Failed => palette.crimson,
        }
    }
    pub(super) fn language(status: &LspStatus) -> Option<Self> {
        match status {
            LspStatus::Stopped => None,
            LspStatus::Ready { .. } => Some(Self::Good),
            LspStatus::Starting => Some(Self::Attention),
            _ => Some(Self::Failed),
        }
    }
    fn problems(counts: Option<(usize, usize)>) -> Option<Self> {
        match counts {
            None | Some((0, 0)) => None,
            Some((0, _)) => Some(Self::Attention),
            _ => Some(Self::Failed),
        }
    }
    fn build(failed: bool, busy: bool) -> Option<Self> {
        if failed {
            Some(Self::Failed)
        } else {
            busy.then_some(Self::Good)
        }
    }
    fn assistant(waiting: bool, streaming: bool) -> Option<Self> {
        if waiting {
            Some(Self::Attention)
        } else {
            streaming.then_some(Self::Good)
        }
    }
}
impl Workbench {
    fn rail_status(&self, key: K) -> (Option<Signal>, String) {
        let Some(p) = &self.session.project else {
            return (None, String::new());
        };
        if key == K::DrawerProblems {
            let counts = self.published_counts(p);
            let label = counts.map_or_else(
                || self.t(K::WaitingForBuild),
                |(e, w)| {
                    format!(
                        "{} · {}",
                        self.tr.fmt_errors(e),
                        self.tr.text(K::Warnings).replace("{count}", &w.to_string())
                    )
                },
            );
            return (Signal::problems(counts), label);
        }
        if key == K::DrawerBuildLog {
            use status_bar::CompileState;
            let (caption, state) = self.compile_badge(p);
            let export = &self.session.export;
            let failed = export.failed() || matches!(state, CompileState::Failure);
            let busy = export.busy() || matches!(state, CompileState::Busy);
            let label = if export.failed() || export.busy() {
                self.export_caption().unwrap_or(caption)
            } else {
                caption
            };
            return (Signal::build(failed, busy), label);
        }
        (None, String::new())
    }
    fn rail_sidebar(&mut self, tab: SidebarTab, w: &mut Window, cx: &mut Cx) {
        let visible = self.session.sidebar.update(cx, |v, cx| {
            v.update_model(cx, |m| m.rail(tab));
            let visible = v.model().placement().visible;
            if visible {
                v.focus_search(w, cx)
            }
            visible
        });
        if !visible {
            self.focus_editor(w, cx)
        }
    }

    fn rail(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let model = self.session.sidebar.read(cx).model();
        let active = model.placement().visible.then_some(model.active());
        let mut rail = col()
            .debug_selector(|| "activity-rail".into())
            .w(px(self.layout.grid.rail))
            .h_full()
            .flex_shrink_0()
            .items_center()
            .py(px(6.))
            .gap(px(6.));
        let tools = [
            (SidebarTab::Files, K::SidebarFiles, "files"),
            (SidebarTab::Search, K::SearchInFiles, "search"),
            (SidebarTab::Outline, K::SidebarOutline, "outline"),
            (SidebarTab::Packages, K::SidebarPackages, "packages"),
            (SidebarTab::Symbols, K::SidebarSymbols, "symbols"),
        ];
        let slots =
            (((self.layout.grid.workspace_size().1 - 19.) / (RAIL_BUTTON_SIZE + 6.)).floor()
                as usize)
                .saturating_sub(4);
        let visible = if slots >= tools.len() {
            tools.len()
        } else {
            slots.saturating_sub(1)
        };
        for &(tab, key, glyph) in &tools[..visible] {
            rail = rail.child(self.rail_button(
                glyph,
                self.rail_label(key),
                active == Some(tab),
                None,
                cx,
                move |s, w, cx| s.rail_sidebar(tab, w, cx),
            ));
        }
        if visible < tools.len() {
            let items = tools[visible..]
                .iter()
                .map(|&(tab, key, _)| (self.t(key), tab))
                .collect();
            rail = rail.child(self.more_tools(
                "rail-more",
                RAIL_BUTTON_SIZE,
                items,
                cx,
                Self::rail_sidebar,
            ));
        }
        rail = rail.child(spacer()).child(
            div()
                .debug_selector(|| "rail-divider".into())
                .w(px(24.))
                .h(px(1.))
                .flex_shrink_0()
                .bg(rgb(ui.border_subtle)),
        );
        if self.session.project.is_some() {
            for (key, glyph) in [
                (K::DrawerProblems, "problems"),
                (K::DrawerBuildLog, "build-log"),
            ] {
                let (signal, status) = self.rail_status(key);
                let label = format!("{} · {status}", self.rail_label(key));
                rail = rail.child(self.rail_button(
                    glyph,
                    label,
                    self.drawer_tab_active(key),
                    signal,
                    cx,
                    move |s, w, cx| s.command(key, w, cx),
                ));
            }
            let status = self.lsp_status();
            let selected = self.drawer_visible() && self.session.drawer.tab == drawer::Page::Lsp;
            let label = format!("Tinymist LSP · {}", self.language_label(&status));
            rail = rail.child(self.rail_button(
                "lsp",
                label,
                selected,
                Signal::language(&status),
                cx,
                |s, w, cx| {
                    if s.drawer_visible() && s.session.drawer.tab == drawer::Page::Lsp {
                        s.show_drawer(K::CloseDrawer, w, cx)
                    } else {
                        s.show_page(drawer::Page::Lsp, w, cx)
                    }
                },
            ));
        }
        rail.child(self.rail_button(
            "settings",
            self.rail_label(K::Settings),
            false,
            None,
            cx,
            |s, w, cx| s.command(K::Settings, w, cx),
        ))
    }
    fn rail_label(&self, key: K) -> String {
        let mut hint = self.t(key);
        if let Some((_, shortcut)) = dialogs::SHORTCUTS
            .iter()
            .find(|(k, _)| *k == key || (*k == K::InsertSymbol && key == K::SidebarSymbols))
        {
            hint.push_str(&format!("  {}", dialogs::keys(shortcut)));
        }
        hint
    }
    fn rail_button(
        &self,
        glyph: &'static str,
        hint: String,
        selected: bool,
        signal: Option<Signal>,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let ui = self.ui();
        let palette = self.theme.mode().surfaces();
        let button = self
            .panel_toggle(glyph, selected, ui.bg_window, cx, run)
            .debug_selector(move || format!("left-tool-{glyph}"))
            .when(selected, |d| {
                d.child(
                    div()
                        .debug_selector(move || format!("rail-indicator-{glyph}"))
                        .absolute()
                        .left(px(2. - METRICS.focus_ring_width))
                        .top(px((RAIL_BUTTON_SIZE - 14.) / 2. - METRICS.focus_ring_width))
                        .w(px(2.))
                        .h(px(14.))
                        .rounded(px(1.))
                        .bg(rgb(palette.blue)),
                )
            })
            .icon_hint(hint)
            .size(px(RAIL_BUTTON_SIZE))
            .rounded(px(TAB_RADIUS))
            .px_0()
            .relative()
            .tab_index(0)
            .child(
                icon(glyph, RAIL_ICON_SIZE, ui.text_secondary)
                    .debug_selector(move || format!("rail-icon-{glyph}")),
            );
        self.badge(button, glyph, signal, selected, 3.)
    }
    fn source(&self, cx: &mut Cx) -> Div {
        col()
            .size_full()
            .child(surface::island(self.theme, self.source_content(cx)))
    }
    pub(super) fn breadcrumb_heading(
        &self,
        p: &Project,
        tab: &Tab,
        cx: &App,
    ) -> Option<SharedString> {
        let offset = tab.view.read(cx).selection().head_utf8;
        // A pending edit may publish later, or refresh under the same BuildId.
        let key = (
            p.wanted,
            p.latest.as_ref().map(|b| b.sequence),
            tab.id,
            offset,
        );
        let mut cached = self.nav.breadcrumb.borrow_mut();
        if let Some(hit) = cached.as_ref().filter(|entry| entry.key == key) {
            return hit.heading.clone();
        }
        // A failed publication may only have read a subset of the project.
        let heading = p
            .compiler
            .search_index(p.wanted)
            .iter()
            .chain(&p.last_search_index)
            .find_map(|index| index.heading_at_source(tab.id, offset))
            .map(|h| SharedString::from(h.title.clone()));
        *cached = Some(Breadcrumb {
            key,
            heading: heading.clone(),
        });
        heading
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
        if let Some(heading) = self.breadcrumb_heading(p, tab, cx) {
            trail = trail.child(separator()).child(
                div()
                    .debug_selector(|| "breadcrumb-heading".into())
                    .min_w_0()
                    .truncate()
                    .child(heading),
            );
        }
        row()
            .h(px(if tab.bib_focus.is_some() {
                METRICS.breadcrumb_height.max(30.)
            } else {
                METRICS.breadcrumb_height
            }))
            .px(px(PANE_PADDING_X))
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(rgb(self.ui().text_muted))
            .child(trail)
            .when(tab.bib_focus.is_some(), |row| {
                row.child(self.bib_toggle(tab, cx))
            })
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
    fn bib_toggle(&self, tab: &Tab, cx: &mut Cx) -> Div {
        use settings::BibView;

        row()
            .debug_selector(|| "bib-view-switch".into())
            .flex_shrink_0()
            .p(px(SEGMENT_TRACK_PADDING))
            .rounded(px(SEGMENT_TRACK_RADIUS))
            .bg(rgb(self.ui().bg_window))
            .children(
                [
                    (BibView::Entries, K::BibEntries, "bib-entries"),
                    (BibView::Source, K::BibSource, "bib-source"),
                ]
                .map(|(mode, label, id)| {
                    let button = UiToggle::new(
                        id,
                        self.theme.mode(),
                        self.ui().bg_window,
                        self.t(label),
                        tab.bib_view == mode,
                    )
                    .variant(ToggleVariant::Segmented)
                    .build()
                    .debug_selector(move || id.into());
                    Self::bind_action(button, cx, move |s, w, cx| s.set_bib_view(mode, w, cx))
                }),
            )
    }

    fn source_content(&self, cx: &mut Cx) -> Div {
        let mut panel = col()
            .size_full()
            .overflow_hidden()
            .bg(rgb(self.ui().bg_editor))
            .children(self.ai_review_strip(cx));
        if self.layout.preset != LayoutPreset::Write || self.active_media().is_some() {
            panel = panel.child(self.tabs(cx));
            if let Some(media) = self.active_media() {
                return panel.child(self.media_body(media, cx));
            }
        }
        if let (Some(p), Some(tab)) = (&self.session.project, self.active())
            && (self.layout.preset != LayoutPreset::Write || tab.bib_focus.is_some())
        {
            panel = panel.child(self.breadcrumb(p, tab, cx));
        }
        if self.active().is_some_and(|t| t.conflict) {
            panel = panel.child(
                row()
                    .gap_2()
                    .px_2()
                    .child(self.t(K::FileChanged))
                    .child(
                        self.action(
                            "reload-disk",
                            self.t(K::ReloadDisk),
                            false,
                            cx,
                            |s, w, cx| {
                                if let Some(TabId::Text(id)) = s.session.active {
                                    s.reload_disk(id, w, cx);
                                }
                            },
                        )
                        .tab_index(0)
                        .debug_selector(|| "reload-disk".into()),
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
        if let Some(tab) = self.active() {
            let manager = tab.bib_entries().zip(tab.bib_focus.as_ref());
            let editor = tab.view.clone();
            let accepts_workspace_images = project::is_typ(&tab.path);
            let drag_editor = editor.clone();
            let drop_editor = editor.clone();
            let release_editor = editor.clone();
            let exit_editor = editor.clone();
            panel = panel.child(
                col()
                    .debug_selector(|| "editor-viewport".into())
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .on_drag_move::<DraggedWorkspacePath>(move |event, w, cx| {
                        let position = event.event.position;
                        let item = event.drag(cx);
                        let label = (accepts_workspace_images
                            && event.bounds.contains(&position)
                            && is_workspace_image(item))
                        .then(|| SharedString::from(item.label.as_str()));
                        drag_editor.update(cx, |editor, cx| {
                            if let Some(label) = label {
                                editor.update_drop_preview(position, label, w, cx);
                            } else {
                                editor.clear_drop_preview(w, cx);
                            }
                        });
                    })
                    .on_drop::<DraggedWorkspacePath>(cx.listener(move |s, item, w, cx| {
                        let position = w.mouse_position();
                        let offset = drop_editor.update(cx, |editor, cx| {
                            editor.clear_drop_preview(w, cx);
                            (accepts_workspace_images
                                && is_workspace_image(item)
                                && !editor.is_composing(cx))
                            .then(|| editor.drop_offset_for_point(position))
                        });
                        if let Some(offset) = offset {
                            s.import_assets(
                                &drop_editor,
                                &EditorAssetDrop {
                                    range: offset..offset,
                                    source: AssetDropSource::Paths(vec![item.path.clone()]),
                                },
                                w,
                                cx,
                            );
                        }
                    }))
                    .on_mouse_up_out(MouseButton::Left, move |_, w, cx| {
                        if cx.has_active_drag() {
                            release_editor
                                .update(cx, |editor, cx| editor.clear_drop_preview(w, cx));
                        }
                    })
                    .on_file_drop_exit(move |_, w, cx| {
                        exit_editor.update(cx, |editor, cx| editor.clear_drop_preview(w, cx));
                    })
                    .child(editor.cached(StyleRefinement::default().size_full()))
                    .when(manager.is_none(), |viewport| {
                        viewport.children(self.find.clone())
                    })
                    .when_some(manager, |viewport, (manager, focus)| {
                        viewport.child(
                            div()
                                .id("bib-manager-viewport")
                                .debug_selector(|| "bib-manager-viewport".into())
                                .absolute()
                                .inset_0()
                                .overflow_hidden()
                                .bg(rgb(self.ui().bg_editor))
                                .track_focus(focus)
                                .occlude()
                                .child(manager.clone()),
                        )
                    }),
            );
            if manager.is_some() {
                panel = tab.bib_history_scope(panel, cx);
            }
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
            return pane.child(view.clone().cached(StyleRefinement::default().size_full()));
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
        let mode = self.theme.mode();
        let host = self.ui().bg_window;
        let editor = UiToggle::new(
            "narrow-editor",
            mode,
            host,
            self.t(K::Editor),
            !self.layout.temporary,
        )
        .size(ControlSize::Lg)
        .variant(ToggleVariant::Segmented)
        .build();
        let preview = UiToggle::new(
            "narrow-preview",
            mode,
            host,
            self.t(K::Preview),
            self.layout.temporary,
        )
        .size(ControlSize::Lg)
        .variant(ToggleVariant::Segmented)
        .build();
        col()
            .size_full()
            .child(
                row().h(px(SWITCHER_HEIGHT)).justify_center().child(
                    self.track()
                        .child(Self::bind_action(editor, cx, |s, w, cx| {
                            s.layout.temporary = false;
                            s.focus_editor(w, cx);
                            cx.notify()
                        }))
                        .child(Self::bind_action(preview, cx, Self::show_preview)),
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
                                    .child(
                                        sidebar
                                            .clone()
                                            .cached(StyleRefinement::default().size_full()),
                                    ),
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
                                .child(surface::island(self.theme, self.drawer_view.clone())),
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
    fn window_frame(&self, width: f32, w: &Window, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        let radii = gpui_component::window_corner_radii(w, cx);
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
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .child(self.title(width, w, cx))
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
        let anchored = self.motion.selection_pill.mounted() || self.review_overlay_mounted();
        if !anchored && (self.motion.loading.value() > 0. || self.session.loading) {
            root = root.child(
                surface::popover(
                    self.theme,
                    self.motion.loading,
                    surface::PopoverOrigin::AnchoredTop(METRICS.title_bar_height),
                )
                .debug_selector(|| "index-hint".into())
                .right(px(14.))
                .max_w((content_bounds(w).size.width - px(28.)).max(px(0.)))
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
                .debug_selector(|| "notice-toast".into())
                .right(px(12.))
                .max_w((content_bounds(w).size.width - px(24.)).max(px(0.)))
                .p_2()
                .gap_2()
                .child(div().min_w_0().child(if key == K::Error {
                    self.session
                        .drawer
                        .service
                        .notice
                        .clone()
                        .unwrap_or_else(|| self.t(key))
                } else {
                    self.t(key)
                }))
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
        let start = Instant::now();
        self.layout.window_active = w.is_window_active();
        self.schedule_activity(w, cx);
        if (self.assistant.open || matches!(self.overlay.modal, Some(Modal::Settings)))
            && self.settings.needs_harness_detection()
        {
            self.detect_harnesses(false, w, cx);
        }
        let size = content_bounds(w).size;
        self.layout.scale_factor = w.scale_factor();
        let width = f32::from(size.width);
        self.sync_chat(w, cx);
        self.sync_editor_comment();
        self.solve_grid(w, cx);
        self.refresh_tabs(w, cx);
        let pane_grid::PaneGrid {
            assistant_docked: dock_assistant,
            assistant_slot,
            assistant_width,
            ..
        } = self.layout.grid;
        let mounted = self.motion.assistant_dock.mounted();
        let mut root = self.window_frame(width, w, cx);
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
                        d.child(self.assistant_slot(assistant_width, assistant_slot))
                    })
                    .children(self.handles(cx)),
            );
            root = root.children(self.status(width, w, cx).map(|bar| {
                let radii = gpui_component::window_corner_radii(w, cx);
                bar.rounded_bl(radii.bottom_left)
                    .rounded_br(radii.bottom_right)
            }));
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
                    .child(self.assistant_slot(assistant_width, assistant_slot)),
            );
        }
        if self.motion.hud.mounted() && self.session.project.is_some() {
            let owner = cx.weak_entity();
            let hud = self
                .activity
                .hud
                .get_or_insert_with(|| cx.new(|cx| perf_hud::PerfHudView::new(owner, cx)));
            // The animated popup is content-sized. Once settled, cache its
            // full-workbench host until its bounds change or the view is notified.
            root = if self.motion.hud.is_active() {
                root.child(surface::interactive(
                    hud.clone(),
                    self.motion.hud.effectively_open(),
                ))
            } else {
                root.child(
                    hud.clone()
                        .cached(StyleRefinement::default().absolute().inset_0()),
                )
            };
        } else {
            self.activity.hud = None;
        }
        if self.review_overlay_mounted() {
            root = root.children(self.review_overlays(w, cx));
        }
        self.overlays(root, w, cx)
            .child(perf_hud::frame_probe(self.activity.frames.clone(), start))
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[path = "../../../../theme/tests/support/menu_focus.rs"]
mod menu_focus;

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn overflow_triggers_paint_keyboard_focus() {
    let _lane = tests::WORKFLOW.lock();
    let (_dir, app, mut v, shell) = tests::project_window("= Heading");
    v.simulate_resize(size(px(480.), px(350.)));
    v.update(|w, cx| shell.update(cx, |s, cx| s.show_drawer(K::DrawerProblems, w, cx)));
    for (key, mode) in [
        (K::ThemeDark, ThemeMode::Dark),
        (K::ThemeLight, ThemeMode::Light),
    ] {
        v.update(|w, cx| shell.update(cx, |s, cx| s.command(key, w, cx)));
        for scale in [1., 1.25] {
            v.simulate_scale_factor_change(scale);
            v.run_until_parked();
            for (id, edge) in [("rail-more", RAIL_BUTTON_SIZE), ("drawer-more", 24.)] {
                menu_focus::assert_trigger(&mut v, id, mode, |cx| {
                    shell.read(cx).more_trigger(id, edge)
                });
            }
        }
    }
    app.quit();
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn only_current_signals_get_status_dots() {
    use Signal::{Attention, Failed, Good};
    assert_eq!(Signal::language(&LspStatus::Stopped), None);
    assert_eq!(Signal::language(&LspStatus::Starting), Some(Attention));
    assert_eq!(
        Signal::language(&LspStatus::Ready {
            version: String::new()
        }),
        Some(Good)
    );
    for s in [
        LspStatus::Failed {
            message: String::new(),
        },
        LspStatus::Unavailable {
            reason: String::new(),
        },
    ] {
        assert_eq!(Signal::language(&s), Some(Failed))
    }
    assert_eq!(Signal::problems(None), None);
    assert_eq!(Signal::problems(Some((0, 0))), None);
    assert_eq!(Signal::problems(Some((0, 1))), Some(Attention));
    assert_eq!(Signal::problems(Some((1, 1))), Some(Failed));
    for active in [false, true] {
        assert_eq!(Signal::build(false, active), active.then_some(Good));
        assert_eq!(Signal::build(true, active), Some(Failed));
        assert_eq!(Signal::assistant(false, active), active.then_some(Good));
        assert_eq!(Signal::assistant(true, active), Some(Attention));
    }
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let palette = mode.surfaces();
        assert_eq!(
            [Good, Attention, Failed].map(|s| s.color(Theme::new(mode))),
            [palette.emerald, palette.amber, palette.crimson]
        );
    }
}
