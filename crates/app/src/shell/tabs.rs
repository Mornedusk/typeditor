//! Editor and attachment tabs share close, navigation and clipboard actions.
use super::*;
use chrome::icon;
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};

impl Workbench {
    fn tab_paths(&self) -> impl Iterator<Item = (TabId, &Path)> {
        self.tabs
            .iter()
            .map(|t| (TabId::Text(t.id), t.path.as_path()))
            .chain(
                self.media
                    .iter()
                    .map(|t| (TabId::Media(t.id), t.file.path.as_path())),
            )
    }
    fn tab_action(&mut self, id: TabId, key: K, w: &mut Window, cx: &mut Cx) {
        let Some(path) = self
            .tab_paths()
            .find_map(|(tid, path)| (tid == id).then(|| path.to_owned()))
        else {
            return;
        };
        match key {
            K::CloseTab => self.close_selected(id, w, cx),
            K::CloseOthers | K::CloseAll => {
                let ids = self
                    .tab_paths()
                    .map(|(tid, _)| tid)
                    .filter(|tid| key == K::CloseAll || *tid != id)
                    .collect::<Vec<_>>();
                self.close_queue = ids.into();
                self.close_next(w, cx)
            }
            K::CopyPath | K::CopyRelativePath => {
                let text = if key == K::CopyPath {
                    path.display().to_string()
                } else {
                    self.project
                        .as_ref()
                        .and_then(|p| path.strip_prefix(p.root()).ok())
                        .unwrap_or(&path)
                        .display()
                        .to_string()
                        .replace('\\', "/")
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
            K::RevealInFileManager => work(
                w,
                cx,
                move || typeditor_sidebar::panels::reveal(&path),
                |s, r, _, cx| {
                    if let Err(e) = r {
                        s.notify_error(K::OpenFailed, e, cx)
                    }
                },
            ),
            K::SetAsMainEntry => self.intent(AppIntent::SetMainEntry(path), w, cx),
            K::JumpToPreview => {
                self.select_tab(id, w, cx);
                self.jump_to_preview(w, cx)
            }
            _ => {}
        }
    }
    pub(super) fn close_next(&mut self, w: &mut Window, cx: &mut Cx) {
        while let Some(tid) = self.close_queue.pop_front() {
            let dirty = self
                .tabs
                .iter()
                .any(|t| TabId::Text(t.id) == tid && (t.dirty(cx) || t.conflict));
            self.close_selected(tid, w, cx);
            if dirty {
                break;
            }
        }
    }
    pub(super) fn tabs(&self, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        let th = self.theme;
        row()
            .id("tabs")
            .debug_selector(|| "file-tabs".into())
            .w_full()
            .h(px(METRICS.toolbar_height))
            .border_b_1()
            .border_color(rgb(ui.border_subtle))
            .flex_shrink_0()
            .gap(px(4.))
            .px(px(4.))
            .bg(rgb(ui.bg_sidebar))
            .overflow_x_scroll()
            .children(self.tab_paths().enumerate().map(|(i, (id, path))| {
                let active = self.active == Some(id);
                let dirty = self.tabs.get(i).is_some_and(|t| t.dirty(cx));
                let hint = path.display().to_string();
                let label = if dirty {
                    format!("{} · {}", name(path), self.t(K::Unsaved))
                } else {
                    name(path)
                };
                let typ = project::is_typ(path);
                let (glyph, color) = match path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "typ" => ("file-typst", ui.accent_fg),
                    "bib" | "yaml" | "yml" => ("file-bib", th.link()),
                    "pdf" => ("file-pdf", th.pdf_fg()),
                    "svg" => ("file-svg", th.image_fg()),
                    "md" => ("file-md", th.icon_fg()),
                    "json" => ("file-json", th.icon_fg()),
                    "toml" => ("file-toml", th.icon_fg()),
                    _ if media::Kind::of(path) == Some(media::Kind::Image) => {
                        ("file-png", th.image_fg())
                    }
                    _ => ("file-generic", th.icon_fg()),
                };
                let weak = cx.weak_entity();
                self.pill(("file", i), active)
                    .debug_selector(move || format!("file-tab-{i}"))
                    .group("file-tab")
                    .aria_label(label)
                    .py_0()
                    .pr(px(2.))
                    .gap(px(6.))
                    .when(active && !self.window_active, |d| {
                        d.bg(rgb(th.tab_inactive_bg()))
                            .border_color(rgb(ui.border_strong))
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.select_tab(id, w, cx)))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |s, _, w, cx| s.close_selected(id, w, cx)),
                    )
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .child(icon(glyph, 14., color))
                    .child(div().truncate().max_w(px(260.)).child(name(path)))
                    .child(
                        self.action(("close-tab", i), "", false, cx, move |s, w, cx| {
                            s.close_selected(id, w, cx)
                        })
                        .relative()
                        .w(px(16.))
                        .h(px(20.))
                        .mr(px(2.))
                        .rounded(px(4.))
                        .px_0()
                        .aria_label(self.t(K::CloseTab))
                        .when(dirty && !active, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .group_hover("file-tab", |d| d.invisible())
                                    .child(icon("dirty", 16., ui.text_secondary)),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .when(!active, |d| {
                                    d.invisible().group_hover("file-tab", |d| d.visible())
                                })
                                .child(icon("x", 11., ui.text_secondary)),
                        ),
                    )
                    .context_menu(move |mut m, _, cx| {
                        let Some(shell) = weak.upgrade() else {
                            return m;
                        };
                        let view = shell.read(cx);
                        for (key, glyph) in [
                            (K::CloseTab, "x"),
                            (K::CloseOthers, "circle-x"),
                            (K::CloseAll, "collapse-all"),
                            (K::CopyPath, "copy"),
                            (K::CopyRelativePath, "link"),
                            (K::RevealInFileManager, "folder-open"),
                            (K::SetAsMainEntry, "pin"),
                            (K::JumpToPreview, "preview"),
                        ] {
                            if key == K::CopyPath || key == K::SetAsMainEntry {
                                m = m.separator()
                            }
                            let weak = weak.clone();
                            m = m.item(
                                PopupMenuItem::new(view.t(key))
                                    .icon(
                                        gpui_component::Icon::default()
                                            .path(format!("icons/{glyph}.svg")),
                                    )
                                    .disabled(
                                        (key == K::SetAsMainEntry && !typ)
                                            || (key == K::JumpToPreview
                                                && matches!(id, TabId::Media(_))),
                                    )
                                    .on_click(move |_, w, cx| {
                                        let _ =
                                            weak.update(cx, |s, cx| s.tab_action(id, key, w, cx));
                                    }),
                            );
                        }
                        m
                    })
            }))
    }
}
