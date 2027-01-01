use super::*;

pub(super) fn coordinates(rope: &Rope, byte: usize) -> Option<(usize, usize)> {
    if byte > rope.len() || !rope.is_char_boundary(byte) {
        return None;
    }
    let point = rope.offset_to_point(byte);
    let col =
        rope.byte_to_char_idx(byte) - rope.byte_to_char_idx(rope.line_start_offset(point.row));
    Some((point.row, col))
}

#[derive(Clone, Copy)]
pub(super) struct ForwardJump {
    pub query: CursorQuery,
    pub explicit: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FollowIntent {
    Automatic,
    Click,
    Command,
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn typing_follows_silently_and_click_beacons_without_stealing_focus() {
    use super::tests::{WORKFLOW, project_window, wait};
    let _lane = WORKFLOW.lock();
    let source = "First page\n#pagebreak()\nSecond page";
    let (_temp, mut app, mut visual, shell) = project_window(source);
    let (editor, canvas) = visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.jump(source.len() - 2, s.now(), w, cx));
            s.focus_editor(w, cx);
            (
                s.editor().expect("active editor"),
                s.session.canvas.clone().expect("canvas"),
            )
        })
    });
    let mut events = app.events::<CursorSettled, _>(&editor);
    let mut settle = |visual: &mut VisualTestContext| {
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(121));
        visual.run_until_parked();
        events.try_recv().expect("editor settled")
    };
    visual.simulate_input("x");
    let typed = settle(&mut visual);
    assert!(!typed.from_click);
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let project = s.session.project.as_ref().expect("project");
            assert_eq!(typed.query.build_id, project.wanted);
            assert_eq!(
                wait(project, project.wanted).outcome,
                CompileOutcome::Success
            );
            s.refresh_project(w, cx);
        });
    });
    visual.run_until_parked();
    let target = visual.update(|w, cx| {
        let s = shell.read(cx);
        assert_eq!(s.page(cx), Some(2));
        assert!(!canvas.read(cx).beacon_active());
        editor.update(cx, |e, cx| {
            e.bounds_for_range(2..2, Bounds::default(), w, cx)
                .expect("first line")
                .center()
        })
    });
    visual.simulate_click(target, Default::default());
    let click = settle(&mut visual);
    assert!(click.from_click);
    assert_eq!(click.query.byte_offset, 2);
    visual.update(|w, cx| {
        let s = shell.read(cx);
        assert_eq!(s.page(cx), Some(1));
        assert!(canvas.read(cx).beacon_active());
        assert!(editor.focus_handle(cx).is_focused(w));
    });
    app.quit();
}

pub(super) enum SourceJump {
    Language(LspLocation),
    AiReview {
        path: PathBuf,
        turn: usize,
    },
    #[cfg(feature = "desktop")]
    AiBand {
        byte: usize,
        hunk: u64,
        current: Arc<str>,
    },
    Explicit {
        byte: usize,
        position: Option<PagePosition>,
    },
    #[cfg(feature = "desktop")]
    FromPreview {
        publication: (BuildId, u64),
        byte: usize,
        at: u64,
    },
}

/// A reference may point at an unopened file outside the compiler's read set.
/// Verify the server's bounded line preview as well as the byte coordinates.
fn matches_location(loc: &LspLocation, rope: &Rope) -> bool {
    let Some((line, col)) = coordinates(rope, loc.range_utf8.start) else {
        return false;
    };
    if loc.range_utf8.start > loc.range_utf8.end
        || loc.line_1based != line + 1
        || loc.col_1based != col + 1
        || loc.range_utf8.end > rope.len()
        || !rope.is_char_boundary(loc.range_utf8.end)
    {
        return false;
    }
    loc.preview_line.as_ref().is_none_or(|preview| {
        let range = rope.line_start_offset(line)..rope.line_end_offset(line);
        rope.slice(range)
            .chars()
            .take(256)
            .collect::<String>()
            .trim_end()
            == preview
    })
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn language_jump_rejects_changed_preview_and_split_utf8() {
    let mut loc = LspLocation {
        path: "sample.typ".into(),
        range_utf8: 3..6,
        line_1based: 1,
        col_1based: 2,
        preview_line: Some("文档".into()),
    };
    assert!(matches_location(&loc, &Rope::from("文档\n")));
    assert!(!matches_location(&loc, &Rope::from("文章\n")));
    loc.range_utf8.start = 1;
    assert!(!matches_location(&loc, &Rope::from("文档\n")));
}

fn beacon(pos: PagePosition, started_at_ms: u64) -> BeaconTarget {
    BeaconTarget {
        page_1based: pos.page_1based,
        x_pt: pos.x_pt,
        y_pt: pos.y_pt,
        width_pt: 0.,
        height_pt: 0.,
        started_at_ms,
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn same_page_outline_rows_and_badges_beacon_at_their_compiled_points() {
    use super::tests::{WORKFLOW, project_window};
    use typst::model::HeadingElem;

    let _lane = WORKFLOW.lock();
    let (_dir, mut app, mut visual, shell) =
        project_window("= Heading A\nBody\n\n#align(center)[\n= Heading B\n]");
    let (sidebar, points) = visual.update(|_, cx| {
        let s = shell.read(cx);
        let publication = s.session.project.as_ref().unwrap().current().unwrap();
        let snapshot = project::current_success(publication).unwrap();
        assert_eq!(snapshot.pages.len(), 1);
        let intro = snapshot.doc.introspector();
        let points: Vec<_> = intro
            .elements()
            .all()
            .filter(|elem| elem.is::<HeadingElem>())
            .map(|elem| {
                PagePosition::try_from(intro.position(elem.location().unwrap()).unwrap()).unwrap()
            })
            .collect();
        (s.session.sidebar.clone(), points)
    });
    assert_eq!(points.len(), 2);
    assert!(points[1].y_pt > points[0].y_pt && points[0].y_pt > 0.);
    assert!(points.iter().all(|p| p.x_pt > 0. && p.page_1based == 1));
    visual.update(|_, cx| {
        sidebar.update(cx, |side, cx| {
            side.update_model(cx, |m| m.show(SidebarTab::Outline))
        })
    });
    visual.run_until_parked();
    let mut events = app.events::<SidebarEvent, _>(&sidebar);
    static BADGES: [std::sync::OnceLock<String>; 2] = [const { std::sync::OnceLock::new() }; 2];
    for (i, row) in ["outline-row-Heading A", "outline-row-Heading B"]
        .into_iter()
        .enumerate()
    {
        let id = visual.update(|_, cx| sidebar.read(cx).model().row(i).unwrap().id.0);
        let badge = BADGES[i].get_or_init(|| format!("outline-page-{id}"));
        for selector in [row, badge.as_str()] {
            let bounds = visual.debug_bounds(selector).expect(selector);
            visual.simulate_click(bounds.center(), Default::default());
            visual.run_until_parked();
            let position = match events.try_recv().expect("outline click") {
                SidebarEvent::Intent(AppIntent::JumpToOutline { position, .. })
                    if selector == row =>
                {
                    position
                }
                SidebarEvent::Intent(AppIntent::JumpToPage(position)) if selector != row => {
                    position
                }
                other => panic!("unexpected event for {selector}: {other:?}"),
            };
            let target = beacon(position, 0);
            assert_eq!(
                (target.page_1based, target.x_pt, target.y_pt),
                (1, points[i].x_pt, points[i].y_pt)
            );
            visual.update(|_, cx| {
                let canvas = shell.read(cx).session.canvas.as_ref().unwrap();
                assert!(canvas.read(cx).beacon_active());
            });
        }
    }
    app.quit();
}

impl Project {
    fn preview_key(&self) -> Option<(BuildId, u64)> {
        let snapshot = self.latest.as_ref()?.last_success.as_ref()?;
        (snapshot.id.project_epoch == self.wanted.project_epoch)
            .then_some((snapshot.id, snapshot.sequence))
    }

    // The worker may have published another success before its wake reaches
    // the shell. Check both ends, including same-generation refreshes.
    #[cfg(feature = "desktop")]
    fn holds_preview(&self, key: (BuildId, u64)) -> bool {
        self.preview_key() == Some(key) && self.compiler.ide_lease(key.0, key.1).is_ok()
    }

    #[cfg(feature = "desktop")]
    fn preview_source(&self, key: (BuildId, u64), loc: &SourceLocation) -> Option<usize> {
        if !self.holds_preview(key) || self.vfs.build_id() != self.wanted {
            return None;
        }
        let snapshot = self.latest.as_ref()?.last_success.as_ref()?;
        let source = snapshot.source_map.get(&loc.file_id)?;
        if source.path != loc.path {
            return None;
        }
        let live = self.vfs.revision(loc.file_id)?;
        self.vfs
            .map_to_current(loc.file_id, source.rev, live, loc.byte_offset)
    }
}

#[cfg(feature = "desktop")]
fn resolve_position(
    compiler: &Compiler,
    vfs: &Vfs,
    lease: &IdeLease,
    mut q: CursorQuery,
    page: u32,
    explicit: bool,
) -> Option<PagePosition> {
    let snapshot = &lease.snapshot;
    let rev = snapshot.source_map.get(&q.file_id)?.rev;
    if !explicit && (snapshot.id != q.build_id || rev != q.rev) {
        return None;
    }
    q.byte_offset = vfs.map_to_compiled(q.file_id, rev, q.rev, q.byte_offset)?;
    q.build_id = snapshot.id;
    q.rev = rev;
    let hits = compiler.jump_from_cursor(q).ok()?;
    typeditor_core::compiler::nearest_visible(&hits, page..=page, page)
}

#[cfg(all(test, feature = "desktop"))]
#[::core::prelude::v1::test]
fn retained_jump_tracks_first_page_after_a_failing_prefix() {
    use super::tests::{Temp, WORKFLOW, wait};
    let _lane = WORKFLOW.lock();
    let temp = Temp::new();
    let text = "First page\n#pagebreak()\nSecond page\n#pagebreak()\nFinal paragraph";
    std::fs::write(temp.0.join("main.typ"), text).unwrap();
    let project = temp.open();
    let old = wait(&project, project.wanted);
    let id = project.vfs.main();
    let prefix = format!("#missing_variable\n// {}\n", "padding ".repeat(20));
    assert_eq!(prefix.len(), 182);
    let wanted = project
        .vfs
        .apply_edit(EditTxn {
            id,
            base_rev: FileRev(0),
            new_rev: FileRev(1),
            range_utf8: 0..0,
            inserted: prefix.clone().into(),
            rope_snapshot: None,
        })
        .unwrap();
    project
        .compiler
        .request(wanted, BuildTrigger::Edit)
        .unwrap();
    let failure = wait(&project, wanted);
    assert_eq!(failure.outcome, CompileOutcome::Failure);
    let snapshot = failure.last_success.as_ref().unwrap();
    assert_eq!(snapshot.id, old.id);
    assert_eq!(snapshot.pages.len(), 3);
    let lease = project
        .compiler
        .ide_lease(snapshot.id, snapshot.sequence)
        .unwrap();
    let q = CursorQuery {
        build_id: wanted,
        query_id: 1,
        file_id: id,
        rev: FileRev(1),
        byte_offset: prefix.len() + 2,
    };
    let lookup = |query, explicit| {
        resolve_position(&project.compiler, &project.vfs, &lease, query, 3, explicit)
    };
    assert_eq!(lookup(q, true).unwrap().page_1based, 1);
    assert!(lookup(q, false).is_none());
    // A click inside the inserted prefix clamps to its insertion point.
    assert_eq!(
        lookup(
            CursorQuery {
                byte_offset: 2,
                ..q
            },
            true
        )
        .unwrap()
        .page_1based,
        1
    );
    assert!(
        lookup(
            CursorQuery {
                rev: FileRev(0),
                ..q
            },
            true
        )
        .is_none()
    );
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn explicit_jumps_map_both_ways_through_two_pending_edits() {
    use super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let text = "First paragraph\n\nSecond paragraph\n#pagebreak()\nThird paragraph";
    let (_temp, app, mut visual, shell) = project_window(text);
    let (editor, canvas, key, id, path) = visual.update(|_, cx| {
        shell.update(cx, |s, _| {
            let project = s.session.project.as_ref().unwrap();
            project.compiler.set_debounce(Some(Duration::from_secs(1)));
            let id = project.vfs.main();
            let key = project.preview_key().unwrap();
            let path = s.active().unwrap().path.clone();
            (
                s.editor().unwrap(),
                s.session.canvas.clone().unwrap(),
                key,
                id,
                path,
            )
        })
    });
    let prefix = "插入 ";
    let second = "new ";
    for (at, insert) in [(text.find("Second").unwrap(), second), (0, prefix)] {
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(at..at), insert, w, cx))
            });
        });
    }
    let shift = prefix.len() + second.len();
    let old = text.find("Third").unwrap() + 1;
    visual.update(|w, cx| {
        let byte = old + shift;
        editor.update(cx, |v, cx| v.select_range(byte..byte, w, cx));
    });
    visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let project = s.session.project.as_ref().unwrap();
            assert!(project.current().is_none());
            assert_eq!(project.compiler.status().pending, Some(project.wanted));
            s.jump_to_preview(w, cx);
            assert!(s.nav.settled.is_none());
        });
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        assert!(canvas.read(cx).beacon_active());
        assert_eq!(canvas.read(cx).current_page(), Some(2));
        let at = shell.read(cx).now();
        canvas.update(cx, |_, cx| {
            cx.emit(CanvasEvent::Source {
                build_id: key.0,
                sequence: key.1,
                pulse: EditorPulseTarget {
                    file_path: path.clone(),
                    line_0based: 2,
                    started_at_ms: at,
                },
                intent: AppIntent::JumpToSource(SourceLocation {
                    file_id: id,
                    path,
                    byte_offset: text.find("Second").unwrap() + 2,
                    line: 2,
                    col: 2,
                }),
            });
        });
    });
    visual.run_until_parked();
    app.read(|cx| {
        assert_eq!(
            editor.read(cx).selection().head_utf8,
            text.find("Second").unwrap() + 2 + shift
        )
    });
    app.quit();
}

impl Workbench {
    pub(super) fn layout(&mut self, preset: LayoutPreset, w: &mut Window, cx: &mut Cx) {
        self.finish_resize(w, cx);
        self.layout.preset = preset;
        self.layout.temporary = false;
        self.overlay.hud = false;
        self.preview(
            PreviewCommand::SetMode(if self.settings.spread || preset == LayoutPreset::Review {
                PreviewViewMode::TwoPageSpread
            } else {
                PreviewViewMode::SingleContinuous
            }),
            cx,
        );
        if preset == LayoutPreset::Review {
            self.focus_preview(w, cx)
        } else {
            self.focus_editor(w, cx)
        }
        cx.notify()
    }
    pub(super) fn focus_preview(&self, w: &mut Window, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        if let Some(v) = &self.session.canvas {
            w.focus(&v.focus_handle(cx), cx);
            return;
        }
        w.focus(&self.focus, cx)
    }
    pub(super) fn show_preview(&mut self, w: &mut Window, cx: &mut Cx) {
        self.layout.preview_visible = true;
        self.layout.temporary = self.layout.preset == LayoutPreset::Write
            || (self.layout.preset == LayoutPreset::Split && !self.layout.grid.fits_pair());
        self.focus_preview(w, cx);
        cx.notify()
    }
    pub(super) fn intent(&mut self, intent: AppIntent, w: &mut Window, cx: &mut Cx) {
        match intent {
            AppIntent::OpenFile(path)
                if self.session.folder.is_none() || !project::is_typ(&path) =>
            {
                self.navigate(path, None, w, cx)
            }
            AppIntent::OpenFile(path) | AppIntent::SetMainEntry(path) => {
                let Some(tree) = self.explorer() else { return };
                let root = tree.root.clone();
                self.nav.nav_serial += 1;
                let serial = self.nav.nav_serial;
                work(
                    w,
                    cx,
                    move || {
                        project::relative_entry(&root, &path)
                            .map(|main| ProjectConfig::new(root, main))
                    },
                    move |s, result, w, cx| {
                        if s.nav.nav_serial != serial {
                            return;
                        }
                        match result {
                            Ok(config) if s.session.folder.is_some() => {
                                s.open_request(launch::Open::Exact(config), w, cx)
                            }
                            Ok(config)
                                if s.session
                                    .project
                                    .as_ref()
                                    .is_some_and(|p| p.main() != config.main) =>
                            {
                                s.load(config, true, w, cx)
                            }
                            Ok(_) => {}
                            Err(e) => s.notify_error(K::OpenFailed, e, cx),
                        }
                    },
                );
            }
            AppIntent::JumpToSource(loc) => self.navigate(loc.path, Some(loc.byte_offset), w, cx),
            AppIntent::JumpToOutline { source, position } => self.navigate_target(
                source.path,
                Some(SourceJump::Explicit {
                    byte: source.byte_offset,
                    position: Some(position),
                }),
                None,
                w,
                cx,
            ),
            AppIntent::JumpToPage(pos) => self.reveal_position(pos, w, cx),
            AppIntent::InsertText(text) => {
                if let Some(v) = self.editor() {
                    v.update(cx, |v, cx| v.insert_text(None, &text, w, cx));
                }
            }
            AppIntent::InsertImport(text) => {
                let (Some(p), Some(tab)) = (&self.session.project, self.active()) else {
                    return;
                };
                let id = tab.id;
                let vfs = p.vfs.clone();
                let editor = tab.view.clone();
                work(
                    w,
                    cx,
                    move || {
                        vfs.source(id)
                            .ok()
                            .and_then(|(rev, source)| Some((rev, plan_import(&source, &text)?)))
                    },
                    move |s, result, w, cx| {
                        if let Some((rev, edit)) = result
                            && s.editor().as_ref() == Some(&editor)
                            && editor.read(cx).revision() == rev
                        {
                            match edit {
                                ImportEdit::Locate(byte) => {
                                    s.jump(byte, s.now(), w, cx);
                                }
                                ImportEdit::Insert { byte_offset, text } => {
                                    editor.update(cx, |v, cx| {
                                        v.insert_text(Some(byte_offset..byte_offset), &text, w, cx)
                                    });
                                }
                            }
                        } else {
                            s.notify_error(K::WaitingForLayout, "", cx)
                        }
                    },
                )
            }
            AppIntent::TriggerExport => {
                self.start_export(self.settings.pdf(), PageRangeSpec::All, w, cx)
            }
            AppIntent::ToggleDarkPaper => self.command(K::ToggleDarkPaper, w, cx),
            AppIntent::SetLayoutPreset(preset) => self.layout(preset, w, cx),
            AppIntent::FormatDocument => self.command(K::FormatDocument, w, cx),
            AppIntent::SwitchTheme => self.command(K::SwitchTheme, w, cx),
        }
        cx.notify()
    }
    pub(super) fn activate(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        self.select_tab(TabId::Text(id), w, cx);
    }
    pub(super) fn set_active_tab(&mut self, next: Option<TabId>, cx: &mut App) {
        if self.session.active == next {
            return;
        }
        if let Some(view) = self.editor() {
            view.update(cx, |v, cx| v.set_active(false, cx));
        }
        self.session.active = next;
        if let Some(view) = self.editor() {
            view.update(cx, |v, cx| v.set_active(true, cx));
        }
    }
    pub(super) fn select_tab(&mut self, id: TabId, w: &mut Window, cx: &mut Cx) {
        if let Some(TabId::Text(old)) = self.session.active
            && TabId::Text(old) != id
        {
            self.flush_auto_save(old, w, cx)
        }
        self.nav.history.visit(id);
        self.nav.nav_serial += 1;
        self.stop_follow(cx);
        self.set_active_tab(Some(id), cx);
        self.sync_search_target(w, cx);
        self.layout.temporary = false;
        if self.layout.preset == LayoutPreset::Review
            || matches!(id, TabId::Media(_)) && self.layout.preset == LayoutPreset::Write
        {
            self.layout(LayoutPreset::Split, w, cx)
        }
        self.session
            .sidebar
            .update(cx, |s, cx| s.update_model(cx, |m| m.dismiss_overlay()));
        self.selection(cx);
        self.focus_editor(w, cx);
        cx.notify()
    }

    pub(super) fn navigate(
        &mut self,
        path: PathBuf,
        byte: Option<usize>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.navigate_target(
            path,
            byte.map(|byte| SourceJump::Explicit {
                byte,
                position: None,
            }),
            None,
            w,
            cx,
        )
    }

    pub(in crate::shell) fn open_ai_file(&mut self, path: PathBuf, w: &mut Window, cx: &mut Cx) {
        if self
            .session
            .ai_changes
            .files
            .get(&path)
            .is_none_or(|file| file.deleted)
        {
            return;
        }
        let jump = SourceJump::AiReview {
            path: path.clone(),
            turn: self.session.ai_changes.turn,
        };
        self.navigate_target(path, Some(jump), None, w, cx);
    }

    pub(super) fn navigate_lsp(&mut self, loc: &LspLocation, w: &mut Window, cx: &mut Cx) {
        self.navigate_target(
            loc.path.clone(),
            Some(SourceJump::Language(loc.clone())),
            None,
            w,
            cx,
        )
    }
    fn reveal_lines(&mut self, lines: (usize, usize), w: &mut Window, cx: &mut Cx) {
        let Some(view) = self.editor() else { return };
        let rope = view.read(cx).snapshot();
        if lines.1 >= rope.lines_len() {
            self.notify_error(K::OpenFailed, "Invalid line range", cx);
            return;
        }
        let range = rope.line_start_offset(lines.0)..rope.line_end_offset(lines.1);
        self.jump(range.start, self.now(), w, cx);
        view.update(cx, |e, cx| e.select_range(range, w, cx));
    }
    pub(super) fn navigate_target(
        &mut self,
        path: PathBuf,
        jump: Option<SourceJump>,
        lines: Option<(usize, usize)>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(p) = &mut self.session.project else {
            self.open(path, w, cx);
            return;
        };
        let path = p.root().join(path);
        if media::Kind::of(&path).is_some() {
            self.open(path, w, cx);
            return;
        }
        let ai_review = match jump {
            Some(SourceJump::AiReview { .. }) => true,
            #[cfg(feature = "desktop")]
            Some(SourceJump::AiBand { .. }) => true,
            _ => false,
        };
        let build = if matches!(jump, Some(SourceJump::Language(_))) {
            p.vfs.build_id()
        } else {
            p.wanted
        };
        if jump.is_some() && !ai_review && p.vfs.build_id() != build {
            self.notify_error(K::WaitingForLayout, "", cx);
            return;
        }
        if let Some(tab) = self.session.tabs.iter().find(|t| t.path == path) {
            if jump.is_some()
                && !ai_review
                && (tab.conflict || p.vfs.revision(tab.id) != Some(tab.view.read(cx).revision()))
            {
                self.notify_error(K::FileChanged, name(&path), cx);
                return;
            }
            #[cfg(feature = "desktop")]
            if let Some(SourceJump::AiBand {
                byte,
                hunk,
                current,
            }) = &jump
                && self
                    .band_jump_file(&tab.path, *byte)
                    .is_none_or(|(file, id)| {
                        id != *hunk
                            || !Arc::ptr_eq(&file.current, current)
                            || !self.review_tab_matches(tab, file, cx)
                    })
            {
                self.notify_error(K::FileChanged, name(&path), cx);
                return;
            }
            self.activate(tab.id, w, cx);
            if let Some(lines) = lines {
                self.reveal_lines(lines, w, cx);
            }
            if let Some(target) = jump {
                self.reveal_source(target, w, cx)
            }
            return;
        }
        self.nav.nav_serial += 1;
        let serial = self.nav.nav_serial;
        // Capture the UI publication synchronously. A compiler wake can
        // arrive before this read finishes, even for an unchanged BuildId.
        let displayed = match &jump {
            #[cfg(feature = "desktop")]
            Some(SourceJump::FromPreview { publication, .. }) => Some(*publication),
            Some(SourceJump::Explicit { .. }) => p.displayed_snapshot(),
            _ => None,
        };
        // Exact hits above avoid disk I/O. Resolve aliases on the tab worker
        // before the VFS checks containment and assigns the document's FileId.
        let task = p.tab_task(cx, move |vfs| {
            let path = project::canonical_or_clean(&path)?;
            Opened::inspect(vfs, &path)
        });
        deliver(w, cx, task, move |s, result, w, cx| {
            if s.nav.nav_serial != serial {
                return;
            }
            if let Some(SourceJump::AiReview { path, turn }) = jump.as_ref()
                && (s.session.ai_changes.turn != *turn
                    || s.session
                        .ai_changes
                        .files
                        .get(path)
                        .is_none_or(|file| file.deleted))
            {
                return;
            }
            let Some(p) = &s.session.project else { return };
            let doc = match result {
                Ok(project::TabContent::Document(doc)) => *doc,
                Ok(project::TabContent::Attachment(file)) => {
                    #[cfg(feature = "desktop")]
                    if matches!(jump, Some(SourceJump::AiBand { .. })) {
                        s.notify_error(K::FileChanged, "", cx);
                        return;
                    }
                    return s.open_attachment(file, w, cx);
                }
                Err(e) => {
                    s.notify_error(K::OpenFailed, e, cx);
                    return;
                }
            };
            #[cfg(feature = "desktop")]
            if let Some(SourceJump::AiBand {
                byte,
                hunk,
                current,
            }) = &jump
                && s.band_jump_file(&doc.path, *byte).is_none_or(|(file, id)| {
                    id != *hunk
                        || !Arc::ptr_eq(&file.current, current)
                        || s.session
                            .tabs
                            .iter()
                            .find(|tab| tab.id == doc.id)
                            .map_or_else(
                                || doc.disk != file.stamp,
                                |tab| !s.review_tab_matches(tab, file, cx),
                            )
                })
            {
                s.notify_error(K::FileChanged, name(&doc.path), cx);
                return;
            }
            if (jump.is_some()
                && !ai_review
                && (p.vfs.build_id() != build
                    || displayed.is_some_and(|key| {
                        #[cfg(feature = "desktop")]
                        if matches!(jump, Some(SourceJump::FromPreview { .. })) {
                            return !p.holds_preview(key);
                        }
                        !p.accepts_source(key)
                    })))
                || p.vfs.revision(doc.id) != Some(doc.rev)
            {
                s.notify_error(K::WaitingForLayout, "", cx);
                return;
            }
            let id = doc.id;
            if let Some(tab) = s.session.tabs.iter().find(|t| t.id == id) {
                if jump.is_some()
                    && !ai_review
                    && (tab.conflict || tab.view.read(cx).revision() != doc.rev)
                {
                    s.notify_error(K::FileChanged, name(&doc.path), cx);
                    return;
                }
            } else {
                s.add_tab(doc, w, cx)
            }
            s.activate(id, w, cx);
            if let Some(lines) = lines {
                s.reveal_lines(lines, w, cx);
            }
            if let Some(target) = jump {
                s.reveal_source(target, w, cx)
            }
        })
    }

    fn reveal_position(&mut self, pos: PagePosition, w: &mut Window, cx: &mut Cx) {
        self.stop_follow(cx);
        self.show_preview(w, cx);
        self.preview(PreviewCommand::Beacon(beacon(pos, self.now())), cx)
    }

    fn reveal_source(&mut self, target: SourceJump, w: &mut Window, cx: &mut Cx) {
        let (byte, position) = match target {
            #[cfg(feature = "desktop")]
            SourceJump::AiBand { byte, .. } => {
                self.jump(byte, self.now(), w, cx);
                return;
            }
            SourceJump::AiReview { path, turn } => {
                if self.session.ai_changes.turn == turn
                    && let Some(id) = self
                        .active()
                        .filter(|tab| tab.path == path)
                        .map(|tab| tab.id)
                {
                    self.session.ai_changes.pending_jump = Some(path);
                    self.project_ai_tab(id, w, cx);
                }
                return;
            }
            SourceJump::Language(loc) => {
                if !self
                    .editor()
                    .is_some_and(|e| matches_location(&loc, &e.read(cx).snapshot()))
                {
                    self.notify_error(K::FileChanged, name(&loc.path), cx);
                    return;
                }
                self.jump(loc.range_utf8.start, self.now(), w, cx);
                self.focus_editor(w, cx);
                return;
            }
            #[cfg(feature = "desktop")]
            SourceJump::FromPreview { byte, at, .. } => {
                self.jump(byte, at, w, cx);
                return;
            }
            SourceJump::Explicit { byte, position } => (byte, position),
        };
        if !self.jump(byte, self.now(), w, cx) {
            return;
        }
        // SelectionChanged cancels old follow requests. Start this explicit
        // request only after that event, including when a tab was just loaded.
        let serial = self.nav.nav_serial;
        let weak = cx.weak_entity();
        w.defer(cx, move |w, cx| {
            let _ = weak.update(cx, |s, cx| {
                if s.nav.nav_serial == serial
                    && s.editor()
                        .is_some_and(|e| e.read(cx).selection().head_utf8 == byte)
                {
                    // Resolving the cursor again can select another instance
                    // of the same source span in a repeated include.
                    if let Some(pos) = position {
                        s.reveal_position(pos, w, cx);
                    } else {
                        s.jump_to_preview(w, cx);
                    }
                    s.focus_editor(w, cx);
                }
            });
        });
    }

    #[cfg(feature = "desktop")]
    fn band_jump_file(&self, path: &Path, byte: usize) -> Option<(&ai_review::ChangedFile, u64)> {
        if self.ai_review_pending() {
            return None;
        }
        let file = self.session.ai_changes.files.get(path)?;
        if file.deleted || !file.current.is_char_boundary(byte) {
            return None;
        }
        let index = file
            .hunks
            .partition_point(|hunk| hunk.current_utf8.start < byte);
        let hunk = file
            .hunks
            .get(index)
            .filter(|hunk| hunk.current_utf8.start == byte)?;
        Some((file, hunk.id))
    }

    pub(super) fn jump(&mut self, byte: usize, at: u64, w: &mut Window, cx: &mut Cx) -> bool {
        let Some(tab) = self.active() else {
            return false;
        };
        let Some((line, col)) = coordinates(&tab.view.read(cx).snapshot(), byte) else {
            self.notify_error(K::WaitingForLayout, "", cx);
            return false;
        };
        let loc = SourceLocation {
            file_id: tab.id,
            path: tab.path.clone(),
            byte_offset: byte,
            line,
            col,
        };
        let pulse = EditorPulseTarget {
            file_path: tab.path.clone(),
            line_0based: line,
            started_at_ms: at,
        };
        let now = self.now();
        tab.view
            .update(cx, |v, cx| v.jump_to(&loc, &pulse, now, w, cx))
    }

    pub(super) fn selection(&self, cx: &mut Cx) {
        let sel = self.active().map(|t| t.view.read(cx).selection());
        let mode = sel.map(|s| match s.mode {
            SyntaxMode::Markup => InsertionMode::Markup,
            SyntaxMode::Code => InsertionMode::Code,
            SyntaxMode::Math => InsertionMode::Math,
        });
        self.session.sidebar.update(cx, |s, cx| {
            s.update_model(cx, |m| {
                m.set_target(mode);
                if let Some(sel) = sel {
                    m.follow_source(sel.file_id, sel.head_utf8)
                }
            })
        })
    }
    pub(super) fn stop_follow(&mut self, cx: &mut Cx) {
        self.nav.follow_serial += 1;
        self.nav.settled = None;
        #[cfg(feature = "desktop")]
        if let (Some(v), Some(p)) = (&self.session.canvas, &self.session.project) {
            v.update(cx, |v, _| v.follow(p.wanted, None))
        }
        #[cfg(not(feature = "desktop"))]
        let _ = cx;
    }
    pub(super) fn jump_to_preview(&mut self, w: &mut Window, cx: &mut Cx) {
        let (Some(editor), Some(project)) = (self.editor(), &self.session.project) else {
            return;
        };
        let sel = editor.read(cx).selection();
        self.follow(
            CursorQuery {
                file_id: sel.file_id,
                byte_offset: sel.head_utf8,
                rev: sel.rev,
                query_id: self.nav.follow_serial.wrapping_add(1),
                build_id: project.wanted,
            },
            FollowIntent::Command,
            w,
            cx,
        );
    }

    pub(super) fn follow(
        &mut self,
        q: CursorQuery,
        intent: FollowIntent,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let explicit = intent != FollowIntent::Automatic;
        if self
            .session
            .project
            .as_ref()
            .is_none_or(|p| p.wanted != q.build_id)
            || self.editor().is_none_or(|editor| {
                let v = editor.read(cx);
                let sel = v.selection();
                sel.file_id != q.file_id
                    || sel.rev != q.rev
                    || sel.head_utf8 != q.byte_offset
                    || v.is_composing(cx)
            })
        {
            return;
        }
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            match canvas.read(cx).sync() {
                SyncLockState::ClickOnly if !explicit => return,
                SyncLockState::PausedByScroll => {
                    self.preview(PreviewCommand::SetSync(SyncLockState::Following), cx)
                }
                _ => {}
            }
        }
        // A click can beacon in ClickOnly too, but must leave focus in the
        // editor and respect manual compilation and the writing layout.
        if intent == FollowIntent::Command {
            self.show_preview(w, cx);
            if self
                .session
                .project
                .as_ref()
                .is_some_and(|p| p.preview_key().is_none() && p.current().is_none())
            {
                self.compile_now(w, cx);
            }
        }
        self.resolve_jump(ForwardJump { query: q, explicit }, w, cx);
    }

    pub(super) fn resolve_jump(&mut self, jump: ForwardJump, w: &mut Window, cx: &mut Cx) {
        let ForwardJump { query: q, explicit } = jump;
        #[cfg(not(feature = "desktop"))]
        let _ = (q, explicit, w, cx);
        #[cfg(feature = "desktop")]
        {
            let (Some(canvas), Some(p)) = (&self.session.canvas, &self.session.project) else {
                return;
            };
            if (!explicit && canvas.read(cx).sync() != SyncLockState::Following)
                || q.build_id != p.wanted
                || self.session.active != Some(TabId::Text(q.file_id))
            {
                return;
            }
            let Some((build, sequence)) = p
                .preview_key()
                .filter(|(id, _)| explicit || *id == q.build_id)
            else {
                self.nav.settled = Some(jump);
                return;
            };
            self.nav.settled = None;
            self.nav.follow_serial += 1;
            let serial = self.nav.follow_serial;
            let compiler = p.compiler.clone();
            let vfs = p.vfs.clone();
            let page = canvas.read(cx).current_page().unwrap_or(1);
            work(
                w,
                cx,
                move || {
                    let lease = compiler.ide_lease(build, sequence).ok()?;
                    let pos = resolve_position(&compiler, &vfs, &lease, q, page, explicit);
                    compiler.ide_lease(build, sequence).ok()?;
                    pos
                },
                move |s, pos, w, cx| {
                    let (Some(canvas), Some(editor), Some(p)) =
                        (&s.session.canvas, s.editor(), &s.session.project)
                    else {
                        return;
                    };
                    let v = editor.read(cx);
                    let sel = v.selection();
                    if s.nav.follow_serial != serial
                        || p.vfs.build_id() != q.build_id
                        || p.wanted != q.build_id
                        || sel.file_id != q.file_id
                        || sel.rev != q.rev
                        || sel.head_utf8 != q.byte_offset
                        || v.is_composing(cx)
                        || (!explicit && canvas.read(cx).sync() != SyncLockState::Following)
                    {
                        return;
                    }
                    if p.preview_key() != Some((build, sequence)) {
                        // A newer layout won the race, but the cursor still matches.
                        s.resolve_jump(jump, w, cx);
                        return;
                    }
                    if !p.holds_preview((build, sequence)) {
                        s.nav.settled = Some(jump);
                        return;
                    }
                    let Some(pos) = pos else {
                        if explicit && p.current().is_none() && !p.deferred {
                            s.nav.settled = Some(jump);
                        } else if explicit {
                            s.notify_error(K::NoResults, "No matching preview position", cx);
                        }
                        return;
                    };
                    let target = beacon(pos, s.now());
                    canvas.update(cx, |v, cx| {
                        if explicit {
                            v.command(PreviewCommand::Beacon(target));
                        } else {
                            v.follow(q.build_id, Some(target));
                        }
                        cx.notify()
                    });
                },
            )
        }
    }

    pub(super) fn start_canvas(&mut self, w: &mut Window, cx: &mut Cx) {
        self.close_canvas(w, cx);
        #[cfg(feature = "desktop")]
        {
            let Some(p) = &self.session.project else {
                return;
            };
            let compiler = p.compiler.clone();
            let engine = match RenderEngine::new(self.preview_budget_mib()) {
                Ok(e) => e,
                Err(e) => {
                    self.notify_error(K::PreviewUnavailable, e, cx);
                    return;
                }
            };
            let canvas =
                cx.new(|cx| PreviewCanvas::new(engine, compiler, self.activity.started, cx));
            canvas.update(cx, |v, cx| {
                v.set_appearance(&self.theme, Arc::new(self.tr.clone()), self.settings.reduce);
                v.command(PreviewCommand::SetPaper(self.settings.paper()));
                v.command(PreviewCommand::SetSync(self.settings.sync()));
                self.settings.configure_canvas(v);
                self.apply_preview_budget(v, cx);
                let memory = self.activity.memory;
                v.set_compile_paused(memory.compile_paused, memory.rss_bytes, cx);
                if self.settings.spread || self.layout.preset == LayoutPreset::Review {
                    v.command(PreviewCommand::SetMode(PreviewViewMode::TwoPageSpread))
                }
                v.set_compile_deferred(p.deferred, cx);
                if !p.deferred {
                    v.expect_build(p.wanted, false);
                }
                cx.notify()
            });
            cx.subscribe_in(&canvas, w, |s, v, event: &CanvasEvent, w, cx| {
                if s.session.canvas.as_ref() != Some(v) {
                    return;
                }
                if matches!(
                    event,
                    CanvasEvent::ReviewBandAction { .. } | CanvasEvent::JumpToBandHunk { .. }
                ) && !(v.read(cx).visual_diff_active() && s.session.diff.ai_active())
                {
                    return;
                }
                match event {
                    CanvasEvent::Source {
                        intent: AppIntent::JumpToSource(loc),
                        pulse,
                        build_id,
                        sequence,
                    } => {
                        let publication = (*build_id, *sequence);
                        if let Some(byte) = s
                            .session
                            .project
                            .as_ref()
                            .and_then(|p| p.preview_source(publication, loc))
                        {
                            s.navigate_target(
                                loc.path.clone(),
                                Some(SourceJump::FromPreview {
                                    publication,
                                    byte,
                                    at: pulse.started_at_ms,
                                }),
                                None,
                                w,
                                cx,
                            )
                        }
                    }
                    CanvasEvent::Source { .. } => {}
                    CanvasEvent::Url(url) => {
                        if url.starts_with("https://") || url.starts_with("http://") {
                            s.show(Modal::Url(url.clone()), w, cx)
                        }
                    }
                    CanvasEvent::RetryCompile => s.compile_now(w, cx),
                    CanvasEvent::Problems => s.show_drawer(K::DrawerProblems, w, cx),
                    CanvasEvent::ExportRequested => {
                        s.start_export(s.settings.pdf(), PageRangeSpec::All, w, cx)
                    }
                    CanvasEvent::ExportOverlayPdf => {
                        if s.session.diff.active() {
                            s.export_diff_pdf(w, cx);
                        } else if let Some(snapshot) = v.read(cx).displayed_overlay_snapshot() {
                            s.start_overlay_export(snapshot, w, cx);
                        }
                    }
                    CanvasEvent::ReviewBandAction { hunks, action, .. } => {
                        s.review_band_action(hunks, *action, w, cx);
                    }
                    CanvasEvent::JumpToBandHunk { path, byte_offset } => {
                        let Some((file, hunk)) = s.band_jump_file(path, *byte_offset) else {
                            s.notify_error(K::FileChanged, name(path), cx);
                            return;
                        };
                        let target = SourceJump::AiBand {
                            byte: *byte_offset,
                            hunk,
                            current: file.current.clone(),
                        };
                        s.navigate_target(path.clone(), Some(target), None, w, cx);
                    }
                    CanvasEvent::OverlayExited => s.diff_overlay_exited(cx),
                    CanvasEvent::SyncChanged(follow) => {
                        s.settings.click_only = !follow;
                        s.settings.persist(cx);
                        s.stop_follow(cx)
                    }
                    CanvasEvent::Paper(mode) => {
                        s.settings.dark_paper = *mode == PaperColorMode::DarkPaper;
                        s.settings.persist(cx)
                    }
                }
            })
            .detach();
            cx.observe(&canvas, |s, v, cx| {
                if s.session.canvas.as_ref() == Some(&v)
                    && (s.page(cx) != s.activity.perf.current_page
                        || s.activity.perf.cache_used_bytes
                            != Some(v.read(cx).stats().used() as u64))
                {
                    s.sample(cx);
                }
            })
            .detach();
            self.session.canvas = Some(canvas);
        }
    }
    pub(super) fn close_canvas(&mut self, w: &mut Window, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        {
            self.session.diff.close_canvas(cx);
            if let Some(canvas) = self.session.canvas.take() {
                canvas.update(cx, |v, cx| v.close(w, cx))
            }
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (w, cx);
    }
    pub(super) fn preview(&mut self, command: PreviewCommand, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| {
                v.command(command);
                cx.notify()
            })
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (command, cx);
    }
    pub(super) fn page(&self, cx: &App) -> Option<u32> {
        #[cfg(feature = "desktop")]
        if let Some(v) = &self.session.canvas {
            return v.read(cx).current_page();
        }
        let _ = cx;
        None
    }
    pub(super) fn total(&self) -> Option<u32> {
        self.session
            .project
            .as_ref()?
            .latest
            .as_ref()?
            .last_success
            .as_ref()
            .map(|s| s.pages.len() as u32)
    }
}
