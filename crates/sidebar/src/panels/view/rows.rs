use super::*;
use gpui_component::Icon;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use typeditor_core::contracts::OutlineKind;
use typeditor_theme::contracts::IconRole;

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
pub(super) fn outline_role(kind: OutlineKind) -> IconRole {
    match kind {
        OutlineKind::Heading => IconRole::Blue,
        OutlineKind::Figure => IconRole::Emerald,
        OutlineKind::Table => IconRole::Amber,
        OutlineKind::Equation => IconRole::Violet,
        OutlineKind::Label => IconRole::Teal,
    }
}

impl FileKind {
    /// Document tabs and tree rows resolve the same file glyph and tint.
    pub fn document_icon(path: &Path, main: bool, mode: ThemeMode) -> Div {
        Self::of(path).render_icon(path, false, main, mode)
    }
    fn glyph(self, path: &Path, open: bool, main: bool) -> (&'static str, IconRole) {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        match self {
            Self::Folder if open => ("folder-open", IconRole::Sand),
            Self::Folder => ("folder", IconRole::Sand),
            Self::Typst if main => ("file-typst-main", IconRole::Teal),
            Self::Typst => ("file-typst", IconRole::Azure),
            Self::Bibliography => ("file-bib", IconRole::Amber),
            Self::Image if ext.eq_ignore_ascii_case("svg") => ("file-svg", IconRole::Violet),
            Self::Image => ("file-png", IconRole::Emerald),
            Self::Pdf => ("file-pdf", IconRole::Crimson),
            Self::Attachment => (
                match ext.to_ascii_lowercase().as_str() {
                    "md" => "file-md",
                    "toml" => "file-toml",
                    "json" => "file-json",
                    _ => "file-generic",
                },
                IconRole::Neutral,
            ),
        }
    }
    fn render_icon(self, path: &Path, open: bool, main: bool, mode: ThemeMode) -> Div {
        let (glyph, role) = self.glyph(path, open, main);
        let palette = mode.surfaces();
        let tint = palette.icon(role);
        let frame = div().relative().flex_shrink_0().size(px(16.));
        if self == Self::Pdf {
            frame
                .child(icon(glyph).text_color(rgb(palette.neutral)))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(icon("pdf-corner").text_color(rgb(tint))),
                )
        } else {
            frame.child(icon(glyph).text_color(rgb(tint)))
        }
    }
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
            .pr(px(pad + typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH))
            .rounded(px(ROW_RADIUS))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .relative()
            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
            .when(selected || current, |d| {
                d.bg(rgb(palette.active_bg(ui.bg_sidebar)))
                    .when(focused, |d| d.border_color(rgb(palette.blue)))
                    .child(
                        div()
                            .absolute()
                            .left(px(1.))
                            .top(px((Self::height(tab) - 14.) / 2. - 1.))
                            .w(px(2.))
                            .h(px(14.))
                            .rounded(px(1.))
                            .bg(rgb(palette.blue)),
                    )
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
                    .size(px(12.))
                    .mr(px(5.))
                    .flex_shrink_0()
                    .text_color(rgb(ui.text_muted))
                    .child(
                        icon(if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        })
                        .with_size(px(12.)),
                    )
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
                self.action_button(
                    id,
                    Command::SetMain,
                    Key::SetMainEntry,
                    icon("pin").with_size(px(14.)),
                    cx,
                )
                .absolute()
                .right_0()
                .when(!selected, |d| {
                    d.invisible().group_hover("sidebar-row", |s| s.visible())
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
        let color = self.mode.surfaces().icon(outline_role(kind));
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
            .text_color(rgb(ui.text_secondary))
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
            self.action_button(
                id,
                Command::Copy,
                Key::CopySymbol,
                icon("copy").with_size(px(14.)),
                cx,
            )
            .w(px(24.))
            .when(self.model.active_list().state.selected != Some(id), |d| {
                d.invisible().group_hover("sidebar-row", |s| s.visible())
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
        let version = div()
            .h(px(20.))
            .line_height(px(18.))
            .border_1()
            .border_color(rgb(ui.border_subtle))
            .px(px(6.))
            .rounded(px(ROW_RADIUS))
            .bg(rgb(if pkg.cached() {
                self.mode.surfaces().active_bg(ui.bg_sidebar)
            } else {
                ui.bg_window
            }))
            .text_color(rgb(ui.text_primary))
            .text_size(px(11.))
            .child(pkg.version().to_string());
        line.child(title)
            .child(self.action_button(id, Command::CycleVersion, Key::PackageVersion, version, cx))
            .child(self.action_button(
                id,
                Command::Copy,
                Key::CopyImport,
                icon("copy").with_size(px(14.)),
                cx,
            ))
            .when(self.model.mode.is_some(), |d| {
                d.child(self.action_button(
                    id,
                    Command::Enter,
                    Key::InsertImport,
                    icon("insert-package").with_size(px(14.)),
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
    use super::{FileKind, IconRole, OUTLINE_FILTERS, Path, outline_role, page_digits};
    #[test]
    fn semantic_file_and_outline_roles() {
        use IconRole::*;
        for (name, main, role) in [
            ("main.typ", true, Teal),
            ("part.typ", false, Azure),
            ("a.BIB", false, Amber),
            ("a.pdf", false, Crimson),
            ("a.svg", false, Violet),
            ("a.PNG", false, Emerald),
            ("a.jpg", false, Emerald),
            ("a.webp", false, Emerald),
        ] {
            let path = Path::new(name);
            assert_eq!(FileKind::of(path).glyph(path, false, main).1, role);
        }
        assert_eq!(
            FileKind::Folder.glyph(Path::new("dir"), true, false).1,
            Sand
        );
        assert_eq!(
            OUTLINE_FILTERS.map(|(kind, _, _)| outline_role(kind)),
            [Blue, Emerald, Amber, Violet, Teal]
        );
    }
    #[test]
    fn page_column_reserves_digits_through_each_decimal_boundary() {
        assert_eq!(
            [0, 9, 10, 99, 100, 999, 1000, 3000].map(page_digits),
            [1, 1, 2, 2, 3, 3, 4, 4]
        );
    }
}
