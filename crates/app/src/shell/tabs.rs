//! Editor and attachment tabs share close, navigation and clipboard actions.
use super::*;
use chrome::icon;
use menus::{Command, ContextMenu, MenuRow};

use gpui_component::{ActiveTheme, VirtualListScrollHandle, h_virtual_list};
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

const TAB_INSET: f32 = 8.;
const TAB_SLOT: f32 = 16.;
const TAB_GAP: f32 = 6.;
const TAB_FONT: f32 = 13.;
const TAB_LIMIT: f32 = 260.;

fn fit_label(w: &Window, cx: &App, label: &str) -> (Pixels, SharedString) {
    // The two edges of the flex slot can snap independently.
    let fixed = px(2. * (TAB_INSET + TAB_SLOT + TAB_GAP) + 2. / w.scale_factor());
    let measure = |text: &str| fixed + surface::selectable_advance(w, cx, text, TAB_FONT);
    let width = measure(label);
    if width <= px(TAB_LIMIT) {
        return (width, label.to_owned().into());
    }
    // Keep the file suffix intact. Only long labels pay for the fitting search.
    let mut stem = label;
    let mut suffix = "";
    if let Some(ext) = Path::new(label).extension().and_then(|s| s.to_str()) {
        let (prefix, ending) = label.split_at(label.len() - ext.len() - 1);
        if measure(&format!("…{ending}")) <= px(TAB_LIMIT) {
            stem = prefix;
            suffix = ending;
        }
    }
    let ends: Vec<_> = stem.grapheme_indices(true).map(|(i, _)| i).collect();
    let fit = |end| format!("{}…{suffix}", &stem[..end]);
    let count = ends.partition_point(|&end| measure(&fit(end)) <= px(TAB_LIMIT));
    let end = ends
        .get(count.saturating_sub(1))
        .copied()
        .unwrap_or_default();
    (px(TAB_LIMIT), fit(end).into())
}

struct TabMeta {
    id: TabId,
    path: PathBuf,
    label: SharedString,
    display: SharedString,
    #[cfg(test)]
    layout: std::cell::RefCell<Option<TextLayout>>,
    hint: SharedString,
    dirty: bool,
    active: bool,
    width: Pixels,
}
impl Default for TabStrip {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            indices: HashMap::new(),
            invalid: true,
            scale: 0.,
            family: SharedString::default(),
            #[cfg(test)]
            rebuilds: 0,
            sizes: Rc::default(),
            scroll: VirtualListScrollHandle::new(),
            active: None,
        }
    }
}
pub(super) struct TabStrip {
    rows: Vec<TabMeta>,
    indices: HashMap<TabId, usize>,
    invalid: bool,
    scale: f32,
    family: SharedString,
    #[cfg(test)]
    pub(super) rebuilds: usize,
    sizes: Rc<Vec<Size<Pixels>>>,
    scroll: VirtualListScrollHandle,
    active: Option<TabId>,
}
impl TabStrip {
    pub(super) fn index(&self, id: TabId) -> Option<usize> {
        if self.invalid {
            return None;
        }
        self.indices.get(&id).copied()
    }
    pub(super) fn invalidate(&mut self) {
        self.invalid = true;
    }
    pub(super) fn dirty(&mut self, id: FileId, dirty: bool) {
        if let Some(&i) = self.indices.get(&TabId::Text(id)) {
            self.rows[i].dirty = dirty;
        }
    }
    fn activate(&mut self, active: Option<TabId>) {
        if self.active == active {
            return;
        }
        if let Some(&i) = self.active.and_then(|id| self.indices.get(&id)) {
            self.rows[i].active = false;
        }
        if let Some(&i) = active.and_then(|id| self.indices.get(&id)) {
            self.rows[i].active = true;
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
        self.active = active;
    }
}
impl Workbench {
    pub(super) fn refresh_tabs(&mut self, w: &Window, cx: &App) {
        // A dirty or active transition changes only chrome, never measured
        // content. Keep the same item widths and virtual-list geometry.
        let strip = &self.layout.tab_strip;
        let family = cx.theme().font_family.clone();
        if !strip.invalid && strip.scale == w.scale_factor() && strip.family == family {
            self.layout.tab_strip.activate(self.session.active);
            return;
        }
        let mut counts = HashMap::new();
        for (_, path) in self.tab_paths() {
            *counts.entry(path.file_name()).or_insert(0usize) += 1;
        }
        let rows = self
            .tab_paths()
            .enumerate()
            .map(|(i, (id, path))| {
                let filename = name(path);
                let label = if counts[&path.file_name()] > 1 {
                    path.strip_prefix(
                        self.session
                            .project
                            .as_ref()
                            .map_or(Path::new(""), |p| p.root()),
                    )
                    .unwrap_or(path)
                    .display()
                    .to_string()
                } else {
                    filename
                };
                let (width, display) = fit_label(w, cx, &label);
                TabMeta {
                    display,
                    #[cfg(test)]
                    layout: Default::default(),
                    id,
                    path: path.to_owned(),
                    label: label.into(),
                    hint: path.display().to_string().into(),
                    active: false,
                    dirty: self.session.tabs.get(i).is_some_and(|t| t.dirty(cx)),
                    width,
                }
            })
            .collect::<Vec<_>>();
        let strip = &mut self.layout.tab_strip;
        strip.invalid = false;
        strip.scale = w.scale_factor();
        strip.family = family;
        #[cfg(test)]
        {
            strip.rebuilds += 1;
        }
        strip.indices = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id, i))
            .collect();
        strip.active = None;
        strip.sizes = Rc::new(rows.iter().map(|r| size(r.width, px(28.))).collect());
        strip.rows = rows;
        strip.activate(self.session.active);
    }

    fn tab_paths(&self) -> impl Iterator<Item = (TabId, &Path)> {
        self.session
            .tabs
            .iter()
            .map(|t| (TabId::Text(t.id), t.path.as_path()))
            .chain(
                self.session
                    .media
                    .iter()
                    .map(|t| (TabId::Media(t.id), t.file.path.as_path())),
            )
    }
    pub(super) fn tab_action(&mut self, id: TabId, key: K, w: &mut Window, cx: &mut Cx) {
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
                self.session.close_queue = ids.into();
                self.close_next(w, cx)
            }
            K::CopyPath | K::CopyRelativePath => {
                let text = if key == K::CopyPath {
                    path.display().to_string()
                } else {
                    self.session
                        .project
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
        while let Some(tid) = self.session.close_queue.pop_front() {
            let dirty = self
                .session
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
        let strip = &self.layout.tab_strip;
        let list = h_virtual_list(
            cx.entity(),
            "visible-tabs",
            strip.sizes.clone(),
            |s, range, _, cx| range.map(|i| s.tab_item(i, cx)).collect(),
        )
        .track_scroll(&strip.scroll)
        .gap(px(4.))
        .w_full()
        .h(px(28.));
        row()
            .id("tabs")
            .debug_selector(|| "file-tabs".into())
            .w_full()
            .h(px(METRICS.toolbar_height))
            .relative()
            .flex_shrink_0()
            .px(px(typeditor_theme::contracts::PANE_PADDING_X))
            .bg(rgb(self.ui().bg_sidebar))
            .child(list)
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(rgb(self.ui().border_subtle)),
            )
    }
    pub(super) fn document_icon(&self, path: &Path) -> Div {
        let main = self
            .session
            .project
            .as_ref()
            .is_some_and(|p| path.strip_prefix(p.root()).unwrap_or(path) == p.main());
        typeditor_sidebar::panels::FileKind::document_icon(path, main, self.theme.mode())
    }

    fn tab_item(&self, i: usize, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        let th = self.theme;
        let meta = &self.layout.tab_strip.rows[i];
        let (id, active, dirty, path) = (meta.id, meta.active, meta.dirty, &meta.path);
        let label = if dirty {
            SharedString::from(format!("{} · {}", meta.label, self.t(K::Unsaved)))
        } else {
            meta.label.clone()
        };
        let hint = meta.hint.clone();
        let typ = project::is_typ(path);
        let palette = th.mode().surfaces();
        let text = StyledText::new(meta.display.clone());
        #[cfg(test)]
        meta.layout.replace(Some(text.layout().clone()));
        self.pill(("file", i), active)
            .w(meta.width)
            .debug_selector(move || format!("file-tab-{i}"))
            .group("file-tab")
            .aria_label(label)
            .py_0()
            .px(px(TAB_INSET))
            .border_0()
            .h(px(28.))
            .rounded(px(TAB_RADIUS))
            .font_family(self.layout.tab_strip.family.clone())
            .text_size(px(TAB_FONT))
            .gap(px(TAB_GAP))
            .when(active, |d| d.bg(rgb(palette.active_bg(ui.bg_sidebar))))
            .on_click(cx.listener(move |s, _, w, cx| s.select_tab(id, w, cx)))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |s, _, w, cx| s.close_selected(id, w, cx)),
            )
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .child(self.document_icon(path).size(px(TAB_SLOT)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(move || format!("file-label-{i}"))
                    .overflow_hidden()
                    .child(text),
            )
            .child(
                self.action(("close-tab", i), "", false, cx, move |s, w, cx| {
                    s.close_selected(id, w, cx)
                })
                .relative()
                .size(px(TAB_SLOT))
                .rounded(px(ROW_RADIUS))
                .px_0()
                .icon_hint(self.t(K::CloseTab))
                .when(dirty, |d| {
                    d.child(
                        div()
                            .absolute()
                            .group_hover("file-tab", |d| d.invisible())
                            .child(icon("dirty", TAB_SLOT, ui.text_secondary)),
                    )
                })
                .child(
                    div()
                        .flex()
                        .when(!active || dirty, |d| {
                            d.invisible().group_hover("file-tab", |d| d.visible())
                        })
                        .child(icon("x", 11., ui.text_secondary)),
                ),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    w.prevent_default();
                    let items = [
                        (K::CloseTab, "x"),
                        (K::CloseOthers, "circle-x"),
                        (K::CloseAll, "collapse-all"),
                        (K::CopyPath, "copy"),
                        (K::CopyRelativePath, "link"),
                        (K::RevealInFileManager, "folder-open"),
                        (K::SetAsMainEntry, "pin"),
                        (K::JumpToPreview, "preview"),
                    ]
                    .map(|(key, glyph)| {
                        MenuRow::new(s.t(key), Some(glyph), Command::Tab(id, key))
                            .divider(matches!(key, K::CopyPath | K::SetAsMainEntry))
                            .enabled(
                                !matches!((key, id), (K::JumpToPreview, TabId::Media(_)))
                                    && (key != K::SetAsMainEntry || typ),
                            )
                    });
                    s.open_menu(ContextMenu::new(e.position, items), w, cx);
                }),
            )
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[std::prelude::v1::test]
fn shaped_tab_text_fits_across_selection_dirtiness_paths_and_dpi() {
    use super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Document");
    v.simulate_resize(size(px(2400.), px(900.)));
    let inspect = |v: &mut VisualTestContext, i: usize, selector, expected: &str| {
        let slot = v.debug_bounds(selector).expect("tab label");
        v.update(|w, cx| {
            let meta = &shell.read(cx).layout.tab_strip.rows[i];
            let layout = meta.layout.borrow();
            let layout = layout.as_ref().expect("rendered label");
            let actual = layout.text().replace('\\', "/");
            if expected.is_empty() {
                assert!(actual.ends_with("….typ"), "{actual}");
                assert_eq!(meta.width, px(TAB_LIMIT));
            } else {
                assert_eq!(actual, expected);
            }
            let lines = layout.line_layouts();
            assert_eq!(lines.len(), 1);
            assert!(
                lines[0].unwrapped_layout.width <= slot.size.width,
                "{actual}: {slot:?}"
            );
            assert_eq!(shell.read(cx).layout.tab_strip.scale, w.scale_factor());
        });
    };
    for scale in [1., 1.25, 1.5, 2.] {
        v.simulate_scale_factor_change(scale);
        v.run_until_parked();
        inspect(&mut v, 0, "file-label-0", "main.typ");
    }
    v.simulate_scale_factor_change(1.25);
    v.run_until_parked();
    let width = v.debug_bounds("file-tab-0").unwrap().size.width;
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.layout.tab_strip.dirty(s.session.tabs[0].id, true);
            cx.notify();
            assert_eq!(w.scale_factor(), 1.25);
        })
    });
    v.run_until_parked();
    inspect(&mut v, 0, "file-label-0", "main.typ");
    assert_eq!(v.debug_bounds("file-tab-0").unwrap().size.width, width);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            for path in ["文稿.pdf", "a/report.pdf", "b/report.pdf"] {
                s.open_attachment(
                    media::Attachment {
                        path: dir.0.join(path),
                        bytes: 1,
                        kind: media::Kind::Pdf,
                    },
                    w,
                    cx,
                );
            }
        })
    });
    v.run_until_parked();
    inspect(&mut v, 0, "file-label-0", "main.typ");
    assert_eq!(v.debug_bounds("file-tab-0").unwrap().size.width, width);
    inspect(&mut v, 1, "file-label-1", "文稿.pdf");
    inspect(&mut v, 2, "file-label-2", "a/report.pdf");
    inspect(&mut v, 3, "file-label-3", "b/report.pdf");
    let path = dir.0.join(format!("{}.typ", "chapter".repeat(12)));
    std::fs::write(&path, "Long").unwrap();
    v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(path, None, w, cx)));
    v.run_until_parked();
    inspect(&mut v, 1, "file-label-1", "");
    app.quit();
}
