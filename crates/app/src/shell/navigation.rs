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

pub(super) enum SourceJump {
    Language(LspLocation),
    Explicit(usize),
    FromPreview { byte: usize, at: u64 },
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

#[cfg(feature = "desktop")]
fn resolve_position(
    compiler: &Compiler,
    lease: &IdeLease,
    mut q: CursorQuery,
    page: u32,
    explicit: bool,
) -> Option<PagePosition> {
    let hit = |query| {
        let hits = compiler.jump_from_cursor(query).ok()?;
        typeditor_core::compiler::nearest_visible(&hits, page..=page, page)
    };
    let snapshot = &lease.snapshot;
    q.build_id = snapshot.id;
    let exact = hit(q);
    if !explicit || exact.is_some() {
        return exact;
    }

    // Heading markers and diagnostic spans can be non-printing syntax.
    // Resolve them only within the leased, displayed document.
    let heading = snapshot
        .outline
        .iter()
        .filter(|e| e.file_id == q.file_id && e.byte_offset <= q.byte_offset && e.page.is_some())
        .max_by_key(|e| e.byte_offset);
    let source = lease.world.source(q.file_id).ok()?;
    q.rev = snapshot.source_map.get(&q.file_id)?.rev;
    let offset = source
        .text()
        .floor_char_boundary(q.byte_offset.min(source.text().len()));
    let root = typst_syntax::LinkedNode::new(source.root());
    let leaf = root
        .leaf_at(offset, typst_syntax::Side::After)
        .or_else(|| root.leaf_at(offset, typst_syntax::Side::Before))?;
    let next = std::iter::successors(Some(leaf.clone()), |n| n.next_leaf());
    let prev = std::iter::successors(Some(leaf), |n| n.prev_leaf());
    [
        next.take(24)
            .find(|n| n.kind() == typst_syntax::SyntaxKind::Text),
        prev.take(24)
            .find(|n| n.kind() == typst_syntax::SyntaxKind::Text),
    ]
    .into_iter()
    .flatten()
    .min_by_key(|n| n.offset().abs_diff(offset))
    .and_then(|node| {
        hit(CursorQuery {
            byte_offset: node.offset(),
            ..q
        })
    })
    .filter(|pos| {
        heading.is_none_or(|h| h.byte_offset != offset || h.page == Some(pos.page_1based))
    })
    .or_else(|| {
        Some(PagePosition {
            page_1based: heading?.page?,
            x_pt: 0.,
            y_pt: 0.,
        })
    })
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
        if let Some(folder) = &self.session.folder
            && let AppIntent::OpenFile(path) | AppIntent::SetMainEntry(path) = &intent
            && project::is_typ(path)
            && let Ok(rel) = path.strip_prefix(&folder.root)
        {
            self.open_request(
                launch::Open::Exact(ProjectConfig::new(&folder.root, rel)),
                w,
                cx,
            );
            return;
        }
        match intent {
            AppIntent::OpenFile(path) => self.navigate(path, None, w, cx),
            AppIntent::SetMainEntry(path) => {
                let Some(p) = &self.session.project else {
                    return;
                };
                let root = p.root().to_owned();
                let entry = path.strip_prefix(&root).unwrap_or(&path);
                if entry != p.main() {
                    self.load(ProjectConfig::new(root, entry), true, w, cx)
                }
            }
            AppIntent::JumpToSource(loc) => self.navigate(loc.path, Some(loc.byte_offset), w, cx),
            AppIntent::JumpToPage(pos) => {
                self.show_preview(w, cx);
                self.preview(PreviewCommand::Beacon(beacon(pos, self.now())), cx)
            }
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
    pub(super) fn select_tab(&mut self, id: TabId, w: &mut Window, cx: &mut Cx) {
        if let Some(TabId::Text(old)) = self.session.active
            && TabId::Text(old) != id
        {
            self.flush_auto_save(old, w, cx)
        }
        self.nav.history.visit(id);
        self.nav.nav_serial += 1;
        self.stop_follow(cx);
        self.session.active = Some(id);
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
        self.navigate_target(path, byte.map(SourceJump::Explicit), None, w, cx)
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
        let build = if matches!(jump, Some(SourceJump::Language(_))) {
            p.vfs.build_id()
        } else {
            p.wanted
        };
        if jump.is_some() && p.vfs.build_id() != build {
            self.notify_error(K::WaitingForLayout, "", cx);
            return;
        }
        if let Some(tab) = self.session.tabs.iter().find(|t| t.path == path) {
            if jump.is_some()
                && (tab.conflict || p.vfs.revision(tab.id) != Some(tab.view.read(cx).revision()))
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
        let displayed = jump
            .as_ref()
            .filter(|j| !matches!(j, SourceJump::Language(_)))
            .and_then(|_| p.displayed_snapshot());
        let task = p.tab_task(cx, move |vfs| Opened::inspect(vfs, &path));
        deliver(w, cx, task, move |s, result, w, cx| {
            if s.nav.nav_serial != serial {
                return;
            }
            let Some(p) = &s.session.project else { return };
            let doc = match result {
                Ok(project::TabContent::Document(doc)) => doc,
                Ok(project::TabContent::Attachment(file)) => {
                    return s.open_attachment(file, w, cx);
                }
                Err(e) => {
                    s.notify_error(K::OpenFailed, e, cx);
                    return;
                }
            };
            if (jump.is_some()
                && (p.vfs.build_id() != build
                    || displayed.is_some_and(|key| !p.accepts_source(key))))
                || p.vfs.revision(doc.id) != Some(doc.rev)
            {
                s.notify_error(K::WaitingForLayout, "", cx);
                return;
            }
            let id = doc.id;
            if s.session.tabs.iter().all(|t| t.id != id) {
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

    fn reveal_source(&mut self, target: SourceJump, w: &mut Window, cx: &mut Cx) {
        let byte = match target {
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
            SourceJump::FromPreview { byte, at } => {
                self.jump(byte, at, w, cx);
                return;
            }
            SourceJump::Explicit(byte) => byte,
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
                    s.jump_to_preview(w, cx);
                    s.focus_editor(w, cx);
                }
            });
        });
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
            true,
            w,
            cx,
        );
    }

    pub(super) fn follow(&mut self, q: CursorQuery, explicit: bool, w: &mut Window, cx: &mut Cx) {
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
        if explicit {
            self.show_preview(w, cx);
            if self
                .session
                .project
                .as_ref()
                .is_some_and(|p| p.current().is_none())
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
                .current()
                .and_then(|b| b.last_success.as_ref())
                .filter(|snapshot| explicit || snapshot.id == q.build_id)
                .map(|snapshot| (snapshot.id, snapshot.sequence))
            else {
                self.nav.settled = Some(jump);
                return;
            };
            self.nav.follow_serial += 1;
            let serial = self.nav.follow_serial;
            let compiler = p.compiler.clone();
            let page = canvas.read(cx).current_page().unwrap_or(1);
            work(
                w,
                cx,
                move || {
                    let lease = compiler.ide_lease(build, sequence).ok()?;
                    let pos = resolve_position(&compiler, &lease, q, page, explicit);
                    compiler.ide_lease(build, sequence).ok()?;
                    pos
                },
                move |s, pos, _, cx| {
                    let (Some(canvas), Some(editor), Some(p), Some(pos)) =
                        (&s.session.canvas, s.editor(), &s.session.project, pos)
                    else {
                        return;
                    };
                    let v = editor.read(cx);
                    let sel = v.selection();
                    if s.nav.follow_serial != serial
                        || p.vfs.build_id() != q.build_id
                        || p.current()
                            .and_then(|b| b.last_success.as_ref())
                            .is_none_or(|snapshot| {
                                (snapshot.id, snapshot.sequence) != (build, sequence)
                            })
                        || sel.file_id != q.file_id
                        || sel.rev != q.rev
                        || sel.head_utf8 != q.byte_offset
                        || v.is_composing(cx)
                        || (!explicit && canvas.read(cx).sync() != SyncLockState::Following)
                    {
                        return;
                    }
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
            let engine = match RenderEngine::new(self.settings.budget) {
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
                match event {
                    CanvasEvent::Source {
                        intent: AppIntent::JumpToSource(loc),
                        pulse,
                        build_id,
                        sequence,
                    } => {
                        if s.session
                            .project
                            .as_ref()
                            .is_some_and(|p| p.accepts_source((*build_id, *sequence)))
                        {
                            s.navigate_target(
                                loc.path.clone(),
                                Some(SourceJump::FromPreview {
                                    byte: loc.byte_offset,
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
        if let Some(canvas) = self.session.canvas.take() {
            canvas.update(cx, |v, cx| v.close(w, cx))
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
