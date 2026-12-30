use super::*;
use gpui_component::Icon;
use std::sync::{Arc, LazyLock};
use typeditor_core::contracts::OutlineKind;

static TABULAR: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
const PAGE_FONT_SIZE: f32 = 11.;
const PAGE_PADDING: f32 = 5.;

/// Measure once per visible range, not once per row. Tabular figures reserve
/// the same advance for every page, including when a filter hides the end.
pub(super) fn page_width(window: &Window, total_pages: usize) -> Pixels {
    let system = window.text_system();
    let mut font = window.text_style().font();
    font.features = TABULAR.clone();
    font.weight = FontWeight::NORMAL;
    let id = system.resolve_font(&font);
    let digit = system.layout_width(id, px(PAGE_FONT_SIZE), '0');
    (digit * page_digits(total_pages) as f32 + px(2. * PAGE_PADDING))
        .ceil()
        .max(px(24.))
}

pub(super) fn icon(name: &str) -> Icon {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .with_size(px(16.))
}
fn file_icon(kind: FileKind, open: bool, main: bool, path: &std::path::Path) -> Icon {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    icon(match kind {
        FileKind::Folder if open => "folder-open",
        FileKind::Folder => "folder",
        FileKind::Typst if main => "file-typst-main",
        FileKind::Typst => "file-typst",
        FileKind::Bibliography => "file-bib",
        FileKind::Image if ext == "svg" => "file-svg",
        FileKind::Image => "file-png",
        FileKind::Pdf => "file-pdf",
        FileKind::Attachment => match ext.as_str() {
            "md" => "file-md",
            "toml" => "file-toml",
            "json" => "file-json",
            _ => "file-generic",
        },
    })
}
impl Sidebar {
    fn action_button(
        &self,
        id: RowId,
        cmd: Command,
        hint: Key,
        child: impl IntoElement,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let ui = self.ui;
        let text = self.text(hint);
        div()
            .id(("row-command", cmd as usize))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .min_w(px(24.))
            .h(px(24.))
            .rounded(px(ROW_RADIUS))
            .cursor_pointer()
            .text_color(rgb(ui.text_secondary))
            .hover(move |s| {
                s.bg(rgb(ui.accent_selected))
                    .text_color(rgb(ui.text_primary))
            })
            .aria_label(text.clone())
            .tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx))
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                s.perform(Some(id), cmd, w, cx);
            }))
            .child(child)
    }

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
        let indent = (row.depth as f32 * 18.).min((self.model.placement().width - 160.).max(0.));
        let mut line = div()
            .id(("sidebar-row", id.0))
            .group("sidebar-row")
            .flex()
            .items_center()
            .w_full()
            .h(px(Self::height(tab)))
            .when(!tree, |d| d.gap(px(4.)))
            .pl(px(indent + pad))
            .pr(px(pad + typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH))
            .rounded(px(ROW_RADIUS))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .when(current, |d| {
                d.bg(rgb(ui.accent_selected))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(selected && !current, |d| {
                d.bg(rgb(if focused {
                    ui.accent_selected
                } else {
                    self.mode.surfaces().tree_selected_inactive
                }))
            })
            .when(selected || current, |d| {
                d.border_color(rgb(ui.border_subtle))
            })
            .when(!current, |d| d.hover(move |s| s.bg(rgb(ui.bg_elevated))))
            .on_click(cx.listener(move |s, _, w, cx| s.perform(Some(id), Command::Enter, w, cx)));
        if tab == SidebarTab::Files {
            line = line
                .relative()
                .children(list.guides(id).filter_map(|(depth, continues)| {
                    let x = depth as f32 * 18.;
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
                div()
                    .id(("disclosure", id.0))
                    .role(Role::Button)
                    .aria_expanded(open)
                    .aria_label(hint.clone())
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .debug_selector(|| format!("disclose-{}", row.title))
                    .rounded(px(ROW_RADIUS))
                    .hover(move |s| s.bg(rgb(ui.accent_selected)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(16.))
                    .mr(px(4.))
                    .flex_shrink_0()
                    .text_color(rgb(ui.text_muted))
                    .child(icon(if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    }))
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
            line = line.child(div().w(px(20.)).flex_shrink_0());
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
        let surface = self.mode.surfaces();
        let mask = file_icon(kind, list.open(id), main, path);
        let color = match kind {
            FileKind::Folder => surface.file_icon_folder,
            FileKind::Typst => surface.file_icon_typst,
            FileKind::Bibliography => surface.file_icon_bib,
            FileKind::Image => surface.file_icon_image,
            FileKind::Pdf => surface.file_icon_pdf,
            FileKind::Attachment => ui.text_muted,
        };
        let hint = path.display().to_string();
        line = line
            .child(mask.text_color(rgb(color)))
            .child(title(&row.title).text_ellipsis_middle().mx(px(ROW_INSET)))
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
        if let Some(role) = list.get(id).and_then(|n| n.role) {
            line = line.child(div().text_size(px(11.)).child(role))
        } else if dependency && !main {
            let hint = self.text(Key::Dependency);
            line = line.child(
                div()
                    .id(("dependency", id.0))
                    .aria_label(hint.clone())
                    .flex()
                    .text_color(rgb(ui.text_primary))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .child(icon("link")),
            );
        }
        if kind == FileKind::Typst {
            let key = if main {
                Key::MainEntry
            } else {
                Key::SetMainEntry
            };
            line = line.child(
                self.action_button(id, Command::SetMain, key, icon("pin"), cx)
                    .when(main, |d| {
                        d.text_color(rgb(ui.text_primary))
                            .bg(rgb(ui.accent_selected))
                    })
                    .when(list.state.selected != Some(id) && !main, |d| {
                        d.invisible().group_hover("sidebar-row", |s| s.visible())
                    }),
            );
        }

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
        let ui = self.ui;
        let prefix = match kind {
            OutlineKind::Heading => format!("H{level}"),
            OutlineKind::Equation => self.text(Key::Equation),
            OutlineKind::Figure => self.text(Key::OutlineFigures),
            OutlineKind::Table => self.text(Key::OutlineTables),
            OutlineKind::Label => self.text(Key::Label),
        };
        let hint = self.text(if self.model.chapters.source_current {
            Key::JumpToSource
        } else {
            Key::WaitingForLayout
        });
        line = line
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(ui.text_muted))
                    .child(prefix),
            )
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
            .rounded(px(ROW_RADIUS))
            .px(px(PAGE_PADDING))
            .bg(rgb(ui.bg_elevated))
            .child(label);
        div()
            .id(("page", id.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_end()
            .h(px(24.))
            .w(width)
            .text_size(px(PAGE_FONT_SIZE))
            .line_height(px(16.))
            .font_features(TABULAR.clone())
            .font_weight(FontWeight::NORMAL)
            .text_color(rgb(ui.text_muted))
            .child(badge)
            .when(enabled, |d| d.role(Role::Button))
            .aria_label(hint.clone())
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .rounded(px(ROW_RADIUS))
                    .hover(move |s| s.bg(rgb(ui.accent_selected)))
            })
            .when(!enabled, |d| d.cursor_default())
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                if enabled {
                    s.perform(Some(id), Command::Preview, w, cx)
                }
            }))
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
                .w(px(28.))
                .text_center()
                .text_size(px(18.))
                .text_color(rgb(ui.text_primary))
                .child(glyph.to_owned()),
        )
        .child(title(&row.title))
        .child(self.action_button(id, Command::Copy, Key::CopySymbol, icon("copy"), cx))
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
        let title = if pkg.cached() {
            title(name)
        } else {
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(div().truncate().line_height(px(16.)).child(name.to_owned()))
                .child(
                    div()
                        .truncate()
                        .line_height(px(14.))
                        .text_size(px(11.))
                        .text_color(rgb(ui.text_muted))
                        .child(self.text(status)),
                )
        };
        let version = div()
            .border_1()
            .border_color(rgb(ui.border_subtle))
            .px(px(6.))
            .rounded(px(ROW_RADIUS))
            .bg(rgb(if pkg.cached() {
                ui.accent_selected
            } else {
                ui.bg_window
            }))
            .text_color(rgb(ui.text_primary))
            .text_size(px(11.))
            .child(pkg.version().to_string());
        line.child(title)
            .child(self.action_button(id, Command::CycleVersion, Key::PackageVersion, version, cx))
            .child(self.action_button(id, Command::Copy, Key::CopyImport, icon("copy"), cx))
            .when(self.model.mode.is_some(), |d| {
                d.child(self.action_button(
                    id,
                    Command::Enter,
                    Key::InsertImport,
                    icon("zoom-in"),
                    cx,
                ))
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
    use super::page_digits;
    #[test]
    fn page_column_reserves_digits_through_each_decimal_boundary() {
        assert_eq!(
            [0, 9, 10, 99, 100, 999, 1000, 3000].map(page_digits),
            [1, 1, 2, 2, 3, 3, 4, 4]
        );
    }
}
