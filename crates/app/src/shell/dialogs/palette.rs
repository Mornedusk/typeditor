use super::shortcuts::{SHORTCUTS, keys};
use crate::shell::{title::CONTEXTUAL_COMMANDS, *};
use std::sync::atomic::{AtomicU64, Ordering};
use typeditor_core::compiler::SearchHit;

#[derive(Default, Clone)]
enum Cursor {
    #[default]
    Start,
    File(PathBuf, usize),
    Index(usize),
}

#[derive(Clone)]
enum Hit {
    About,
    Replace,
    File(PathBuf),
    Source(PathBuf, usize, BuildId),
    Command(K),
    Reference(String),
}
#[derive(Default)]
pub(in crate::shell) struct Palette {
    generation: Arc<AtomicU64>,
    pub(super) main: bool,
    selected: usize,
    rows: Vec<PaletteRow>,
    scroll: UniformListScrollHandle,
    pages: Vec<Cursor>,
    next: Option<Cursor>,
}

impl Palette {
    pub(super) fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn step(&mut self, down: bool) {
        let last = self.rows.len().saturating_sub(1);
        self.selected = if down {
            (self.selected + 1).min(last)
        } else {
            self.selected.saturating_sub(1)
        };
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
    }
}

const PAGE_SIZE: usize = 100;
type PaletteRow = (String, String, Hit);
fn command_hits(
    rows: &mut Vec<PaletteRow>,
    tr: &I18nBundle,
    about: String,
    q: &str,
    unavailable: &[Option<K>],
) {
    for k in [
        K::NewFile,
        K::WelcomeNewProject,
        K::OpenFile,
        K::OpenFolder,
        K::Save,
        K::Compile,
        K::StopCompile,
        K::ExportPdf,
        K::ExportPng,
        K::ExportSvg,
        K::FormatDocument,
        K::ToggleDarkPaper,
        K::SwitchMainEntry,
        K::JumpToPage,
        K::JumpToPreview,
        K::GoToLine,
        K::InsertSymbol,
        K::SwitchTheme,
        K::Settings,
        K::ToggleDrawer,
        K::ToggleSidebar,
        K::Search,
        K::SearchInFiles,
        K::ReplaceInFiles,
    ]
    .into_iter()
    .chain(CONTEXTUAL_COMMANDS)
    {
        if !unavailable.contains(&Some(k))
            && (fuzzy(tr.text(k), q) || (CONTEXTUAL_COMMANDS.contains(&k) && fuzzy(k.en_us(), q)))
        {
            let hint = SHORTCUTS
                .iter()
                .find(|(key, _)| *key == k)
                .map_or_else(|| tr.text(K::Commands).into(), |(_, s)| keys(s));
            rows.push((tr.text(k).into(), hint, Hit::Command(k)));
        }
    }
    let replace = tr.text(K::Replace);
    if fuzzy(replace, q) {
        rows.push((replace.into(), keys("Ctrl+H"), Hit::Replace));
    }
    if fuzzy(&about, q) || fuzzy(K::About.en_us(), q) {
        rows.push((about, tr.text(K::Commands).into(), Hit::About));
    }
}
fn index_hit(
    index: &typeditor_core::compiler::SearchIndex,
    p: &BuildPublication,
    tr: &I18nBundle,
    root: &Path,
    hit: &SearchHit,
) -> Option<PaletteRow> {
    Some(match hit {
        SearchHit::Outline(i) => {
            let entry = &index.outline[*i];
            let src = p.source_map.get(&entry.file_id)?;
            let path = src.path.strip_prefix(root).unwrap_or(&src.path).display();
            (
                entry.title.clone(),
                format!(
                    "{path}  {}",
                    entry
                        .page
                        .map_or_else(|| tr.text(K::Unmeasured).into(), |n| n.to_string())
                ),
                Hit::Source(src.path.clone(), entry.byte_offset, p.id),
            )
        }
        SearchHit::Bibliography { key, title } => (
            format!("@{key}"),
            title.clone().unwrap_or_default(),
            Hit::Reference(key.clone()),
        ),
        _ => return None,
    })
}
pub(in crate::shell) fn fuzzy(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    let mut chars = text.chars();
    query
        .trim()
        .to_lowercase()
        .chars()
        .all(|c| chars.any(|k| k == c))
}

impl Workbench {
    pub(in crate::shell) fn search(&mut self, w: &mut Window, cx: &mut Cx) {
        self.overlay.palette.pages.clear();
        self.search_page(w, cx)
    }
    fn search_page(&mut self, w: &mut Window, cx: &mut Cx) {
        let query = self.overlay.input.read(cx).value().to_string();
        let tr = self.tr.clone();
        let about = self.t(K::About);
        let cursor = self
            .overlay
            .palette
            .pages
            .last()
            .cloned()
            .unwrap_or_default();
        let (root, files, index, pubn) = if let Some(p) = &self.session.project {
            (
                p.root().to_owned(),
                (!matches!(cursor, Cursor::Index(_))).then(|| p.tree.clone()),
                p.compiler.search_index(p.wanted).ok(),
                p.latest.clone(),
            )
        } else {
            (PathBuf::new(), None, None, None)
        };
        let generation = self.overlay.palette.generation.clone();
        let serial = generation.fetch_add(1, Ordering::Relaxed) + 1;
        let main = self.overlay.palette.main;
        let unavailable = self.unavailable_contextual_commands(cx);
        self.overlay.palette.rows.clear();
        self.overlay.palette.selected = 0;
        self.overlay.palette.next = None;
        self.overlay
            .palette
            .scroll
            .scroll_to_item(0, ScrollStrategy::Top);
        work(
            w,
            cx,
            move || {
                let (prefix, q) = match query.chars().next() {
                    Some(c @ ('/' | '#' | '@' | '>')) => (c, &query[1..]),
                    _ => (' ', query.as_str()),
                };
                let mut rows = vec![];
                let cancelled = || generation.load(Ordering::Relaxed) != serial;
                if cancelled() {
                    return (rows, None);
                }
                if matches!(cursor, Cursor::Start) && !main && matches!(prefix, ' ' | '>') {
                    command_hits(&mut rows, &tr, about, q, &unavailable);
                }
                if !matches!(cursor, Cursor::Index(_))
                    && (main || matches!(prefix, ' ' | '/'))
                    && let Some(tree) = files
                {
                    let (dir, offset) = match &cursor {
                        Cursor::File(d, i) => (d.clone(), *i),
                        _ => (PathBuf::new(), 0),
                    };
                    for (folder, i, path) in tree.files_from(dir, offset) {
                        if cancelled() {
                            return (vec![], None);
                        }
                        if main && !path.extension().is_some_and(|e| e == "typ") {
                            continue;
                        }
                        let rel = path
                            .strip_prefix(&root)
                            .unwrap_or(path)
                            .display()
                            .to_string();
                        if fuzzy(&rel, q) {
                            if rows.len() == PAGE_SIZE {
                                return (rows, Some(Cursor::File(folder.clone(), i)));
                            }
                            rows.push((
                                rel,
                                tr.text(K::SidebarFiles).into(),
                                Hit::File(path.clone()),
                            ));
                        }
                    }
                }
                if !main
                    && prefix != '>'
                    && prefix != '/'
                    && let (Some(index), Some(p)) = (index, pubn)
                {
                    let mut offset = if let Cursor::Index(i) = cursor { i } else { 0 };
                    loop {
                        if cancelled() {
                            return (vec![], None);
                        }
                        // Peek past a full page: a nonempty cursor may still
                        // have no hits for the query, so don't offer a blank page.
                        let limit = (PAGE_SIZE - rows.len()).max(1);
                        let (hits, next) = index.search_cursor(&query, false, offset, limit);
                        for hit in &hits {
                            let Some(row) = index_hit(&index, &p, &tr, &root, hit) else {
                                continue;
                            };
                            if rows.len() == PAGE_SIZE {
                                return (rows, Some(Cursor::Index(offset)));
                            }
                            rows.push(row);
                        }
                        let Some(i) = next else {
                            break;
                        };
                        offset = i;
                    }
                }
                (rows, None)
            },
            move |s, (mut rows, next), _, cx| {
                if s.overlay.palette.generation.load(Ordering::Relaxed) == serial {
                    rows.retain(|(_, _, hit)| {
                        !matches!(hit, Hit::Command(k) if !s.contextual_command_available(*k, cx))
                    });
                    s.overlay.palette.next = next;
                    s.overlay.palette.rows = rows;
                    cx.notify()
                }
            },
        )
    }
    fn select_hit(&mut self, i: usize, main: bool, w: &mut Window, cx: &mut Cx) {
        let Some((_, _, hit)) = self.overlay.palette.rows.get(i).cloned() else {
            return;
        };
        if matches!(hit, Hit::Command(key) if !self.contextual_command_available(key, cx)) {
            self.search(w, cx);
            return;
        }
        self.dismiss(w, cx);
        match hit {
            Hit::About => self.menu_command(&title::MenuCommand::About, w, cx),
            Hit::File(path) if main || self.overlay.palette.main => {
                self.intent(AppIntent::SetMainEntry(path), w, cx)
            }
            Hit::File(path) => self.navigate(path, None, w, cx),
            Hit::Source(path, byte, id)
                if self
                    .session
                    .project
                    .as_ref()
                    .is_some_and(|p| p.wanted == id) =>
            {
                self.navigate(path, Some(byte), w, cx)
            }
            Hit::Source(..) => self.notify_error(K::WaitingForLayout, "", cx),
            Hit::Reference(key) => self.intent(AppIntent::InsertText(format!("@{key}")), w, cx),
            Hit::Command(k) => self.command(k, w, cx),
            Hit::Replace => self.show_find(true, w, cx),
        }
    }
    pub(super) fn confirm_palette(&mut self, w: &mut Window, cx: &mut Cx) {
        self.select_hit(self.overlay.palette.selected, false, w, cx)
    }

    fn palette_rows(
        &mut self,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut Cx,
    ) -> Vec<Stateful<Div>> {
        let ui = self.ui();
        range.map(|i| {
            let (label,hint,hit) = &self.overlay.palette.rows[i];
            let is_typ = !self.overlay.palette.main && matches!(hit, Hit::File(path) if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("typ")));
            menus::MenuRow::frame(("result",i),self.theme,i == self.overlay.palette.selected)
                .mx(px(ROW_INSET)).cursor_pointer()
                .on_click(cx.listener(move |s, _, w, cx| s.select_hit(i,false,w,cx)))
                .child(div().flex_1().truncate().child(label.clone()))
                .child(div().max_w(px(220.)).truncate().text_color(rgb(ui.text_muted)).child(hint.clone()))
                .when(is_typ, |d| d.child(self.action(("choose-main",i),self.t(K::SetMainEntry),false,cx,move |s, w, cx| s.select_hit(i,true,w,cx))))
        }).collect()
    }

    pub(super) fn palette_body(&self, w: &Window, cx: &mut Cx) -> Div {
        let len = self.overlay.palette.rows.len();
        let max_height = (f32::from(content_bounds(w).size.height) - 240.).clamp(96., 352.);
        let results = uniform_list("palette-list", len, cx.processor(Self::palette_rows))
            .track_scroll(&self.overlay.palette.scroll)
            .w_full()
            .h(px((len as f32 * 32.).min(max_height)));
        let pagination = row()
            .when(!self.overlay.palette.pages.is_empty(), |d| {
                d.child(self.action(
                    "previous",
                    self.t(K::PreviousPage),
                    false,
                    cx,
                    |s, w, cx| {
                        s.overlay.palette.pages.pop();
                        s.search_page(w, cx)
                    },
                ))
            })
            .when(self.overlay.palette.next.is_some(), |d| {
                d.child(
                    self.action("more", self.t(K::ShowMore), false, cx, |s, w, cx| {
                        if let Some(next) = s.overlay.palette.next.take() {
                            s.overlay.palette.pages.push(next);
                        }
                        s.search_page(w, cx)
                    }),
                )
            });
        col()
            .gap_2()
            .child(surface::text_field(
                &self.overlay.input,
                self.theme.mode(),
                cx,
            ))
            .when(
                self.session
                    .project
                    .as_ref()
                    .is_some_and(|p| p.current().is_none()),
                |d| d.child(self.t(K::Indexing)),
            )
            .when(len == 0, |d| d.child(self.t(K::NoResults)))
            .child(results)
            .child(pagination)
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn contextual_commands_search_both_languages_and_skip_unavailable_results() {
    let tr = I18nBundle::default();
    for key in CONTEXTUAL_COMMANDS {
        for query in [key.zh_cn(), key.en_us()] {
            let mut rows = Vec::new();
            command_hits(&mut rows, &tr, K::About.zh_cn().into(), query, &[]);
            let matching = |row: &PaletteRow| matches!(row.2, Hit::Command(k) if k == key);
            assert_eq!(rows.iter().filter(|row| matching(row)).count(), 1);
            assert_eq!(
                rows.iter().find(|row| matching(row)).unwrap().0,
                tr.text(key)
            );

            rows.clear();
            command_hits(&mut rows, &tr, K::About.zh_cn().into(), query, &[Some(key)]);
            assert!(!rows.iter().any(matching));
        }
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn confirming_an_unavailable_compare_command_keeps_the_palette_open() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Original");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.contextual_command_available(K::CompareFile, cx));
            assert!(!s.contextual_command_available(K::CompareSaved, cx));
            s.command(K::CommandPalette, w, cx);
            s.overlay.palette.rows = vec![(
                s.t(K::CompareSaved),
                s.t(K::Commands),
                Hit::Command(K::CompareSaved),
            )];
            s.confirm_palette(w, cx);
            assert!(matches!(s.overlay.modal, Some(Modal::Palette)));
            assert!(!s.contextual_command_available(K::ExitDiff, cx));
        })
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn palette_resumes_after_a_full_page_and_new_queries_cancel_old_results() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let text = (0..205)
        .map(|i| format!("= Entry{i:03}\n"))
        .collect::<String>();
    let (_tmp, app, mut v, shell) = project_window(&text);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.command(K::CommandPalette, w, cx);
            s.overlay
                .input
                .update(cx, |i, cx| i.set_value("#Entry", w, cx));
            s.search(w, cx);
        })
    });
    v.run_until_parked();
    let mut results = vec![];
    for i in 0..3 {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let p = &mut s.overlay.palette;
                assert_eq!(p.rows.len(), if i == 2 { 5 } else { 100 });
                results.extend(p.rows.iter().map(|r| r.0.clone()));
                if i < 2 {
                    p.pages.push(p.next.take().unwrap());
                    s.search_page(w, cx);
                } else {
                    assert!(p.next.is_none());
                    s.overlay
                        .input
                        .update(cx, |i, cx| i.set_value("#Entry000", w, cx));
                    s.search(w, cx);
                    s.overlay
                        .input
                        .update(cx, |i, cx| i.set_value("#Entry204", w, cx));
                    s.search(w, cx);
                }
            })
        });
        v.run_until_parked();
    }
    assert_eq!(
        results,
        (0..205).map(|i| format!("Entry{i:03}")).collect::<Vec<_>>()
    );
    v.update(|_, cx| {
        let p = &shell.read(cx).overlay.palette;
        assert!(p.pages.is_empty() && p.next.is_none());
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].0, "Entry204");
    });
    app.quit();
}
