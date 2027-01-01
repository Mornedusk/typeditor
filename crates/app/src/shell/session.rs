use super::*;
use crate::contracts::FrameStage;

impl Workbench {
    pub(super) fn new_document(&mut self, w: &mut Window, cx: &mut Cx) {
        let title = self.t(K::NewDocument);
        let root = self.session.project.as_ref().map(|p| p.root().to_owned());
        let root_for_picker = root.clone();
        work(
            w,
            cx,
            move || {
                let mut dialog = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("Typst", &["typ"])
                    .set_file_name("main.typ");
                if let Some(dir) = root_for_picker {
                    dialog = dialog.set_directory(dir)
                }
                let mut path = dialog.save_file()?;
                if !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("typ"))
                {
                    path.set_extension("typ");
                }
                Some(
                    std::fs::File::create_new(&path)
                        .and_then(|_| project::canonical_or_clean(&path)),
                )
            },
            move |s, result, w, cx| match result {
                Some(Ok(path))
                    if root.as_ref().is_some_and(|dir| {
                        path.starts_with(dir)
                            && s.session.project.as_ref().is_some_and(|p| p.root() == dir)
                    }) =>
                {
                    s.navigate(path, None, w, cx)
                }
                Some(Ok(path)) => s.open(path, w, cx),
                Some(Err(e)) => s.notify_error(K::SaveFailed, e, cx),
                None => {}
            },
        );
    }
    pub(super) fn pick(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        let title = self.t(key);
        work(
            w,
            cx,
            move || {
                let dialog = rfd::FileDialog::new().set_title(title);
                if key == K::OpenFile {
                    dialog.pick_file()
                } else {
                    dialog.pick_folder()
                }
            },
            |s, path, w, cx| {
                if let Some(path) = path {
                    s.open(path, w, cx);
                }
            },
        );
    }
    pub(super) fn open(&mut self, path: PathBuf, w: &mut Window, cx: &mut Cx) {
        self.open_request(launch::Open::Path(path), w, cx)
    }
    pub(super) fn open_request(&mut self, request: launch::Open, w: &mut Window, cx: &mut Cx) {
        self.nav.nav_serial += 1;
        let serial = self.nav.nav_serial;
        let mains = self.settings.workspace_mains.clone();
        work(
            w,
            cx,
            move || match request {
                launch::Open::Path(path) => {
                    let file = path.is_file();
                    (project::resolve(path, &mains), file)
                }
                launch::Open::Exact(config) => (project::explicit(config), false),
            },
            move |s, (result, file), w, cx| {
                if s.nav.nav_serial != serial {
                    return;
                }
                // A file picker or recent-file alias can refer to an open,
                // unsaved tab even when root inference found a nested project.
                if file && let Ok(Start::Project(plan)) = &result {
                    let path = plan.config.root.join(&plan.config.main);
                    if let Some(tab) = s.session.tabs.iter().find(|t| t.path == path) {
                        s.activate(tab.id, w, cx);
                        return;
                    }
                }
                match result {
                    Err(e) => s.notify_error(K::OpenFailed, e, cx),
                    Ok(Start::Media(file)) => s.open_attachment(file, w, cx),
                    Ok(Start::Project(plan))
                        if s.session.project.as_ref().is_some_and(|p| {
                            plan.config.root == p.root()
                                && plan
                                    .config
                                    .main
                                    .extension()
                                    .is_some_and(|e| !e.eq_ignore_ascii_case("typ"))
                        }) =>
                    {
                        s.navigate(plan.config.main, None, w, cx)
                    }
                    Ok(_)
                        if s.session.export.busy()
                            || s.session.tabs.iter().any(|t| t.dirty(cx)) =>
                    {
                        s.notify_error(
                            if s.session.export.busy() {
                                K::ExportWriting
                            } else {
                                K::SaveChanges
                            },
                            "",
                            cx,
                        );
                    }
                    Ok(Start::Empty(tree)) => s.browse(tree, w, cx),
                    Ok(Start::Project(config)) => s.load(config, false, w, cx),
                }
            },
        );
        cx.notify()
    }

    pub(super) fn load(
        &mut self,
        plan: impl Into<project::Plan>,
        retain: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.session.export.busy() {
            self.notify_error(K::ExportWriting, "", cx);
            return;
        }
        let plan = plan.into();
        let versions = self.tab_versions(cx);
        let overlays = if retain {
            self.session
                .tabs
                .iter()
                .map(|t| Overlay {
                    path: t.path.clone(),
                    id: t.id,
                    rev: t.view.read(cx).revision(),
                    disk: t.disk,
                    saved: t.saved,
                    text: t.view.read(cx).snapshot(),
                })
                .collect()
        } else {
            vec![]
        };
        self.session.loading = true;
        self.session.generation += 1;
        let serial = self.session.generation;
        let settings = self.settings.clone();
        work(
            w,
            cx,
            move || Project::open(plan, overlays, settings),
            move |s, result, w, cx| {
                if serial != s.session.generation {
                    retire(result, cx);
                    return;
                }
                s.session.loading = false;
                cx.notify();
                if s.tab_versions(cx) != versions
                    || s.session.tabs.iter().any(|t| {
                        t.view.read(cx).is_composing(cx) || t.conflict || (!retain && t.dirty(cx))
                    })
                    || s.session.export.busy()
                {
                    retire(result, cx);
                    s.sync_files(cx);
                    s.notify_error(K::FileChanged, "", cx);
                    return;
                }
                match result {
                    Ok((project, doc)) => {
                        s.install(project, doc, retain, w, cx);
                        s.settings.persist(cx);
                    }
                    Err(e) => {
                        s.sync_files(cx);
                        s.notify_error(K::OpenFailed, e, cx)
                    }
                }
            },
        );
        cx.notify()
    }
    fn tab_versions(&self, cx: &App) -> Vec<(FileId, FileRev, FileRev)> {
        self.session
            .tabs
            .iter()
            .map(|t| (t.id, t.view.read(cx).revision(), t.saved))
            .collect()
    }

    pub(super) fn install(
        &mut self,
        mut p: Project,
        doc: Opened,
        retain: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.clear_citations(cx);
        self.overlay.notice = None;
        self.session.close_queue.clear();
        self.session.closing = None;
        self.dismiss_menu(w, cx);
        self.nav.nav_serial += 1;
        self.nav.follow_serial += 1;
        self.nav.settled = None;
        self.activity.perf = PerfSnapshot::default();
        self.activity.hud = None;
        self.activity.memory = p.compiler.memory_status();
        self.session.drawer = Drawer::default();
        self.notify_drawer(cx);
        self.session.export = Export::default();
        self.layout.tab_strip.invalidate();
        self.rotate_assistant(p.root(), w, cx);
        p.start_lsp(self.settings.lsp_config(), cx);
        if !retain {
            self.nav.history = title::History::default();
            self.set_active_tab(None, cx);
            self.session.tabs.clear();
            self.clear_media(w, cx);
        }
        let root_changed = self
            .session
            .project
            .as_ref()
            .is_some_and(|previous| previous.root() != p.root());
        for t in &mut self.session.tabs {
            let rebase = p.rebased.remove(&t.id);
            let reloaded = rebase.is_some();
            t.view.update(cx, |v, cx| {
                if let Some((rev, doc)) = rebase {
                    v.reload_document(doc, cx);
                    t.saved = rev;
                }
                v.set_preview_snapshot(None, cx);
                v.set_world_provider(Some(Arc::new(p.vfs.clone())), cx);
                v.set_build(p.wanted, cx);
                p.bind_lsp(v, &t.path, self.settings.lsp_enabled, cx);
            });
            if let Some(bib) = &t.bib {
                if root_changed {
                    t.bib = Some(t.make_bib_manager(
                        p.root(),
                        &self.settings,
                        self.session.citations.counts(),
                        w,
                        cx,
                    ));
                } else if reloaded {
                    bib.update(cx, |view, cx| view.reloaded(cx));
                }
            }
        }
        self.session.folder = None;
        self.settings.remember_main(p.root(), p.main());
        self.settings.recent.retain(|path| path != &doc.path);
        self.settings.recent.insert(0, doc.path.clone());
        self.settings.recent.truncate(6);
        w.set_window_title(&format!("{} · {}", p.main().display(), self.t(K::AppName)));
        let build = p.wanted;
        let previous = self.session.project.replace(p);
        retire(previous, cx);
        self.start_canvas(w, cx);
        self.session.sidebar.update(cx, |side, cx| {
            side.update_model(cx, |m| m.expect_build(build))
        });
        self.sync_files(cx);
        if self.session.tabs.iter().all(|t| t.id != doc.id) {
            self.add_tab(doc, w, cx)
        }
        if (!retain || self.session.active.is_none())
            && let Some(p) = &self.session.project
        {
            self.activate(p.vfs.main(), w, cx)
        }
        self.search_changed(cx);
        self.listen_project(w, cx);
        self.refresh_file_state(w, cx);
        self.refresh_citations(true, cx);
        cx.notify()
    }
    pub(super) fn add_tab(&mut self, doc: Opened, w: &mut Window, cx: &mut Cx) {
        let Some(p) = self.session.project.as_ref() else {
            return;
        };
        let view = cx.new(|cx| EditorView::new(doc.doc, &self.settings.editor_theme(), w, cx));
        view.update(cx, |v, cx| {
            v.set_active(false, cx);
            v.set_build(p.wanted, cx);
            v.set_world_provider(Some(Arc::new(p.vfs.clone())), cx);
            self.style_editor(v, w, cx);
            p.bind_lsp(v, &doc.path, self.settings.lsp_enabled, cx);
            if let Some(publication) = p.current() {
                v.publish(publication, w, cx);
            }
        });
        let is_bib = Tab::is_bib(&doc.path);
        let mut subs = vec![
            cx.subscribe_in(&view, w, Self::import_assets),
            cx.subscribe_in(&view, w, Self::lsp_editor_event),
            cx.subscribe_in(&view, w, Self::workspace_history_request),
            cx.observe_in(&view, w, move |s, view, w, cx| {
                s.resume_auto_save(&view, w, cx);
                if is_bib {
                    s.restore_bib_focus(&view.focus_handle(cx), w, cx);
                }
                if s.editor().as_ref() == Some(&view) && !s.find_input_focused(&view, w, cx) {
                    let sel = view.read(cx).selection();
                    if sel.anchor_utf8 != sel.head_utf8 || s.motion.selection_anchor.is_some() {
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&view, w, |s, view, event: &EditorEvent, w, cx| {
                if !s.session.tabs.iter().any(|t| t.view == *view) {
                    return;
                }
                match event {
                    EditorEvent::Committed(edit) => s.commit(edit.clone(), w, cx),
                    EditorEvent::SelectionChanged(_) | EditorEvent::SyntaxModeChanged
                        if s.editor().as_ref() == Some(view) =>
                    {
                        let selection_changed = matches!(event, EditorEvent::SelectionChanged(_));
                        if selection_changed {
                            s.stop_follow(cx);
                        }
                        s.selection(cx);
                        if !selection_changed || !s.find_input_focused(view, w, cx) {
                            cx.notify();
                        }
                    }
                    EditorEvent::Intent(intent) => s.intent(intent.clone(), w, cx),
                    _ => {}
                }
            }),
            cx.subscribe_in(
                &view,
                w,
                |s, view, event: &EditorContextMenuRequested, w, cx| {
                    if s.editor().as_ref() == Some(view) {
                        s.editor_menu(view, event, w, cx);
                    }
                },
            ),
            cx.subscribe_in(&view, w, |s, view, event: &SaveAborted, _, cx| {
                if s.session
                    .tabs
                    .iter()
                    .any(|t| t.view == *view && t.id == event.file_id)
                    && s.session
                        .closing
                        .as_ref()
                        .is_some_and(|op| op.includes(event.file_id))
                {
                    s.abort_close(cx);
                }
            }),
            cx.subscribe_in(&view, w, |s, view, ready: &SaveReady, w, cx| {
                s.save_ready(view, ready, w, cx)
            }),
            cx.subscribe_in(
                &view,
                w,
                |s, view, jump: &typeditor_editor::view::JumpToPreview, w, cx| {
                    if s.editor().as_ref() == Some(view) {
                        s.follow(jump.0, navigation::FollowIntent::Command, w, cx)
                    }
                },
            ),
            cx.subscribe_in(&view, w, |s, view, settled: &CursorSettled, w, cx| {
                if s.editor().as_ref() == Some(view) {
                    let intent = if settled.from_click {
                        navigation::FollowIntent::Click
                    } else {
                        navigation::FollowIntent::Automatic
                    };
                    s.follow(settled.query, intent, w, cx)
                }
            }),
        ];
        self.session.sidebar.update(cx, |s, cx| {
            s.queue_source(p.wanted, doc.source, doc.path.clone(), cx)
        });
        self.layout.tab_strip.invalidate();
        let bib_focus = is_bib.then(|| cx.focus_handle());
        if bib_focus.is_some() {
            subs.push(Self::guard_bib_editor_focus(&view, w, cx));
        }
        let id = doc.id;
        self.session.tabs.push(Tab {
            id: doc.id,
            path: doc.path,
            disk: doc.disk,
            auto_save: Default::default(),
            saved: doc.rev,
            view,
            bib_view: self.settings.bib_view,
            bib: None,
            bib_focus,
            conflict: false,
            _subscriptions: subs,
        });
        self.attach_bib_manager(id, w, cx);
        self.refresh_citations(false, cx);
        self.search_tab_changed(cx);
    }

    fn commit(&mut self, edit: EditTxn, w: &mut Window, cx: &mut Cx) {
        let Some(p) = self.session.project.as_ref() else {
            return;
        };
        let id = edit.id;
        let rev = edit.new_rev;
        if let Some(tab) = self.session.tabs.iter().find(|tab| tab.id == id) {
            p.sync_lsp(
                lsp_panel::LspUpdate::Change(tab.path.clone(), tab.view.read(cx).snapshot()),
                cx,
            );
            self.layout.tab_strip.dirty(id, tab.saved != rev);
        }
        match p.vfs.apply_edit(edit) {
            Ok(build) => {
                self.activity.replay.committed(build, rev);
                if build != p.wanted {
                    self.expect(build, BuildTrigger::Edit, w, cx);
                }
                self.schedule_auto_save(id, w, cx);
            }
            Err(e) => {
                if let Some(tab) = self.session.tabs.iter_mut().find(|t| t.id == id) {
                    tab.conflict = true
                }
                self.notify_error(K::FileChanged, e, cx)
            }
        }
        #[cfg(feature = "desktop")]
        self.diff_changed(w, cx);
        self.search_changed(cx);
        self.refresh_citations(false, cx);
        cx.notify()
    }

    pub(super) fn expect(
        &mut self,
        build: BuildId,
        trigger: BuildTrigger,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.expect_with_manual(build, trigger, false, w, cx);
    }

    pub(super) fn expect_with_manual(
        &mut self,
        build: BuildId,
        trigger: BuildTrigger,
        manual: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(p) = self.session.project.as_mut() else {
            return;
        };
        if build < p.wanted {
            return;
        }
        // A superseding edit can arrive before the previous compiler wake.
        if let Some((manual_id, _)) = p.manual_compile {
            let status = p.compiler.status();
            if build > manual_id || (status.running.is_none() && status.pending.is_none()) {
                p.manual_compile = None;
            }
        }
        p.wanted = build;
        let deferred = p.missing || !self.settings.should_compile(trigger);
        p.deferred = deferred;
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| {
                v.set_compile_deferred(deferred, cx);
                if !deferred || trigger == BuildTrigger::Refresh {
                    v.expect_build(build, trigger == BuildTrigger::Edit);
                }
                cx.notify()
            })
        }
        if !deferred {
            match p.compiler.request_tracked(build, trigger) {
                Ok(ticket) if manual => p.manual_compile = Some((build, ticket)),
                Ok(_) => {}
                Err(e) => {
                    self.session.drawer.compiler_failure(build, &e);
                    self.notify_drawer(cx);
                    self.notify_error(K::CompileFailed, e, cx);
                    return;
                }
            }
        }
        let vfs = p.vfs.clone();
        for t in &self.session.tabs {
            t.view.update(cx, |v, cx| v.set_build(build, cx))
        }
        self.session
            .sidebar
            .update(cx, |s, cx| s.update_model(cx, |m| m.expect_build(build)));
        if self.drawer_visible() && self.session.drawer.tab == drawer::Page::Problems {
            self.notify_drawer(cx);
        }
        if let Some(tab) = self.active() {
            let path = tab.path.clone();
            let id = tab.id;
            // Coalesce source-only outline work during typing.
            cx.spawn_in(w, async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(70))
                    .await;
                if vfs.build_id() != build {
                    return;
                }
                let result = cx.background_spawn(async move { vfs.source(id) }).await;
                if let Ok((rev, source)) = result {
                    let _ =
                        this.update_in(cx, |s, _, cx| {
                            if s.session.project.as_ref().is_some_and(|p| {
                                p.wanted == build && p.vfs.revision(id) == Some(rev)
                            }) && s.session.active == Some(TabId::Text(id))
                            {
                                s.session.sidebar.update(cx, |side, cx| {
                                    side.queue_source(build, source, path, cx)
                                })
                            }
                        });
                }
            })
            .detach();
        }
        cx.notify();
    }

    fn listen_project(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(p) = &self.session.project else {
            return;
        };
        let signals = p.signals.receiver.clone();
        let epoch = p.wanted.project_epoch;
        self.session.updates = Some(cx.spawn_in(w, async move |view, cx| {
            while let Ok(event) = signals.recv().await {
                let result = view.update_in(cx, |s, w, cx| {
                    if s.session
                        .project
                        .as_ref()
                        .is_none_or(|p| p.wanted.project_epoch != epoch)
                    {
                        return false;
                    }
                    match event {
                        project::Signal::Build => {
                            s.refresh_project(w, cx);
                            s.sample(cx);
                        }
                        project::Signal::Tree => {
                            s.refresh_files(w, cx);
                            s.refresh_citations(true, cx);
                        }
                        project::Signal::FileState => {
                            s.refresh_file_state(w, cx);
                            s.refresh_citations(true, cx);
                        }
                    }
                    true
                });
                if !matches!(result, Ok(true)) {
                    break;
                }
            }
        }));
        // A fast initial publication can precede installation of the window.
        self.refresh_project(w, cx);
        self.sample(cx);
    }

    pub(super) fn refresh_project(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(p) = self.session.project.as_mut() else {
            return;
        };
        let status = p.compiler.status();
        if status.running.is_none() && status.pending.is_none() && p.manual_compile.take().is_some()
        {
            cx.notify();
        }
        let build = p.vfs.build_id();
        if build != p.wanted {
            self.expect(build, BuildTrigger::ExternalChange, w, cx);
            #[cfg(feature = "desktop")]
            self.diff_changed(w, cx);
            return;
        }
        if self.activity.replay.running.is_some() && status.running == Some(build) {
            self.activity
                .replay
                .stage(FrameStage::CompileStarted, Some(build));
        }
        if let Some(next) = p.compiler.latest().filter(|b| {
            b.id == build
                && p.latest
                    .as_ref()
                    .is_none_or(|old| old.sequence < b.sequence)
        }) {
            self.publish(next, w, cx);
        }
    }
    pub(super) fn refresh_files(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(p) = self.session.project.as_mut() {
            if p.scanning {
                p.rescan = true;
                return;
            }
            p.scanning = true;
            let build = p.wanted;
            let root = p.root().to_owned();
            let entry = root.join(p.main());
            let prev = p.tree.clone();
            let vfs = p.vfs.clone();
            work(
                w,
                cx,
                move || {
                    let files = prev.refresh(&vfs);
                    (files, !entry.is_file())
                },
                move |s, (files, missing), w, cx| {
                    let Some(p) = s
                        .session
                        .project
                        .as_mut()
                        .filter(|p| p.wanted.project_epoch == build.project_epoch)
                    else {
                        return;
                    };
                    p.scanning = false;
                    let again = std::mem::take(&mut p.rescan);
                    let changed = p.missing != missing;
                    let restored = p.missing && !missing;
                    let update = files.is_some() || changed;
                    let current = p.vfs.build_id();
                    p.missing = missing;
                    if let Some(files) = files {
                        p.tree.merge(files);
                        s.sync_files(cx)
                    }
                    if restored {
                        s.expect(current, BuildTrigger::Refresh, w, cx);
                    } else if changed {
                        s.expect(current, BuildTrigger::ExternalChange, w, cx);
                    }
                    if again {
                        s.refresh_files(w, cx)
                    }
                    if update {
                        cx.notify()
                    }
                },
            );
        }
    }

    fn publish(&mut self, next: Arc<BuildPublication>, w: &mut Window, cx: &mut Cx) {
        let Some(p) = self.session.project.as_mut() else {
            return;
        };
        let build = next.id;
        let sequence = next.sequence;
        if p.vfs.build_id() != build
            || p.latest
                .as_ref()
                .is_some_and(|old| old.sequence >= sequence)
        {
            return;
        }
        if p.manual_compile.is_some_and(|(manual, required_ticket)| {
            build > manual || (build == manual && next.request_ticket >= required_ticket)
        }) {
            p.manual_compile = None;
        }
        self.session.sidebar.update(cx, |s, cx| {
            s.update_model(cx, |m| m.expect_publication(build, sequence))
        });
        if let Some(snapshot) = project::current_success(&next)
            && let Ok(index) = p.compiler.search_index(build)
            // A refresh can publish a different layout with the same BuildId.
            && Arc::ptr_eq(&index.outline, &snapshot.outline)
        {
            self.session.sidebar.update(cx, |s, cx| {
                s.queue_outline(snapshot, index.outline_positions.clone(), cx)
            });
            retire(p.last_search_index.replace(index), cx);
        }
        for tab in &self.session.tabs {
            tab.view.update(cx, |v, cx| {
                // EditorView::publish installs the compiler-issued preview lease.
                v.publish(&next, w, cx);
            })
        }
        #[cfg(feature = "desktop")]
        if let Some(canvas) = &self.session.canvas {
            canvas.update(cx, |v, cx| {
                v.publish_build(&next);
                cx.notify()
            })
        }
        self.activity
            .replay
            .stage(FrameStage::CompileFinished, Some(build));
        let stamp = self.session.drawer.logs.reserve(build);
        let root = p.root().to_owned();
        let old = p.latest.replace(next.clone());
        retire(old, cx);
        // A failed compile may only have reached a fraction of the inputs.
        // Allow this partial graph to seed a new project, never replace a tree.
        let graph = if next.outcome == CompileOutcome::Success || p.dependencies.is_empty() {
            p.compiler.dependency_graph(build).ok()
        } else {
            None
        };
        let main = p.root().join(p.main());
        work(
            w,
            cx,
            move || {
                let problems = drawer::Problems::new(&next.diagnostics);
                let batch = stamp.publication(&root, &main, &next, &problems);
                let deps = graph.as_deref().map(|g| explorer::reachable(Some(g), main));
                (deps, problems, batch)
            },
            move |s, (deps, problems, batch), w, cx| {
                let Some(p) = s
                    .session
                    .project
                    .as_ref()
                    .filter(|p| p.wanted.project_epoch == build.project_epoch)
                else {
                    return;
                };
                let current = p
                    .current()
                    .filter(|pubn| (pubn.id, pubn.sequence) == (build, sequence));
                let publishing_problems = current.is_some();
                let counts_changed = publishing_problems
                    && s.published_counts(p) != Some((problems.errors, problems.warnings));
                let failure_caption_changed = current.is_some_and(|pubn| {
                    pubn.outcome != CompileOutcome::Success
                        && s.session.drawer.counts(pubn).map(|(errors, _)| errors)
                            != Some(problems.errors)
                });
                // Superseded builds still belong in this project's history.
                s.session.drawer.record(batch);
                let mut palette_changed = false;
                if publishing_problems {
                    s.session.drawer.apply(build, sequence, problems);
                    if let Some(deps) = deps
                        && let Some(p) = s.session.project.as_mut()
                        && p.dependencies != deps
                    {
                        p.dependencies = deps;
                        s.sync_files(cx)
                    }
                    palette_changed = matches!(s.overlay.modal, Some(Modal::Palette));
                    if palette_changed {
                        s.search(w, cx);
                    }
                }
                let page = s.session.drawer.tab;
                if s.drawer_visible()
                    && (page == drawer::Page::Build
                        || (page == drawer::Page::Problems && publishing_problems))
                {
                    s.notify_drawer(cx);
                }
                if counts_changed || failure_caption_changed || palette_changed {
                    cx.notify();
                }
            },
        );
        if let Some(query) = self.nav.settled.take() {
            self.resolve_jump(query, w, cx)
        }
        self.selection(cx);
        cx.notify()
    }

    /// Reconcile file-state wakes independently of compiler dependency wakes.
    pub(super) fn refresh_file_state(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(p) = &mut self.session.project else {
            return;
        };
        let epoch = p.wanted.project_epoch;
        let mut reload = Vec::new();
        for t in &mut self.session.tabs {
            let current = t.view.read(cx).revision();
            let changed = p.vfs.revision(t.id) != Some(current);
            if p.vfs.has_conflict(t.id)
                || (changed && (t.dirty(cx) || t.view.read(cx).is_composing(cx)))
            {
                t.conflict = true;
                cx.notify();
            } else if changed && !t.conflict {
                reload.push((t.id, t.path.clone(), current, t.view.clone()));
            }
        }
        for (id, path, expected, view) in reload {
            let task = p.tab_task(cx, move |vfs| Opened::inspect(vfs, &path));
            deliver(w, cx, task, move |s, result, w, cx| {
                let Some(p) = s
                    .session
                    .project
                    .as_ref()
                    .filter(|p| p.wanted.project_epoch == epoch)
                else {
                    return;
                };
                let Some(t) = s
                    .session
                    .tabs
                    .iter_mut()
                    .find(|t| t.view == view && t.saved == expected)
                else {
                    return;
                };
                let Ok(project::TabContent::Document(doc)) = result else {
                    t.conflict = true;
                    cx.notify();
                    return;
                };
                if doc.id != id || p.vfs.revision(id) != Some(doc.rev) {
                    return;
                }
                if t.dirty(cx)
                    || t.conflict
                    || view.read(cx).is_composing(cx)
                    || p.vfs.has_conflict(id)
                {
                    t.conflict = true;
                    cx.notify();
                    return;
                }
                t.saved = doc.rev;
                s.layout.tab_strip.dirty(id, false);
                view.update(cx, |v, cx| {
                    v.reload_document(doc.doc, cx);
                    p.sync_lsp(
                        lsp_panel::LspUpdate::Change(t.path.clone(), v.snapshot()),
                        cx,
                    );
                    v.set_build(p.wanted, cx);
                    t.disk = doc.disk;
                });
                if let Some(bib) = &t.bib {
                    bib.update(cx, |view, cx| view.reloaded(cx));
                }
                view.update(cx, |v, cx| s.style_editor(v, w, cx));
                #[cfg(feature = "desktop")]
                s.diff_changed(w, cx);
                s.selection(cx);
                s.search_changed(cx);
                s.refresh_citations(false, cx);
                cx.notify();
            });
        }
    }
    pub(super) fn close_tab(&mut self, id: FileId, discard: bool, w: &mut Window, cx: &mut Cx) {
        let Some(tab) = self.session.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        if tab.dirty(cx) || tab.conflict {
            if !discard {
                self.show(Modal::Unsaved(Some(id)), w, cx);
                return;
            }
            let Some(p) = &self.session.project else {
                return;
            };
            let vfs = p.vfs.clone();
            let Some(rev) = vfs.revision(id) else { return };
            let view = tab.view.clone();
            let edit_rev = view.read(cx).revision();
            work(
                w,
                cx,
                move || vfs.discard(id, rev),
                move |s, result, w, cx| {
                    if let Err(e) = result {
                        s.session.close_queue.clear();
                        s.notify_error(K::FileChanged, e, cx);
                        return;
                    }
                    if view.read(cx).revision() == edit_rev
                        && s.session.tabs.iter().any(|t| t.view == view)
                    {
                        s.remove_tab(id, w, cx);
                        s.close_next(w, cx);
                    }
                },
            );
        } else {
            self.remove_tab(id, w, cx)
        }
    }
    pub(super) fn remove_tab(&mut self, id: FileId, w: &mut Window, cx: &mut Cx) {
        #[cfg(feature = "desktop")]
        self.diff_tab_closed(id, w, cx);
        if let Some(p) = &mut self.session.project {
            if let Some(tab) = self.session.tabs.iter().find(|t| t.id == id) {
                p.sync_lsp(lsp_panel::LspUpdate::Close(tab.path.clone()), cx);
                tab.view
                    .update(cx, |v, cx| v.set_lsp_client(None, None, cx));
            }
            let epoch = p.wanted.project_epoch;
            let release = p.tab_task(cx, move |vfs| vfs.release_clean(id));
            deliver(w, cx, release, move |s, (), _, cx| {
                if s.session
                    .project
                    .as_ref()
                    .is_some_and(|project| project.wanted.project_epoch == epoch)
                {
                    s.refresh_citations(true, cx);
                }
            });
        }
        if let Some(tab) = self.session.tabs.iter().find(|tab| tab.id == id)
            && project::is_typ(&tab.path)
        {
            tab.view.update(cx, |v, _| v.set_citations(Arc::from([])));
        }
        self.nav.history.remove(TabId::Text(id));
        let closing_active = self.session.active == Some(TabId::Text(id));
        if closing_active {
            self.set_active_tab(None, cx);
        }
        self.layout.tab_strip.invalidate();
        self.session.tabs.retain(|t| t.id != id);
        self.refresh_citations(false, cx);
        self.search_changed(cx);
        if closing_active {
            self.select_remaining(w, cx);
        }
        cx.notify()
    }
    pub(super) fn can_close(&mut self, w: &mut Window, cx: &mut Cx) -> bool {
        if self.session.closing.is_some() {
            return false;
        }
        if self.session.export.busy() {
            self.show(Modal::Export, w, cx);
            return false;
        }
        if self
            .session
            .tabs
            .iter()
            .any(|t| t.dirty(cx) || t.view.read(cx).is_composing(cx))
        {
            self.show(Modal::Unsaved(None), w, cx);
            return false;
        }
        self.close_canvas(w, cx);
        self.clear_media(w, cx);
        self.clear_citations(cx);
        true
    }
}
impl Workbench {
    pub(super) fn save_copy(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(tab) = self.active() else { return };
        let rope = tab.view.read(cx).snapshot();
        let title = self.t(K::SaveAs);
        let filename = name(&tab.path);
        work(
            w,
            cx,
            move || -> std::io::Result<()> {
                use std::io::Write;
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(title)
                    .set_file_name(filename)
                    .save_file()
                {
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(path)?;
                    file.write_all(rope.to_string().as_bytes())?;
                    file.sync_all()?;
                }
                Ok(())
            },
            |s, result, _, cx| {
                if let Err(e) = result {
                    s.notify_error(K::SaveFailed, e, cx)
                }
            },
        )
    }
}
