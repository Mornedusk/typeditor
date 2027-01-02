use super::*;
use gpui_component::Icon;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use typeditor_core::contracts::OutlineKind;
use typeditor_theme::{
    contracts::IconRole,
    ui::{BadgeTone, UiBadge},
};

static TABULAR: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
const PAGE_FONT_SIZE: f32 = 11.5;
const INDENT: f32 = 14.;

/// Measure once per visible range, not once per row. Tabular figures reserve
/// the same advance for every page, including when a filter hides the end.
pub(super) fn page_width(window: &Window, total_pages: usize) -> Pixels {
    let system = window.text_system();
    let mut font = window.text_style().font();
    font.features = TABULAR.clone();
    font.weight = FontWeight::NORMAL;
    let id = system.resolve_font(&font);
    let digit = system.layout_width(id, px(PAGE_FONT_SIZE), '0');
    (digit * page_digits(total_pages) as f32)
        .ceil()
        .max(px(24.))
}

pub(super) fn icon(name: &str) -> Icon {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .with_size(px(16.))
}

impl FileKind {
    /// Tabs, breadcrumbs and the tree share the same page and main-entry mark.
    pub fn document_icon(path: &Path, main: bool, mode: ThemeMode) -> Div {
        Self::of(path).render_icon(path, false, main, mode)
    }

    fn glyph(self, path: &Path, open: bool, main: bool) -> (&'static str, IconRole) {
        match self {
            Self::Folder if open => ("folder-open", IconRole::Neutral),
            Self::Folder => ("folder", IconRole::Neutral),
            Self::Typst if main => ("file-typst-main", IconRole::Teal),
            Self::Typst => ("file-typst", IconRole::Teal),
            Self::Image => ("file-image", IconRole::Emerald),
            Self::Pdf => ("file-pdf", IconRole::Crimson),
            // The project index also treats YAML as a bibliography source.
            Self::Bibliography | Self::Attachment => {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default();
                match ext.to_ascii_lowercase().as_str() {
                    "bib" => ("file-bib", IconRole::Amber),
                    "md" | "markdown" => ("file-md", IconRole::Azure),
                    "toml" | "json" | "yaml" | "yml" => ("file-config", IconRole::Violet),
                    _ => ("file-generic", IconRole::Neutral),
                }
            }
        }
    }

    fn render_icon(self, path: &Path, open: bool, main: bool, mode: ThemeMode) -> Div {
        let (glyph, role) = self.glyph(path, open, main);
        let palette = mode.surfaces();
        div()
            .relative()
            .flex_shrink_0()
            .size(px(16.))
            .text_color(rgb(mode.file_icon(role)))
            .child(icon(glyph))
            .when(main && self == Self::Typst, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(icon("main-mark").text_color(rgb(palette.blue))),
                )
            })
    }
}

impl Sidebar {
    pub(super) fn render_row(
        &self,
        row: &Row,
        window: &Window,
        page_width: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let line = self.row_line(row, window, cx);
        match &row.kind {
            RowKind::File {
                kind,
                path,
                dependency,
            } => self.render_file_row(line, row, *kind, path, *dependency, cx),
            RowKind::Outline {
                kind,
                level,
                position,
                ..
            } => {
                let badge =
                    self.page_badge(row.id, position.map(|p| p.page_1based), page_width, cx);
                self.render_outline_row(line, row, *kind, *level, badge)
            }
            RowKind::Package(pkg) => self.render_package_row(line, row, pkg, cx),
            RowKind::Symbol { glyph } => self.render_symbol_row(line, row, glyph, cx),
        }
    }

    fn row_line(&self, row: &Row, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let id = row.id;
        let ui = self.ui;
        let list = self.model.active_list();
        let tab = self.model.active;
        let selected = list.state.selected == Some(id);
        let focused = selected && self.focus.contains_focused(window, cx);
        let current = tab == SidebarTab::Outline && self.model.highlighted() == Some(id);
        let tree = matches!(tab, SidebarTab::Files | SidebarTab::Outline);
        let pad = inset_padding(window.scale_factor());
        let trailing = pad + typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH;
        let indent = (row.depth as f32 * INDENT).min((self.model.placement().width - 160.).max(0.));
        let palette = self.mode.surfaces();
        let mut line = div()
            .id(("sidebar-row", id.0))
            .group("sidebar-row")
            .flex()
            .items_center()
            .w_full()
            .h(px(Self::height(tab)))
            .when(!tree, |d| d.gap(px(4.)))
            .pl(px(indent + pad))
            .pr(px(trailing))
            .rounded(px(ROW_RADIUS))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .when(selected || current, |d| d.font_weight(FontWeight::SEMIBOLD))
            .when(selected || current, |d| {
                d.bg(rgb(palette.active_bg(ui.bg_sidebar)))
                    .when(focused, |d| {
                        typeditor_theme::tokens::focus_ring(d, self.mode)
                    })
            })
            .when(!selected && !current, |d| {
                d.hover(move |s| s.bg(rgb(ui.bg_elevated)))
            })
            .on_click(cx.listener(move |s, _, w, cx| s.perform(Some(id), Command::Enter, w, cx)));
        if tab == SidebarTab::Files {
            line = line
                .relative()
                .children(list.guides(id).filter_map(|(depth, continues)| {
                    let x = depth as f32 * INDENT;
                    (x < indent).then(|| {
                        div()
                            .absolute()
                            .left(px(x + pad + 8.))
                            .top(px(-1.))
                            .w(px(1.))
                            .h(px(if continues { 24. } else { 12. }))
                            .bg(rgb(ui.border_strong))
                    })
                }));
        }

        if tree {
            self.disclosure(line, row, cx)
        } else {
            line
        }
    }

    fn disclosure(&self, mut line: Stateful<Div>, row: &Row, cx: &Context<Self>) -> Stateful<Div> {
        let id = row.id;
        let ui = self.ui;
        if row.has_children {
            let open = self.model.active_list().open(id);
            let hint = format!("{} · {}", self.text(Key::ToggleFolder), row.title);
            line = line.child(
                UiDisclosure::new(("disclosure", id.0), self.mode, ui.bg_sidebar, hint, open)
                    .size(ControlSize::Xs)
                    .build()
                    .debug_selector(|| format!("disclose-{}", row.title))
                    .size(px(12.))
                    .mr(px(5.))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        w.focus(&s.focus, cx);
                        s.update_model(cx, |m| {
                            m.select(id);
                            m.toggle_row(id);
                        });
                        s.expanded(id, cx);
                    })),
            );
        } else {
            line = line.child(div().w(px(17.)).flex_shrink_0());
        }

        line
    }

    fn render_file_row(
        &self,
        mut line: Stateful<Div>,
        row: &Row,
        kind: FileKind,
        path: &std::path::Path,
        dependency: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = row.id;
        let ui = self.ui;
        let list = self.model.active_list();
        let main = self.model.main() == Some(path);
        let role = list.get(id).and_then(|n| n.role);
        let hint = role.map_or_else(
            || path.display().to_string(),
            |r| format!("{} · {r}", path.display()),
        );
        let show_role = self.model.placement().width - row.depth as f32 * INDENT >= 172.;
        line = line
            .child(kind.render_icon(path, list.open(id), main, self.mode))
            .child(
                title(&row.title)
                    .text_ellipsis_middle()
                    .ml(px(5.))
                    .mr(px(8.)),
            )
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx));
        if row.has_children
            && !list.open(id)
            && let Some(node) = list.get(id)
            && node.child_count > 0
        {
            line = line.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(ui.text_muted))
                    .child(node.child_count.to_string()),
            );
        }
        // The pin replaces the right-aligned role in its own slot. Reserving a
        // second trailing button would shift only .typ roles to the left.
        let pin = kind == FileKind::Typst && !main;
        let selected = list.state.selected == Some(id);
        let mut slot = div()
            .relative()
            .flex()
            .items_center()
            .justify_end()
            .flex_shrink_0()
            .when(pin, |d| d.min_w(px(24.)).h(px(24.)));
        if let Some(role) = role {
            slot = slot.when(show_role, |d| {
                d.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(ui.text_secondary))
                        .when(pin, |d| {
                            d.when(selected, |d| d.invisible())
                                .group_hover("sidebar-row", |s| s.invisible())
                        })
                        .child(role),
                )
            });
        } else if dependency && !main && !pin {
            let hint = self.text(Key::Dependency);
            slot = slot.child(
                div()
                    .id(("dependency", id.0))
                    .aria_label(hint.clone())
                    .flex()
                    .text_color(rgb(ui.text_secondary))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .child(icon("link")),
            );
        }
        line = line.child(slot.when(pin, |d| {
            d.child(
                UiButton::new(
                    ("row-command", Command::SetMain as usize),
                    self.mode,
                    self.ui.bg_sidebar,
                    self.text(Key::SetMainEntry),
                )
                .size(ControlSize::Sm)
                .icon_only("pin")
                .build()
                .on_click(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.perform(Some(id), Command::SetMain, w, cx);
                }))
                .absolute()
                .right_0()
                .when(!selected, |d| {
                    d.opacity(0.)
                        .focus(|s| s.opacity(1.))
                        .group_hover("sidebar-row", |s| s.opacity(1.))
                }),
            )
        }));

        let path = path.to_owned();
        let drag = DraggedWorkspacePath {
            path: path.clone(),
            is_dir: kind == FileKind::Folder,
            label: row.title.to_string(),
        };
        let mode = self.mode;
        let source = drag.label.clone();
        line.debug_selector(move || format!("tree-file-{source}"))
            .on_drag(drag, move |drag, _, _, cx| {
                cx.new(|_| DragPill(drag.label.clone(), mode))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::FileMenu {
                        position: event.position,
                        id,
                        kind,
                        path: path.clone(),
                    })
                }),
            )
            .into_any_element()
    }

    fn render_outline_row(
        &self,
        mut line: Stateful<Div>,
        row: &Row,
        kind: OutlineKind,
        level: u32,
        badge: Stateful<Div>,
    ) -> AnyElement {
        let color = self.ui.text_secondary;
        let prefix = if kind == OutlineKind::Heading {
            div()
                .text_size(px(11.5))
                .font_features(TABULAR.clone())
                .text_color(rgb(color))
                .child(format!("H{level}"))
        } else {
            div().child(
                icon(match kind {
                    OutlineKind::Equation => "equation",
                    OutlineKind::Figure => "figure",
                    OutlineKind::Table => "table",
                    OutlineKind::Label => "tag",
                    OutlineKind::Heading => "heading",
                })
                .text_color(rgb(color)),
            )
        };
        let hint = self.text(if self.model.chapters.source_current {
            Key::JumpToSource
        } else {
            Key::WaitingForLayout
        });
        line = line
            .child(prefix.flex_shrink_0())
            .child(title(&row.title).ml(px(ROW_INSET)).mr(px(8.)))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx));

        line.debug_selector(|| format!("outline-row-{}", row.title))
            .child(badge)
            .into_any_element()
    }

    fn page_badge(
        &self,
        id: RowId,
        page: Option<u32>,
        width: Pixels,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let enabled = page.is_some() && !self.model.chapters.stale;
        let hint = self.text(if enabled {
            Key::JumpToPreview
        } else {
            Key::WaitingForLayout
        });
        let label = page
            .map(|n| n.to_string())
            .unwrap_or_else(|| self.text(Key::Unmeasured));
        let ui = self.ui;
        let badge = div()
            .debug_selector(move || format!("outline-page-{}", id.0))
            .h(px(16.))
            .child(label);
        let button = UiButton::new(("page", id.0), self.mode, ui.bg_sidebar, hint.clone())
            .size(ControlSize::Sm);
        let button = if enabled {
            button
        } else {
            button.disabled(hint.clone())
        };
        button
            .frame()
            .justify_end()
            .px_0()
            .w(width)
            .text_size(px(PAGE_FONT_SIZE))
            .line_height(px(16.))
            .font_features(TABULAR.clone())
            .font_weight(FontWeight::NORMAL)
            .text_color(rgb(ui.text_secondary))
            .child(badge)
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .when(enabled, |d| {
                d.on_click(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.perform(Some(id), Command::Preview, w, cx);
                }))
            })
            .when(!enabled, |d| {
                // Keep the badge from activating the enclosing outline row.
                d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
    }

    fn render_symbol_row(
        &self,
        line: Stateful<Div>,
        row: &Row,
        glyph: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = row.id;
        let ui = self.ui;
        let hint = self.text(if self.model.mode.is_some() {
            Key::InsertSymbol
        } else {
            Key::CopySymbol
        });
        line.child(
            div()
                .w(px(22.))
                .font_family(if cfg!(target_os = "windows") {
                    "Cambria Math"
                } else {
                    "STIX Two Math"
                })
                .flex_shrink_0()
                .text_center()
                .text_size(px(18.))
                .text_color(rgb(ui.text_primary))
                .child(glyph.to_owned()),
        )
        .child(title(&row.title))
        .child(
            UiButton::new(
                ("row-command", Command::Copy as usize),
                self.mode,
                self.ui.bg_sidebar,
                self.text(Key::CopySymbol),
            )
            .size(ControlSize::Sm)
            .icon_only("copy")
            .build()
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                s.perform(Some(id), Command::Copy, w, cx);
            }))
            .w(px(24.))
            .when(self.model.active_list().state.selected != Some(id), |d| {
                d.opacity(0.)
                    .focus(|s| s.opacity(1.))
                    .group_hover("sidebar-row", |s| s.opacity(1.))
            }),
        )
        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
        .into_any_element()
    }

    fn render_package_row(
        &self,
        line: Stateful<Div>,
        row: &Row,
        pkg: &PackageRow,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = row.id;
        let ui = self.ui;
        let name = row.title.strip_prefix("@preview/").unwrap_or(&row.title);
        let status = if pkg.cached() {
            Key::CachedPackages
        } else {
            Key::DownloadRequired
        };
        let hint = format!("{} · {}", pkg.import(), self.text(status));
        let line = line.tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx));
        let title = div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_1()
            .child(div().truncate().line_height(px(16.)).child(name.to_owned()))
            .child(
                div()
                    .truncate()
                    .line_height(px(14.))
                    .text_size(px(11.5))
                    .text_color(rgb(ui.text_muted))
                    .child(self.text(status)),
            );
        let version = UiBadge::new(
            self.mode,
            ui.bg_window,
            BadgeTone::Outlined,
            pkg.version().to_string(),
        )
        .text_size(TextSize::Xs)
        .build()
        .px(px(6.));
        let hint = self.text(Key::PackageVersion);
        line.child(title)
            .child(
                UiButton::new(
                    ("row-command", Command::CycleVersion as usize),
                    self.mode,
                    ui.bg_sidebar,
                    hint.clone(),
                )
                .size(ControlSize::Sm)
                .frame()
                .px_0()
                .min_w(px(24.))
                .child(version)
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                .on_click(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.perform(Some(id), Command::CycleVersion, w, cx);
                })),
            )
            .child(
                UiButton::new(
                    ("row-command", Command::Copy as usize),
                    self.mode,
                    self.ui.bg_sidebar,
                    self.text(Key::CopyImport),
                )
                .size(ControlSize::Sm)
                .icon_only("copy")
                .build()
                .on_click(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.perform(Some(id), Command::Copy, w, cx);
                })),
            )
            .when(self.model.mode.is_some(), |d| {
                d.child(
                    UiButton::new(
                        ("row-command", Command::Enter as usize),
                        self.mode,
                        self.ui.bg_sidebar,
                        self.text(Key::InsertImport),
                    )
                    .size(ControlSize::Sm)
                    .icon_only("insert-package")
                    .build()
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.perform(Some(id), Command::Enter, w, cx);
                    })),
                )
            })
            .into_any_element()
    }
}

fn title(name: &str) -> Div {
    div().truncate().min_w_0().flex_1().child(name.to_owned())
}

fn page_digits(total_pages: usize) -> usize {
    total_pages.max(1).ilog10() as usize + 1
}

#[cfg(test)]
mod tests {
    use super::{FileKind, Path, ThemeMode, page_digits};
    use gpui::{Styled, rgb};

    #[test]
    fn tree_and_tabs_share_semantic_ink_and_only_mark_the_main_source() {
        use super::IconRole::*;
        for (names, main, expected) in [
            ("main.typ", true, ("file-typst-main", Teal)),
            ("main.TYP", false, ("file-typst", Teal)),
            ("a.BIB", false, ("file-bib", Amber)),
            ("a.pdf", true, ("file-pdf", Crimson)),
            ("a.md a.Markdown", false, ("file-md", Azure)),
            ("a.toml a.JSON a.yaml a.yml", false, ("file-config", Violet)),
            (
                "a.svg a.PNG a.jpg a.jpeg a.webp a.gif",
                false,
                ("file-image", Emerald),
            ),
            (
                ".gitignore a.log a.lock README",
                false,
                ("file-generic", Neutral),
            ),
        ] {
            for name in names.split_whitespace() {
                let path = Path::new(name);
                assert_eq!(
                    FileKind::of(path).glyph(path, false, main),
                    expected,
                    "{name}"
                );
                for mode in [ThemeMode::Dark, ThemeMode::Light] {
                    let mut icon = FileKind::document_icon(path, main, mode);
                    assert_eq!(
                        icon.style().text.color,
                        Some(rgb(mode.file_icon(expected.1)).into())
                    );
                }
            }
        }
        for (open, name) in [(true, "folder-open"), (false, "folder")] {
            assert_eq!(
                FileKind::Folder.glyph(Path::new("dir.typ"), open, true),
                (name, Neutral)
            );
        }
    }
    #[test]
    fn page_column_reserves_digits_through_each_decimal_boundary() {
        assert_eq!(
            [0, 9, 10, 99, 100, 999, 1000, 3000].map(page_digits),
            [1, 1, 2, 2, 3, 3, 4, 4]
        );
    }
}
