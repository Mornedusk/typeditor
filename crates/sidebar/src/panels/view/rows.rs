use super::*;
use gpui_component::{
    Icon,
    menu::{ContextMenuExt, PopupMenuItem},
};
use typeditor_core::contracts::OutlineKind;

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
        let indent = (row.depth as f32 * 18.).min((self.model.placement().width - 160.).max(0.));
        let pad = 4. + inset_padding(window.scale_factor());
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
            .when(selected && !current, |d| {
                d.bg(rgb(if focused {
                    ui.accent_selected
                } else if self.dark {
                    0x33353B
                } else {
                    0xE9EAEE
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
                            .left(px(x + pad + 12.))
                            .top(px(-1.))
                            .w(px(1.))
                            .h(px(if continues { 24. } else { 12. }))
                            .bg(rgb(ui.border_strong))
                    })
                }));
        }
        if row.has_children {
            let open = list.open(id);
            line = line.child(
                div()
                    .id(("disclosure", id.0))
                    .debug_selector(|| format!("disclose-{}", row.title))
                    .rounded(px(ROW_RADIUS))
                    .hover(move |s| s.bg(rgb(ui.accent_selected)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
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
                let absolute = path.clone();
                let directory = if *kind == FileKind::Folder {
                    path.clone()
                } else {
                    path.parent().unwrap_or(path).to_owned()
                };
                let mask = file_icon(*kind, list.open(id), main, path);
                let path = path.to_string_lossy().into_owned();
                line = line
                    .child(mask.text_color(rgb(match kind {
                        FileKind::Folder => {
                            if self.dark {
                                0xCED0D6
                            } else {
                                0x6C707E
                            }
                        }
                        FileKind::Typst => ui.accent_fg,
                        FileKind::Bibliography => {
                            if self.dark {
                                0x71A1FE
                            } else {
                                0x2F5EB9
                            }
                        }
                        FileKind::Image => {
                            if self.dark {
                                0x548AF7
                            } else {
                                0x3574F0
                            }
                        }
                        FileKind::Pdf => {
                            if self.dark {
                                0xF06A6C
                            } else {
                                0xD9383A
                            }
                        }
                        FileKind::Attachment => ui.text_muted,
                    })))
                    .child(title)
                    .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx));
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
                } else if *dependency && !main {
                    let hint = self.text(Key::Dependency);
                    line = line.child(
                        div()
                            .id(("dependency", id.0))
                            .flex()
                            .text_color(rgb(ui.text_primary))
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                            .child(icon("link")),
                    );
                }
                if *kind == FileKind::Typst {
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
                            PopupMenuItem::new(sidebar.text(key))
                                .icon(icon(match key {
                                    Key::SetMainEntry => "pin",
                                    Key::CollapseAll => "collapse-all",
                                    Key::CopyRelativePath => "copy",
                                    Key::ToggleFolder => "expand-selected",
                                    _ => "external",
                                }))
                                .on_click(move |_, w, cx| {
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
                        let create = |folder: bool| {
                            let weak = weak.clone();
                            let directory = directory.clone();
                            PopupMenuItem::new(sidebar.text(if folder {
                                Key::NewFolder
                            } else {
                                Key::NewFile
                            }))
                            .icon(icon(if folder { "new-folder" } else { "new-file" }))
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(SidebarEvent::NewItem {
                                        directory: directory.clone(),
                                        folder,
                                    })
                                });
                            })
                        };
                        let value = absolute.display().to_string();
                        menu.separator()
                            .item(create(false))
                            .item(create(true))
                            .separator()
                            .item(
                                PopupMenuItem::new(sidebar.text(Key::CopyPath))
                                    .icon(icon("copy"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            value.clone(),
                                        ))
                                    }),
                            )
                            .item(item(Key::CopyRelativePath, Command::Copy))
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
                            .text_color(rgb(ui.text_primary))
                            .child(glyph.clone()),
                    )
                    .child(title)
                    .child(self.action_button(id, Command::Copy, Key::CopySymbol, icon("copy"), cx))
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
                    .child(self.action_button(id, Command::Copy, Key::CopyImport, icon("copy"), cx))
                    .when(self.model.mode.is_some(), |d| {
                        d.child(self.action_button(
                            id,
                            Command::Enter,
                            Key::InsertImport,
                            icon("zoom-in"),
                            cx,
                        ))
                    });
            }
        }
        line.into_any_element()
    }
}
