//! One floating control bound to the current editor. The editor owns the
//! match set, active index, highlight layers and undo transactions.
use super::*;
use std::ops::Range;
use typeditor_editor::view::{FindQuery, FindStatus, ReplaceOptions};
use typeditor_sidebar::panels::search::field;
use typeditor_theme::ui::{
    ControlSize, Elevation, UiButton, UiDisclosure, UiPopoverFrame, UiToggle,
};

#[derive(Default)]
pub(super) struct FindDefaults {
    query: FindQuery,
    options: ReplaceOptions,
}

pub(super) struct FindBarView {
    owner: WeakEntity<Workbench>,
    focus: FocusHandle,
    inputs: [Entity<InputState>; 2],
    subscriptions: Vec<Subscription>,
    target: Option<Editor>,
    expanded: bool,
    query: FindQuery,
    status: FindStatus,
    options: ReplaceOptions,
    selection: Option<Range<usize>>,
}

type FindCx<'a> = Context<'a, FindBarView>;

#[derive(Clone, Copy)]
enum Command {
    Toggle,
    Case,
    Word,
    Regex,
    Selection,
    Prev,
    Next,
    Close,
    Preserve,
    Replace,
    All,
    FocusInput(usize),
}

fn placeholders(tr: &I18nBundle) -> [&str; 2] {
    [K::Search, K::Replace].map(|key| tr.text(key))
}

impl FindBarView {
    fn new(
        owner: Entity<Workbench>,
        editor: Editor,
        defaults: FindDefaults,
        tr: &I18nBundle,
        w: &mut Window,
        cx: &mut FindCx,
    ) -> Self {
        let hints = placeholders(tr);
        let values = [&defaults.query.pattern, &defaults.options.replacement];
        let inputs = std::array::from_fn(|i| {
            cx.new(|cx| {
                let mut state = InputState::new(w, cx).placeholder(hints[i].to_owned());
                state.set_value(values[i].as_str(), w, cx);
                state
            })
        });
        let mut subscriptions: Vec<_> = inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                cx.subscribe(input, move |s, input, event: &InputEvent, cx| {
                    match event {
                        InputEvent::Focus | InputEvent::Blur => {}
                        InputEvent::Change if !input.read(cx).is_composing() => {
                            let value = input.read(cx).value().to_string();
                            if i == 1 {
                                s.options.replacement = value;
                            } else if value != s.query.pattern {
                                s.query.pattern = value;
                                s.install(cx);
                            }
                        }
                        _ => return,
                    }
                    cx.notify();
                })
            })
            .collect();
        subscriptions.push(cx.subscribe(&editor, |bar, _, event: &EditorEvent, cx| {
            if let EditorEvent::Committed(edit) = event {
                bar.shift(edit);
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe(&editor, |bar, editor, cx| {
            let status = editor.read(cx).find_status();
            if bar.status != status {
                bar.status = status;
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe_in(&owner, w, |bar, owner, w, cx| {
            let hints = placeholders(&owner.read(cx).tr);
            let changes: [_; 2] = std::array::from_fn(|i| {
                let current = bar.inputs[i].read(cx).presentation();
                (current.placeholder().as_ref() != hints[i]).then(|| hints[i].to_owned())
            });
            for (input, hint) in bar.inputs.iter().zip(changes) {
                if let Some(hint) = hint {
                    input.update(cx, |input, cx| input.set_placeholder(hint, w, cx));
                }
            }
        }));
        subscriptions.push(cx.on_release(|bar, cx| bar.detach(cx)));
        Self {
            owner: owner.downgrade(),
            focus: cx.focus_handle(),
            inputs,
            subscriptions,
            status: editor.read(cx).find_status(),
            target: Some(editor),
            expanded: false,
            query: defaults.query,
            options: defaults.options,
            selection: None,
        }
    }
    fn install(&self, cx: &mut FindCx) {
        if let Some(editor) = &self.target {
            editor.update(cx, |view, cx| {
                view.set_find_query(Some(self.query.clone()), cx)
            });
        }
    }

    // Keep the captured scope valid for the next option change, even after
    // replacement, undo, or edits made while the bar is open.
    fn shift(&mut self, edit: &EditTxn) {
        let Some(scope) = &mut self.selection else {
            return;
        };
        let old = &edit.range_utf8;
        let map = |at: usize, right: bool| {
            if at < old.start || (right && at == old.start && !old.is_empty()) {
                at
            } else if at > old.end || (at == old.end && !old.is_empty()) {
                at - old.len() + edit.inserted.len()
            } else {
                old.start + if right { edit.inserted.len() } else { 0 }
            }
        };
        *scope = map(scope.start, false)..map(scope.end, true);
        if self.query.in_selection.is_some() {
            self.query.in_selection = Some(scope.clone());
        }
    }
    fn detach(&mut self, cx: &mut App) {
        self.subscriptions.clear();
        if let Some(view) = self.target.take() {
            view.update(cx, |e, cx| e.set_find_query(None, cx));
        }
        self.query.in_selection = None;
        self.selection = None;
    }

    fn show(&mut self, expanded: bool, w: &mut Window, cx: &mut FindCx) {
        let Some(editor) = &self.target else { return };
        if self.focused_input(w, cx).is_none() {
            self.selection = selection(editor.read(cx));
            self.query.in_selection = None;
            if let Some(range) = self.selection.clone() {
                let rope = editor.read(cx).snapshot();
                if rope.offset_to_point(range.start).row == rope.offset_to_point(range.end).row {
                    let text = rope.slice(range).to_string();
                    if !text.contains(['\n', '\r']) {
                        self.query.pattern = text.clone();
                        self.inputs[0].update(cx, |i, cx| i.set_value(text, w, cx));
                    }
                }
            }
        }
        self.expanded = expanded;
        self.install(cx);
        self.focus_input(0, w, cx);
        cx.notify();
    }

    fn focus_input(&self, index: usize, w: &mut Window, cx: &mut FindCx) {
        self.inputs[index].update(cx, |input, cx| {
            input.focus(w, cx);
            input.select_all(w, cx);
        });
    }

    fn focused_input(&self, w: &Window, cx: &App) -> Option<usize> {
        self.inputs
            .iter()
            .position(|i| i.focus_handle(cx).is_focused(w))
    }

    fn key(&self, key: &str, m: Modifiers, w: &Window, cx: &App) -> Option<Command> {
        let editor = self.target.as_ref()?;
        let input = self.focused_input(w, cx);
        if input.is_some_and(|i| self.inputs[i].read(cx).is_composing()) {
            return None;
        }
        Some(match key {
            "escape"
                if input.is_some()
                    || self.focus.contains_focused(w, cx)
                    || editor.focus_handle(cx).is_focused(w) =>
            {
                Command::Close
            }
            "enter" if m.secondary(cx) && m.alt && self.expanded && input.is_some() => Command::All,
            "enter" if input.is_some() && !m.alt && !m.secondary(cx) => {
                if m.shift {
                    Command::Prev
                } else if input == Some(1) {
                    Command::Replace
                } else {
                    Command::Next
                }
            }
            "tab"
                if input == Some(usize::from(m.shift))
                    && self.expanded
                    && !m.secondary(cx)
                    && !m.alt =>
            {
                Command::FocusInput(usize::from(!m.shift))
            }
            _ => return None,
        })
    }

    fn command(&mut self, command: Command, w: &mut Window, cx: &mut FindCx) {
        let Some(editor) = &self.target else { return };
        match command {
            Command::Close => {
                let owner = self.owner.clone();
                let id = cx.entity_id();
                w.defer(cx, move |w, cx| {
                    let Some(owner) = owner.upgrade() else { return };
                    owner.update(cx, |s, cx| {
                        if s.find.as_ref().is_some_and(|bar| bar.entity_id() == id) {
                            s.close_find(cx);
                            s.focus_editor(w, cx);
                        }
                    });
                });
                return;
            }
            Command::FocusInput(index) => self.focus_input(index, w, cx),
            Command::Toggle => {
                self.expanded = !self.expanded;
                if !self.expanded {
                    self.inputs[0].update(cx, |i, cx| i.focus(w, cx));
                }
            }
            Command::Preserve => self.options.preserve_case = !self.options.preserve_case,
            Command::Prev | Command::Next | Command::Replace | Command::All => {
                editor.update(cx, |e, cx| match command {
                    Command::Prev => {
                        e.find_prev(cx);
                    }
                    Command::Next => {
                        e.find_next(cx);
                    }
                    Command::Replace => {
                        e.replace_active(&self.options, cx);
                    }
                    _ => {
                        e.replace_all(&self.options, cx);
                    }
                });
            }
            _ => {
                let q = &mut self.query;
                match command {
                    Command::Case => q.case_sensitive = !q.case_sensitive,
                    Command::Word => q.whole_word = !q.whole_word,
                    Command::Regex => q.use_regex = !q.use_regex,
                    _ => {
                        if q.in_selection.is_some() {
                            q.in_selection = None;
                        } else {
                            if self.selection.is_none() {
                                self.selection = selection(editor.read(cx));
                            }
                            q.in_selection = self.selection.clone();
                        }
                    }
                }
                self.install(cx);
            }
        }
        cx.notify();
    }
}

fn selection(view: &EditorView) -> Option<Range<usize>> {
    let sel = view.selection();
    let (a, b) = (sel.anchor_utf8, sel.head_utf8);
    (a != b).then_some(a.min(b)..a.max(b))
}

impl Workbench {
    pub(super) fn show_find(&mut self, expanded: bool, w: &mut Window, cx: &mut Cx) {
        let Some(editor) = self.editor() else { return };
        if self.layout.preset == LayoutPreset::Review {
            self.layout(LayoutPreset::Split, w, cx);
        }
        self.layout.temporary = false;
        self.sync_find_target(cx);
        let bar = self.find.get_or_insert_with(|| {
            let owner = cx.entity();
            let defaults = std::mem::take(&mut self.find_defaults);
            cx.new(|cx| FindBarView::new(owner, editor, defaults, &self.tr, w, cx))
        });
        bar.update(cx, |bar, cx| bar.show(expanded, w, cx));
        cx.notify();
    }

    pub(super) fn find_key(
        &mut self,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let Some(bar) = &self.find else { return false };
        let Some(command) = bar.read(cx).key(key, m, w, cx) else {
            return false;
        };
        if matches!(command, Command::Close) {
            self.close_find(cx);
            self.focus_editor(w, cx);
        } else {
            bar.update(cx, |bar, cx| bar.command(command, w, cx));
        }
        true
    }

    pub(super) fn close_find(&mut self, cx: &mut Cx) {
        if let Some(bar) = self.find.take() {
            self.find_defaults = bar.update(cx, |bar, cx| {
                bar.detach(cx);
                FindDefaults {
                    query: std::mem::take(&mut bar.query),
                    options: std::mem::take(&mut bar.options),
                }
            });
            cx.notify();
        }
    }

    pub(super) fn sync_find_target(&mut self, cx: &mut Cx) {
        if self
            .find
            .as_ref()
            .is_some_and(|bar| bar.read(cx).target != self.editor())
        {
            self.close_find(cx);
        }
    }

    pub(super) fn find_input_focused(&self, editor: &Editor, w: &Window, cx: &App) -> bool {
        self.find.as_ref().is_some_and(|bar| {
            let bar = bar.read(cx);
            bar.target.as_ref() == Some(editor) && bar.focused_input(w, cx).is_some()
        })
    }
}

impl Render for FindBarView {
    fn render(&mut self, _: &mut Window, cx: &mut FindCx) -> impl IntoElement {
        let (Some(editor), Some(owner)) = (&self.target, self.owner.upgrade()) else {
            return Empty.into_any_element();
        };
        let shell = owner.read(cx);
        let mode = shell.theme.mode();
        let ui = shell.ui();
        let host = shell.theme.popup_bg();
        let status = &self.status;
        let bind = |button: Stateful<Div>, id: &'static str, cmd| {
            button
                .debug_selector(move || id.into())
                .size(px(22.))
                .flex_shrink_0()
                .justify_center()
                .p_0()
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .on_click(cx.listener(move |s, _, w, cx| s.command(cmd, w, cx)))
        };
        let tool = |id, icon, hint, cmd| {
            bind(
                UiButton::new(id, mode, host, hint)
                    .size(ControlSize::Sm)
                    .icon_only(icon)
                    .build(),
                id,
                cmd,
            )
        };
        let text_toggle = |id, text: &'static str, hint: String, pressed, cmd| {
            bind(
                UiToggle::new(id, mode, ui.bg_elevated, hint.clone(), pressed)
                    .size(ControlSize::Sm)
                    .frame()
                    .icon_hint(hint)
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(text == "ab", |d| d.underline())
                            .child(text),
                    ),
                id,
                cmd,
            )
        };
        let query = field(&self.inputs[0], mode, "find-query", cx)
            .child(text_toggle(
                "find-case",
                "Aa",
                shell.t(K::MatchCase),
                self.query.case_sensitive,
                Command::Case,
            ))
            .child(text_toggle(
                "find-word",
                "ab",
                shell.t(K::WholeWord),
                self.query.whole_word,
                Command::Word,
            ))
            .child(text_toggle(
                "find-regex",
                ".*",
                shell.t(K::UseRegex),
                self.query.use_regex,
                Command::Regex,
            ));
        let counter = if status.error.is_some() {
            shell.t(K::RegexError)
        } else if self.query.pattern.is_empty() {
            String::new()
        } else if status.total == 0 {
            shell.t(K::FindNoResults)
        } else {
            format!("{} / {}", status.active_1based, status.total)
        };
        let count = div()
            .id("find-count")
            .debug_selector(|| "find-count".into())
            .text_size(px(12.))
            .text_color(rgb(if status.total == 0 {
                ui.diagnostic_error
            } else {
                ui.text_secondary
            }))
            .whitespace_nowrap()
            .child(counter)
            .when_some(status.error.clone(), |d, err| {
                d.tooltip(move |w, cx| Tooltip::new(err.clone()).build(w, cx))
            });
        let nav = row()
            .gap(px(2.))
            .flex_shrink_0()
            .child(count)
            .child(tool(
                "find-prev",
                "up",
                format!("{}  Shift+Enter", shell.t(K::PreviousMatch)),
                Command::Prev,
            ))
            .child(tool(
                "find-next",
                "down",
                format!("{}  Enter", shell.t(K::NextMatch)),
                Command::Next,
            ))
            .child(bind(
                UiToggle::new(
                    "find-selection",
                    mode,
                    host,
                    shell.t(K::FindInSelection),
                    status.in_selection,
                )
                .size(ControlSize::Sm)
                .icon_only("selection")
                .build(),
                "find-selection",
                Command::Selection,
            ))
            .child(tool(
                "find-close",
                "close",
                format!("{}  Esc", shell.t(K::Close)),
                Command::Close,
            ));
        let width = match shell.layout.grid.panes {
            pane_grid::Center::Pair(split) => split.editor,
            pane_grid::Center::Write(Some(width)) => width,
            _ => shell.layout.grid.center,
        };
        let tight = width < 410.;
        let expand = bind(
            UiDisclosure::new(
                "find-expand",
                mode,
                host,
                shell.t(K::ToggleReplace),
                self.expanded,
            )
            .size(ControlSize::Sm)
            .build(),
            "find-expand",
            Command::Toggle,
        )
        .h_auto()
        .self_stretch();
        let mut top = row().gap(px(4.)).child(query);
        let mut lines = col().flex_1().gap(px(4.));
        if tight {
            lines = lines.child(top).child(nav.justify_end());
        } else {
            top = top.child(nav);
            lines = lines.child(top);
        }
        if self.expanded {
            lines = lines.child(
                row()
                    .gap(px(4.))
                    .child(
                        field(&self.inputs[1], mode, "find-replacement", cx).child(text_toggle(
                            "find-preserve",
                            "AB",
                            shell.t(K::PreserveCase),
                            self.options.preserve_case,
                            Command::Preserve,
                        )),
                    )
                    .child(tool(
                        "find-replace",
                        "replace",
                        format!("{}  Enter", shell.t(K::Replace)),
                        Command::Replace,
                    ))
                    .child(tool(
                        "find-replace-all",
                        "replace-all",
                        format!(
                            "{}  {}",
                            shell.t(K::ReplaceAll),
                            dialogs::keys("Ctrl+Alt+Enter")
                        ),
                        Command::All,
                    )),
            );
        }
        let mut widget = UiPopoverFrame::new(mode, Elevation::Floating)
            .build()
            .track_focus(&self.focus)
            .tab_group()
            .debug_selector(|| "find-widget".into())
            .occlude()
            .w(px((width - 36.).clamp(0., 480.)))
            .p(px(5.))
            .text_color(rgb(ui.text_primary))
            .child(row().gap(px(4.)).child(expand).child(lines))
            .into_any_element();
        let editor = editor.clone();
        // The editor prepaints first, so both the revealed match and the
        // responsive row count belong to this frame, even after a resize.
        canvas(
            move |viewport, w, cx| {
                let bar = widget.layout_as_root(
                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                    w,
                    cx,
                );
                let target = editor.update(cx, |view, cx| {
                    if let Some(anchor) = view.selection_pill_anchor() {
                        return Some(anchor.first_row.union(&anchor.last_row));
                    }
                    let selection = view.selected_text_range(false, w, cx)?;
                    view.bounds_for_range(selection.range, viewport, w, cx)
                });
                let gap = px(8.);
                let top = viewport.top() + gap;
                let bottom = viewport.bottom() - gap - bar.height;
                let below = target.is_some_and(|r| {
                    let above_space = r.top() - (top + bar.height);
                    r.bottom() > viewport.top()
                        && above_space < gap
                        && bottom - r.bottom() > above_space
                });
                let x = (viewport.right() - px(14.) - bar.width).max(viewport.left());
                let y = if below { bottom } else { top };
                widget.prepaint_at(point(x, y), w, cx);
                widget
            },
            |_, mut widget, w, cx| widget.paint(w, cx),
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use super::*;
    use crate::shell::tests::{WORKFLOW, project_window};
    use std::prelude::v1::test;
    use std::{cell::Cell, rc::Rc};

    fn count_notifications<T: 'static>(
        view: &Entity<T>,
        cx: &mut App,
    ) -> (Rc<Cell<usize>>, Subscription) {
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        let subscription = cx.observe(view, move |_, _| observed.set(observed.get() + 1));
        (count, subscription)
    }

    #[test]
    fn typing_matching_queries_and_replacement_only_notifies_find_bar() {
        let _lane = WORKFLOW.lock();
        // The editor scans large sources asynchronously. The comment keeps the
        // document single-page while putting both query forms on the worker.
        let comment_line = format!("{}\n", "x".repeat(256));
        let source = format!("red red rose\n/*\n{}*/", comment_line.repeat(256));
        let (_dir, app, mut v, shell) = project_window(&source);
        v.update(|w, cx| shell.update(cx, |s, cx| s.show_find(true, w, cx)));

        // Raster workers run outside GPUI's executor. Let the first main-page
        // image and any background rasters settle, then drain the frame
        // callbacks that propagate cache changes to the workbench.
        let start = Instant::now();
        loop {
            v.run_until_parked();
            let (stats, sampled, thumbnails_allowed, callbacks) = v.update(|w, cx| {
                let s = shell.read(cx);
                let stats = s.session.canvas.as_ref().unwrap().read(cx).stats();
                let sampled = s.activity.perf.cache_used_bytes;
                let thumbnails_allowed = s.activity.memory.allow_thumbnails();
                (
                    stats,
                    sampled,
                    thumbnails_allowed,
                    w.simulate_next_frame(cx),
                )
            });
            if callbacks == 0
                && stats.reserved + stats.ready + stats.retiring == 0
                && stats.active_workers + stats.queued + stats.ready_items == 0
                && stats.resident_effective > stats.thumbnails
                // The single page's warm thumbnail may start after indexing.
                && (!thumbnails_allowed || stats.thumbnails > 0)
                && sampled == Some(stats.used() as u64)
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "preview did not settle: {stats:?}, sampled cache bytes {sampled:?}, thumbnails allowed {thumbnails_allowed}, frame callbacks {callbacks}"
            );
            std::thread::yield_now();
        }
        let (bar, editor, (child, _child), (parent, _parent)) = v.update(|_, cx| {
            let s = shell.read(cx);
            let bar = s.find.clone().unwrap();
            let editor = s.editor().unwrap();
            let child = count_notifications(&bar, cx);
            let parent = count_notifications(&shell, cx);
            (bar, editor, child, parent)
        });

        for (text, total) in [("r", 3), ("ed", 2)] {
            child.set(0);
            v.simulate_input(text);
            v.run_until_parked();
            assert!(child.get() > 0);
            assert_eq!(parent.get(), 0);
            v.update(|_, cx| {
                assert_eq!(editor.read(cx).find_status().total, total);
                assert_eq!(bar.read(cx).status.total, total);
                assert_eq!(editor.read(cx).selection().head_utf8, 0);
            });
        }
        v.update(|w, cx| {
            bar.update(cx, |bar, cx| bar.command(Command::Regex, w, cx));
            assert!(editor.read(cx).find_status().pending);
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let status = &bar.read(cx).status;
            assert!(!status.pending);
            assert_eq!(status.total, 2);
            assert_eq!(*status, editor.read(cx).find_status());
        });
        assert_eq!(parent.get(), 0);

        v.simulate_keystrokes("tab");
        v.run_until_parked();
        child.set(0);
        v.simulate_input("green");
        v.run_until_parked();
        assert!(child.get() > 0);
        assert_eq!(parent.get(), 0);
        v.update(|_, cx| assert_eq!(bar.read(cx).options.replacement, "green"));
        app.quit();
    }

    #[test]
    fn close_and_target_switch_release_bar_and_keep_unscoped_defaults() {
        let _lane = WORKFLOW.lock();
        let (dir, app, mut v, shell) = project_window("red\nred\nred");
        let (editor, bar, input) = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let editor = s.editor().unwrap();
                editor.update(cx, |e, cx| e.select_range(0..7, w, cx));
                s.show_find(true, w, cx);
                let bar = s.find.clone().unwrap();
                let input = bar.read(cx).inputs[0].clone();
                (editor, bar, input)
            })
        });
        v.run_until_parked();
        v.simulate_input("red");
        v.update(|w, cx| {
            bar.update(cx, |bar, cx| {
                bar.command(Command::Selection, w, cx);
                bar.command(Command::Case, w, cx);
            });
            assert_eq!(editor.read(cx).find_status().total, 2);
        });
        let (child, _child) = v.update(|_, cx| count_notifications(&bar, cx));
        v.update(|w, cx| {
            bar.update(cx, |bar, cx| bar.command(Command::Close, w, cx));
        });
        v.run_until_parked();
        v.update(|w, cx| {
            assert!(shell.read(cx).find.is_none());
            assert!(editor.focus_handle(cx).is_focused(w));
            assert_eq!(editor.read(cx).find_status(), FindStatus::default());
        });
        child.set(0);
        v.update(|w, cx| {
            input.update(cx, |input, cx| input.replace_all("stale", w, cx));
            editor.update(cx, |editor, cx| {
                assert!(editor.insert_text(Some(0..0), "prefix ", w, cx));
            });
        });
        v.run_until_parked();
        assert_eq!(child.get(), 0);
        let old_bar = bar.downgrade();
        drop(bar);
        v.update(|w, cx| {
            assert!(old_bar.upgrade().is_none());
            shell.update(cx, |s, cx| {
                s.show_find(false, w, cx);
                let bar = s.find.as_ref().unwrap().read(cx);
                assert!(bar.query.case_sensitive);
                assert_eq!(bar.query.pattern, "red");
                assert!(bar.query.in_selection.is_none());
                s.navigate(dir.0.join("src/chapter.typ"), None, w, cx);
            });
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_ne!(s.editor().unwrap(), editor);
            assert!(s.find.is_none());
            assert_eq!(editor.read(cx).find_status(), FindStatus::default());
        });
        assert!(v.debug_bounds("find-widget").is_none());
        app.quit();
    }

    #[test]
    fn committed_edit_shifts_scope_and_notifies_child_with_isolated_editor() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = crate::shell::assistant::test_window();
        let (bar, editor) = v.update(|w, cx| {
            let s = shell.read(cx);
            let theme = s.settings.editor_theme();
            let tr = s.tr.clone();
            let doc = EditorDocument::from_source(
                "isolated.typ",
                FileRev(0),
                BuildId::default(),
                typst::syntax::Source::detached("red\nred"),
            );
            let editor = cx.new(|cx| EditorView::new(doc, &theme, w, cx));
            let bar = cx.new(|cx| {
                FindBarView::new(
                    shell.clone(),
                    editor.clone(),
                    FindDefaults::default(),
                    &tr,
                    w,
                    cx,
                )
            });
            bar.update(cx, |bar, _| {
                bar.selection = Some(0..7);
                bar.query.in_selection = bar.selection.clone();
            });
            (bar, editor)
        });
        v.run_until_parked();
        let ((child, _child), (parent, _parent)) = v.update(|_, cx| {
            (
                count_notifications(&bar, cx),
                count_notifications(&shell, cx),
            )
        });
        v.update(|w, cx| {
            editor.update(cx, |editor, cx| {
                assert!(editor.insert_text(Some(0..0), "!", w, cx));
            });
        });
        v.run_until_parked();
        assert_eq!(child.get(), 1);
        assert_eq!(parent.get(), 0);
        v.update(|_, cx| assert_eq!(bar.read(cx).query.in_selection, Some(0..8)));
        app.quit();
    }

    #[test]
    fn both_find_fields_keep_their_text_and_actions_fixed_through_focus() {
        use typeditor_theme::contracts::ThemeProvider;
        let _lane = WORKFLOW.lock();
        for light in [false, true] {
            let (_dir, app, mut v, shell) = project_window("abc");
            let (inputs, idle) = v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    use crate::shell::K;
                    s.command(if light { K::ThemeLight } else { K::ThemeDark }, w, cx);
                    s.command(K::LanguageZhCn, w, cx);
                    s.show_find(true, w, cx);
                    (
                        s.find.as_ref().unwrap().read(cx).inputs.clone(),
                        s.theme.mode().surfaces().control_border,
                    )
                })
            });
            v.run_until_parked();
            assert_eq!(idle, if light { 0xC2C8D2 } else { 0x4E5157 });
            v.update(|_, cx| {
                for (input, hint) in inputs.iter().zip(["搜索", "替换"]) {
                    assert_eq!(input.read(cx).presentation().placeholder().as_ref(), hint);
                }
            });
            let frames = [0, 1].map(|focused| {
                v.update(|w, cx| w.focus(&inputs[focused].focus_handle(cx), cx));
                v.run_until_parked();
                [
                    (0, "find-query", "find-case"),
                    (1, "find-replacement", "find-preserve"),
                ]
                .map(|(index, id, icon)| {
                    let host = v.debug_bounds("find-widget").unwrap();
                    let frame = v.debug_bounds(id).unwrap();
                    let icon = v.debug_bounds(icon).unwrap();
                    let text = v.update(|w, cx| {
                        crate::shell::tests::assert_field_paint(
                            w,
                            frame,
                            host,
                            if focused == index { 0x3574F0 } else { idle },
                        );
                        inputs[index].read(cx).text_bounds().unwrap()
                    });
                    (frame, icon, text)
                })
            });
            assert_eq!(frames[0], frames[1]);
            let query = v.debug_bounds("find-query").unwrap();
            let host = v.debug_bounds("find-widget").unwrap();
            v.simulate_mouse_move(query.center(), None, Default::default());
            v.run_until_parked();
            v.update(|w, cx| {
                let hover = shell.read(cx).theme.mode().surfaces().control_border_hover;
                crate::shell::tests::assert_field_paint(w, query, host, hover);
            });
            v.update(|w, cx| shell.update(cx, |s, cx| s.command(K::LanguageEnUs, w, cx)));
            v.run_until_parked();
            v.update(|_, cx| {
                for (input, hint) in inputs.iter().zip(["Search", "Replace"]) {
                    assert_eq!(input.read(cx).presentation().placeholder().as_ref(), hint);
                }
            });
            app.quit();
        }
    }

    #[test]
    fn replace_bar_clears_the_active_row_in_both_themes() {
        let _lane = WORKFLOW.lock();
        let source = "= 示例\n\n这里研究螺旋波\n四\n五\n六\n七\n八\n九\n另一个螺旋波";
        for light in [false, true] {
            let (_dir, app, mut v, shell) = project_window(source);
            let editor = v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    use crate::shell::K;
                    s.command(if light { K::ThemeLight } else { K::ThemeDark }, w, cx);
                    let editor = s.editor().unwrap();
                    editor.update(cx, |e, cx| e.select_range(0..0, w, cx));
                    editor
                })
            });
            v.run_until_parked();
            v.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-h"
            } else {
                "ctrl-h"
            });
            v.simulate_input("螺旋波");
            for (index, at_bottom) in [(1, true), (2, false), (1, true)] {
                v.run_until_parked();
                let row = v.update(|_, cx| {
                    let view = editor.read(cx);
                    assert_eq!(view.find_status().active_1based, index);
                    let anchor = view.selection_pill_anchor().unwrap();
                    assert_eq!(&source[anchor.range_utf8], "螺旋波");
                    anchor.first_row
                });
                let bar = v.debug_bounds("find-widget").unwrap();
                let viewport = v.debug_bounds("editor-viewport").unwrap();
                assert!(v.debug_bounds("find-replace").is_some());
                assert_eq!(bar.right(), viewport.right() - px(14.));
                if at_bottom {
                    assert!(row.top() < viewport.top() + px(8.) + bar.size.height);
                    assert_eq!(bar.bottom(), viewport.bottom() - px(8.));
                    assert!(bar.top() >= row.bottom() + px(8.));
                } else {
                    assert_eq!(bar.top(), viewport.top() + px(8.));
                    assert!(bar.bottom() + px(8.) <= row.top());
                }
                v.simulate_keystrokes("enter");
            }
            app.quit();
        }
    }

    #[test]
    fn multiline_scope_is_stable_through_replace_and_invalid_regex() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Red\nred\nred");
        let editor = v.update(|w, cx| {
            let editor = shell.read(cx).editor().unwrap();
            editor.update(cx, |e, cx| e.select_range(0..7, w, cx));
            editor
        });
        v.run_until_parked();
        v.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-h"
        } else {
            "ctrl-h"
        });
        v.simulate_input("red");
        let click = |v: &mut gpui::VisualTestContext, id| {
            v.run_until_parked();
            let rect = v.debug_bounds(id).unwrap();
            v.simulate_click(rect.center(), Default::default());
            v.run_until_parked();
        };
        click(&mut v, "find-selection");
        v.update(|_, cx| assert_eq!(editor.read(cx).find_status().total, 2));
        click(&mut v, "find-case");
        v.update(|_, cx| assert_eq!(editor.read(cx).find_status().total, 1));
        click(&mut v, "find-case");
        click(&mut v, "find-preserve");
        v.simulate_keystrokes("tab");
        v.simulate_input("blue");
        click(&mut v, "find-replace-all");
        v.update(|_, cx| {
            assert_eq!(editor.read(cx).snapshot().to_string(), "Blue\nblue\nred");
            assert_eq!(
                shell
                    .read(cx)
                    .find
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .query
                    .in_selection,
                Some(0..9)
            );
        });
        v.simulate_keystrokes("shift-tab");
        v.simulate_input("[");
        click(&mut v, "find-regex");
        v.update(|_, cx| assert!(editor.read(cx).find_status().error.is_some()));
        v.simulate_keystrokes("escape");
        v.run_until_parked();
        assert!(v.debug_bounds("find-widget").is_none());
        app.quit();
    }

    #[test]
    fn find_replace_shortcuts_prefill_select_navigate_and_return_focus() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Alpha alpha beta beta");
        let editor = v.update(|w, cx| {
            let editor = shell.read(cx).editor().unwrap();
            editor.update(cx, |e, cx| e.select_range(0..5, w, cx));
            editor
        });
        v.run_until_parked();
        v.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-f"
        } else {
            "ctrl-f"
        });
        v.run_until_parked();
        let bar = v.debug_bounds("find-widget").unwrap();
        let viewport = v.debug_bounds("editor-viewport").unwrap();
        assert!(bar.right() < viewport.right() && bar.left() >= viewport.left());
        assert_eq!(
            v.debug_bounds("find-case").unwrap().size,
            size(px(22.), px(22.))
        );
        let mut edge = v.debug_bounds("find-count").unwrap().right();
        for id in ["find-prev", "find-next", "find-selection", "find-close"] {
            let button = v.debug_bounds(id).unwrap();
            assert!(
                button.left() >= edge && button.right() <= bar.right(),
                "{id}"
            );
            edge = button.right();
        }
        assert!(v.debug_bounds("find-replace").is_none());
        v.update(|w, cx| {
            let bar = shell.read(cx).find.as_ref().unwrap().read(cx);
            assert!(bar.inputs[0].focus_handle(cx).is_focused(w));
            assert_eq!(bar.inputs[0].read(cx).value(), "Alpha");
            assert_eq!(editor.read(cx).find_status().total, 2);
        });
        v.simulate_input("beta");
        v.run_until_parked();
        v.update(|_, cx| {
            assert_eq!(
                shell.read(cx).find.as_ref().unwrap().read(cx).query.pattern,
                "beta"
            )
        });
        v.simulate_keystrokes("enter");
        v.update(|_, cx| assert_eq!(editor.read(cx).selection().head_utf8, 17));
        v.simulate_keystrokes("shift-enter");
        v.update(|_, cx| assert_eq!(editor.read(cx).selection().head_utf8, 12));
        v.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-h"
        } else {
            "ctrl-h"
        });
        v.run_until_parked();
        let expand = v.debug_bounds("find-expand").unwrap();
        let replace = v.debug_bounds("find-replace").unwrap();
        let case = v.debug_bounds("find-case").unwrap();
        assert!(expand.top() < case.top() && expand.bottom() > replace.bottom());
        assert!(replace.right() <= v.debug_bounds("find-replace-all").unwrap().left());
        v.simulate_keystrokes("tab");
        v.simulate_input("end");
        v.simulate_keystrokes("enter");
        v.update(|_, cx| {
            assert_eq!(
                editor.read(cx).snapshot().to_string(),
                "Alpha alpha end beta"
            )
        });
        v.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-alt-enter"
        } else {
            "ctrl-alt-enter"
        });
        v.simulate_keystrokes("escape");
        v.run_until_parked();
        assert!(v.debug_bounds("find-widget").is_none());
        v.update(|w, cx| {
            assert!(editor.focus_handle(cx).is_focused(w));
            assert_eq!(editor.read(cx).find_status().total, 0);
            assert_eq!(
                editor.read(cx).snapshot().to_string(),
                "Alpha alpha end end"
            );
        });
        app.quit();
    }
}
