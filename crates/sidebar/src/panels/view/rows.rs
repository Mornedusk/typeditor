use super::*;
use gpui_component::{
    Icon,
    menu::{ContextMenuExt, PopupMenuItem},
};
use typeditor_core::contracts::OutlineKind;

// Inline monochrome artwork also works in hosts with no icon asset source.
fn icon(path: &'static str) -> Icon {
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="{path}"/></svg>"#
    );
    Icon::default().data(svg.as_bytes()).with_size(px(16.))
}

const PIN: &str = "M8 3h8l-1 8 4 4H5l4-4zM12 15v7";
const LINK: &str = "M9 15l6-6M8 11l-3 3a4 4 0 0 0 6 6l3-3M16 13l3-3a4 4 0 0 0-6-6l-3 3";
const COPY: &str = "M9 9h11v12H9zM5 16H3V3h11v2";
const INSERT: &str = "M12 5v14M5 12h14";
const DOWN: &str = "M5 9l7 7 7-7";
const RIGHT: &str = "M9 5l7 7-7 7";

pub(super) fn pin_icon() -> Icon {
    icon(PIN)
}

pub(super) fn collapse_icon() -> Icon {
    icon("M8 3h13v13M3 8h13v13H3zM6 14.5h7")
}

fn file_icon(kind: FileKind, open: bool) -> Icon {
    icon(match kind {
        FileKind::Folder if open => "M3 18V5h7l2 3h8v3M2 20l4-9h17l-4 9z",
        FileKind::Folder => "M2 6h8l2 2h10v12H2z",
        FileKind::Typst => "M4 4h16v4m-8-4v16m-4 0h8M4 4v4",
        FileKind::Bibliography => "M12 6Q8 3 2 5v14q6-2 10 1 4-3 10-1V5q-6-2-10 1v14",
        FileKind::Image => "M3 3h18v18H3zM3 17l6-6 4 4 3-3 5 5M15 7h1",
        FileKind::Pdf => "M5 2h10l4 4v16H5zM8 17q7-12 4-10t4 9q-8-3-8 1",
        FileKind::Attachment => {
            "M20 12l-9 9a6 6 0 0 1-8-8l10-10a4 4 0 0 1 6 6L9 19a2 2 0 0 1-3-3l9-9"
        }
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
            .hover(move |s| s.bg(rgb(ui.accent_selected)).text_color(rgb(ui.accent_fg)))
            .tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx))
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                s.perform(Some(id), cmd, w, cx);
            }))
            .child(child)
    }

    pub(super) fn render_row(&self, row: &Row, window: &Window, cx: &Context<Self>) -> AnyElement {
        let id = row.id;
        let ui = self.ui;
        let list = self.model.active_list();
        let tab = self.model.active;
        let selected = list.state.selected == Some(id);
        let focused = selected && self.focus.contains_focused(window, cx);
        let current = tab == SidebarTab::Outline && self.model.highlighted() == Some(id);
        let name = if tab == SidebarTab::Packages {
            row.title.strip_prefix("@preview/").unwrap_or(&row.title)
        } else {
            &row.title
        };
        let tree = matches!(tab, SidebarTab::Files | SidebarTab::Outline);
        let title = div()
            .truncate()
            .min_w_0()
            .flex_1()
            .when(tree, |d| d.mx(px(4.)))
            .child(name.to_owned());
        let indent = (row.depth as f32 * 12.).min((self.model.placement().width - 160.).max(0.));
        let pad = inset_padding(window.scale_factor());
        let mut line = div()
            .id(("sidebar-row", id.0))
            .group("sidebar-row")
            .flex()
            .items_center()
            .w_full()
            .h(px(Self::height(tab)))
            .when(!tree, |d| d.gap(px(4.)))
            .pl(px(indent + pad))
            .pr(px(pad))
            .rounded(px(ROW_RADIUS))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .when(current, |d| {
                d.bg(rgb(ui.accent_selected))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(selected && !current, |d| d.bg(rgb(ui.bg_elevated)))
            .when(selected || current, |d| {
                d.border_color(rgb(ui.border_subtle))
            })
            .when(focused, |d| d.border_color(rgb(ui.accent_fg)))
            .when(!current, |d| d.hover(move |s| s.bg(rgb(ui.bg_elevated))))
            .on_click(cx.listener(move |s, _, w, cx| s.perform(Some(id), Command::Enter, w, cx)));
        if tab == SidebarTab::Files {
            line = line
                .relative()
                .children(list.guides(id).filter_map(|(depth, continues)| {
                    let x = depth as f32 * 12.;
                    (x < indent).then(|| {
                        div()
                            .absolute()
                            .left(px(x + pad + 12.))
                            .top(px(-1.))
                            .w(px(1.))
                            .h(px(if continues { 26. } else { 13. }))
                            .bg(rgb(ui.border_strong))
                    })
                }));
        }
        if row.has_children {
            let open = list.open(id);
            line = line.child(
                div()
                    .id(("disclosure", id.0))
                    .rounded(px(ROW_RADIUS))
                    .hover(move |s| s.bg(rgb(ui.accent_selected)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .flex_shrink_0()
                    .text_color(rgb(ui.text_muted))
                    .child(icon(if open { DOWN } else { RIGHT }))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        w.focus(&s.focus, cx);
                        s.update_model(cx, |m| {
                            m.select(id);
                            m.toggle_row(id);
                        });
                    })),
            );
        } else if tree {
            line = line.child(div().w(px(24.)).flex_shrink_0());
        }
        match &row.kind {
            RowKind::File {
                kind,
                path,
                dependency,
            } => {
                let main = self.model.main() == Some(path);
                let path = path.to_string_lossy().into_owned();
                line = line
                    .child(file_icon(*kind, list.open(id)).text_color(rgb(match kind {
                        FileKind::Folder => ui.diagnostic_warning,
                        FileKind::Typst => ui.accent_fg,
                        FileKind::Bibliography => self.violet,
                        FileKind::Image => ui.diagnostic_success,
                        FileKind::Pdf => ui.diagnostic_error,
                        FileKind::Attachment => ui.text_muted,
                    })))
                    .child(title)
                    .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx));
                if row.has_children
                    && !list.open(id)
                    && let Some(node) = list.get(id)
                {
                    line = line.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(ui.text_muted))
                            .child(node.child_count.to_string()),
                    );
                }
                if *dependency && !main {
                    let hint = self.text(Key::Dependency);
                    line = line.child(
                        div()
                            .id(("dependency", id.0))
                            .flex()
                            .text_color(rgb(ui.accent_fg))
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                            .child(icon(LINK)),
                    );
                }
                if *kind == FileKind::Typst {
                    let key = if main {
                        Key::MainEntry
                    } else {
                        Key::SetMainEntry
                    };
                    line = line.child(
                        self.action_button(id, Command::SetMain, key, icon(PIN), cx)
                            .when(main, |d| {
                                d.text_color(rgb(ui.accent_fg)).bg(rgb(ui.accent_selected))
                            })
                            .when(!selected && !main, |d| {
                                d.invisible().group_hover("sidebar-row", |s| s.visible())
                            }),
                    );
                }
                let kind = *kind;
                let weak = cx.weak_entity();
                return line
                    .context_menu(move |menu, _, cx| {
                        let Some(view) = weak.upgrade() else {
                            return menu;
                        };
                        let sidebar = view.read(cx);
                        let item = |key, command| {
                            let weak = weak.clone();
                            PopupMenuItem::new(sidebar.text(key)).on_click(move |_, w, cx| {
                                let _ = weak.update(cx, |s, cx| {
                                    if s.model.active == SidebarTab::Files {
                                        s.perform(Some(id), command, w, cx)
                                    }
                                });
                            })
                        };
                        let menu = menu.item(item(
                            if kind == FileKind::Folder {
                                Key::ToggleFolder
                            } else {
                                Key::Open
                            },
                            Command::Enter,
                        ));
                        let menu = if kind == FileKind::Typst {
                            menu.item(item(Key::SetMainEntry, Command::SetMain))
                        } else {
                            menu
                        };
                        menu.item(item(Key::CopyRelativePath, Command::Copy))
                            .item(item(Key::RevealInFileManager, Command::Reveal))
                            .separator()
                            .item(item(Key::CollapseAll, Command::CollapseAll))
                    })
                    .into_any_element();
            }
            RowKind::Outline {
                kind,
                level,
                position,
                ..
            } => {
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
                    .child(title)
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx));
                let page = position
                    .map(|p| p.page_1based.to_string())
                    .unwrap_or_else(|| self.text(Key::Unmeasured));
                let badge = div()
                    .border_1()
                    .border_color(rgb(ui.border_subtle))
                    .rounded(px(ROW_RADIUS))
                    .px(px(5.))
                    .bg(rgb(ui.bg_window))
                    .text_size(px(11.))
                    .child(page);
                let key = if self.model.chapters.stale || position.is_none() {
                    Key::WaitingForLayout
                } else {
                    Key::JumpToPreview
                };
                line = line.child(
                    self.action_button(id, Command::Preview, key, badge, cx)
                        .min_w(px(40.)),
                );
            }
            RowKind::Symbol { glyph } => {
                let hint = self.text(if self.model.mode.is_some() {
                    Key::InsertSymbol
                } else {
                    Key::CopySymbol
                });
                line = line
                    .child(
                        div()
                            .w(px(28.))
                            .text_center()
                            .text_size(px(18.))
                            .text_color(rgb(ui.accent_fg))
                            .child(glyph.clone()),
                    )
                    .child(title)
                    .child(self.action_button(id, Command::Copy, Key::CopySymbol, icon(COPY), cx))
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx));
            }
            RowKind::Package(pkg) => {
                let status = if pkg.cached() {
                    Key::CachedPackages
                } else {
                    Key::DownloadRequired
                };
                let hint = format!("{} · {}", pkg.import(), self.text(status));
                line = line.tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx));
                let title = if pkg.cached() {
                    title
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
                line = line
                    .child(title)
                    .child(self.action_button(
                        id,
                        Command::CycleVersion,
                        Key::PackageVersion,
                        version,
                        cx,
                    ))
                    .child(self.action_button(id, Command::Copy, Key::CopyImport, icon(COPY), cx))
                    .when(self.model.mode.is_some(), |d| {
                        d.child(self.action_button(
                            id,
                            Command::Enter,
                            Key::InsertImport,
                            icon(INSERT),
                            cx,
                        ))
                    });
            }
        }
        line.into_any_element()
    }
}
