//! One floating control bound to the current editor. The editor owns the
//! match set, active index, highlight layers and undo transactions.
use super::*;
use std::ops::Range;
use typeditor_editor::view::{FindQuery, ReplaceOptions};
use typeditor_sidebar::panels::search::{Glyph, button, field, label};

pub(super) struct FindBar {
    focus: FocusHandle,
    inputs: [Entity<InputState>; 2],
    _events: Vec<Subscription>,
    target: Option<(Editor, Subscription)>,
    expanded: bool,
    query: FindQuery,
    options: ReplaceOptions,
    selection: Option<Range<usize>>,
}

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
}

impl FindBar {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        let inputs = std::array::from_fn(|_| cx.new(|cx| InputState::new(w, cx)));
        let events = inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                cx.subscribe(input, move |s, input, event: &InputEvent, cx| {
                    match event {
                        InputEvent::Focus | InputEvent::Blur => {}
                        InputEvent::Change if !input.read(cx).is_composing() => {
                            let value = input.read(cx).value().to_string();
                            if i == 1 {
                                s.find.options.replacement = value;
                            } else if value != s.find.query.pattern {
                                s.find.query.pattern = value;
                                s.find.install(cx);
                            }
                        }
                        _ => return,
                    }
                    cx.notify();
                })
            })
            .collect();
        Self {
            focus: cx.focus_handle(),
            inputs,
            _events: events,
            target: None,
            expanded: false,
            query: Default::default(),
            options: Default::default(),
            selection: None,
        }
    }
    fn install(&self, cx: &mut Cx) {
        if let Some((editor, _)) = &self.target {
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
    pub(super) fn clear(&mut self, cx: &mut Cx) {
        if let Some((view, _)) = self.target.take() {
            view.update(cx, |e, cx| e.set_find_query(None, cx));
        }
        self.query.in_selection = None;
        self.selection = None;
    }

    pub(super) fn sync_target(&mut self, active: Option<Editor>, cx: &mut Cx) {
        if self
            .target
            .as_ref()
            .is_some_and(|(v, _)| Some(v) != active.as_ref())
        {
            self.clear(cx);
        }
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
        let from_bar = self
            .find
            .inputs
            .iter()
            .any(|i| i.focus_handle(cx).is_focused(w));
        if !from_bar || self.find.target.is_none() {
            self.find.selection = selection(editor.read(cx));
            self.find.query.in_selection = None;
            if let Some(range) = self.find.selection.clone() {
                let rope = editor.read(cx).snapshot();
                if rope.offset_to_point(range.start).row == rope.offset_to_point(range.end).row {
                    let text = rope.slice(range).to_string();
                    if !text.contains(['\n', '\r']) {
                        self.find.query.pattern = text.clone();
                        self.find.inputs[0].update(cx, |i, cx| i.set_value(text, w, cx));
                    }
                }
            }
        }
        let subscription = cx.subscribe(&editor, |s, _, event: &EditorEvent, cx| {
            if let EditorEvent::Committed(edit) = event {
                s.find.shift(edit);
                cx.notify();
            }
        });
        self.find.target = Some((editor, subscription));
        self.find.expanded = expanded;
        for (input, hint) in self
            .find
            .inputs
            .iter()
            .zip([self.t(K::Search), label(&self.tr, "替换", "Replace")])
        {
            input.update(cx, |i, cx| i.set_placeholder(hint, w, cx));
        }
        self.find.install(cx);
        self.find.inputs[0].update(cx, |input, cx| {
            input.focus(w, cx);
            input.select_all(w, cx);
        });
        cx.notify();
    }

    pub(super) fn find_key(
        &mut self,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let Some((editor, _)) = &self.find.target else {
            return false;
        };
        let input = self
            .find
            .inputs
            .iter()
            .position(|i| i.focus_handle(cx).is_focused(w));
        if input.is_some_and(|i| self.find.inputs[i].read(cx).is_composing()) {
            return false;
        }
        let command = match key {
            "escape"
                if input.is_some()
                    || self.find.focus.contains_focused(w, cx)
                    || editor.focus_handle(cx).is_focused(w) =>
            {
                Command::Close
            }
            "enter" if m.secondary(cx) && m.alt && self.find.expanded && input.is_some() => {
                Command::All
            }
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
                    && self.find.expanded
                    && !m.secondary(cx)
                    && !m.alt =>
            {
                let next = usize::from(input == Some(0));
                self.find.inputs[next].update(cx, |i, cx| {
                    i.focus(w, cx);
                    i.select_all(w, cx);
                });
                return true;
            }
            _ => return false,
        };
        self.find_command(command, w, cx);
        true
    }

    fn find_command(&mut self, command: Command, w: &mut Window, cx: &mut Cx) {
        let Some(editor) = self.find.target.as_ref().map(|(v, _)| v.clone()) else {
            return;
        };
        let bar = &mut self.find;
        match command {
            Command::Close => {
                bar.clear(cx);
                self.focus_editor(w, cx);
            }
            Command::Toggle => {
                bar.expanded = !bar.expanded;
                if !bar.expanded {
                    bar.inputs[0].update(cx, |i, cx| i.focus(w, cx));
                }
            }
            Command::Preserve => bar.options.preserve_case = !bar.options.preserve_case,
            Command::Prev | Command::Next | Command::Replace | Command::All => {
                editor.update(cx, |e, cx| match command {
                    Command::Prev => {
                        e.find_prev(cx);
                    }
                    Command::Next => {
                        e.find_next(cx);
                    }
                    Command::Replace => {
                        e.replace_active(&bar.options, cx);
                    }
                    _ => {
                        e.replace_all(&bar.options, cx);
                    }
                });
            }
            _ => {
                let q = &mut bar.query;
                match command {
                    Command::Case => q.case_sensitive = !q.case_sensitive,
                    Command::Word => q.whole_word = !q.whole_word,
                    Command::Regex => q.use_regex = !q.use_regex,
                    _ => {
                        if q.in_selection.is_some() {
                            q.in_selection = None;
                        } else {
                            if bar.selection.is_none() {
                                bar.selection = selection(editor.read(cx));
                            }
                            q.in_selection = bar.selection.clone();
                        }
                    }
                }
                bar.install(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn find_widget(&self, cx: &Cx) -> Option<AnyElement> {
        let bar = &self.find;
        let (editor, _) = bar.target.as_ref()?;
        let mode = self.theme.mode();
        let ui = self.ui();
        let status = editor.read(cx).find_status();
        let local = |zh, en| label(&self.tr, zh, en);
        let tool = |id, icon, hint, pressed, cmd| {
            button(id, icon, hint, pressed, mode)
                .on_click(cx.listener(move |s, _, w, cx| s.find_command(cmd, w, cx)))
        };
        let query = field(&bar.inputs[0], mode, "find-query")
            .child(tool(
                "find-case",
                Glyph::Text("Aa"),
                self.t(K::MatchCase),
                bar.query.case_sensitive,
                Command::Case,
            ))
            .child(tool(
                "find-word",
                Glyph::Text("ab"),
                self.t(K::WholeWord),
                bar.query.whole_word,
                Command::Word,
            ))
            .child(tool(
                "find-regex",
                Glyph::Text(".*"),
                self.t(K::UseRegex),
                bar.query.use_regex,
                Command::Regex,
            ));
        let counter = if status.error.is_some() {
            local("正则错误", "Regex error")
        } else if bar.query.pattern.is_empty() {
            String::new()
        } else if status.total == 0 {
            local("无结果", "No results")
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
            .when_some(status.error, |d, err| {
                d.tooltip(move |w, cx| Tooltip::new(err.clone()).build(w, cx))
            });
        let nav = row()
            .gap(px(2.))
            .flex_shrink_0()
            .child(count)
            .child(tool(
                "find-prev",
                Glyph::Up,
                local("上一个匹配项  Shift+Enter", "Previous Match  Shift+Enter"),
                false,
                Command::Prev,
            ))
            .child(tool(
                "find-next",
                Glyph::Down,
                local("下一个匹配项  Enter", "Next Match  Enter"),
                false,
                Command::Next,
            ))
            .child(tool(
                "find-selection",
                Glyph::Selection,
                local("在选定内容中查找", "Find in Selection"),
                status.in_selection,
                Command::Selection,
            ))
            .child(tool(
                "find-close",
                Glyph::Close,
                format!("{}  Esc", self.t(K::Close)),
                false,
                Command::Close,
            ));
        let width = match self.layout.grid.panes {
            pane_grid::Center::Pair(split) => split.editor,
            pane_grid::Center::Write(Some(width)) => width,
            _ => self.layout.grid.center,
        };
        let tight = width < 410.;
        let expand = tool(
            "find-expand",
            if bar.expanded {
                Glyph::ChevronDown
            } else {
                Glyph::ChevronRight
            },
            local("切换替换", "Toggle Replace"),
            false,
            Command::Toggle,
        )
        .h_auto()
        .self_stretch()
        .aria_expanded(bar.expanded);
        let mut top = row().gap(px(4.)).child(query);
        let mut lines = col().flex_1().gap(px(4.));
        if tight {
            lines = lines.child(top).child(nav.justify_end());
        } else {
            top = top.child(nav);
            lines = lines.child(top);
        }
        if bar.expanded {
            lines = lines.child(
                row()
                    .gap(px(4.))
                    .child(field(&bar.inputs[1], mode, "find-replacement").child(tool(
                        "find-preserve",
                        Glyph::Text("AB"),
                        self.t(K::PreserveCase),
                        bar.options.preserve_case,
                        Command::Preserve,
                    )))
                    .child(tool(
                        "find-replace",
                        Glyph::Replace,
                        local("替换  Enter", "Replace  Enter"),
                        false,
                        Command::Replace,
                    ))
                    .child(tool(
                        "find-replace-all",
                        Glyph::ReplaceAll,
                        format!(
                            "{}  {}",
                            self.t(K::ReplaceAll),
                            dialogs::keys("Ctrl+Alt+Enter")
                        ),
                        false,
                        Command::All,
                    )),
            );
        }
        let mut widget = typeditor_theme::tokens::popup_frame(mode)
            .track_focus(&bar.focus)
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
        Some(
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
            .into_any_element(),
        )
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use crate::shell::tests::{WORKFLOW, project_window};
    use gpui::{Focusable, px, size};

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
                    s.show_find(true, w, cx);
                    (
                        s.find.inputs.clone(),
                        s.theme.mode().surfaces().control_border,
                    )
                })
            });
            v.run_until_parked();
            assert_eq!(idle, if light { 0xC2C8D2 } else { 0x4E5157 });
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
            assert_eq!(shell.read(cx).find.query.in_selection, Some(0..9));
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
            let s = shell.read(cx);
            assert!(s.find.inputs[0].focus_handle(cx).is_focused(w));
            assert_eq!(s.find.inputs[0].read(cx).value(), "Alpha");
            assert_eq!(editor.read(cx).find_status().total, 2);
        });
        v.simulate_input("beta");
        v.run_until_parked();
        v.update(|_, cx| assert_eq!(shell.read(cx).find.query.pattern, "beta"));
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
