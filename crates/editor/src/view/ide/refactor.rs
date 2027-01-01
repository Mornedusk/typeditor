use super::*;
use gpui_component::input::{Input, InputEvent, InputState};
use lookup::Choices;

pub(super) struct Rename {
    pub range: Range<usize>,
    input: gpui::Entity<InputState>,
    _blur: Subscription,
    _change: Subscription,
    _count: Task<()>,
    count: Option<(usize, usize)>,
    invalid: bool,
}

#[derive(Default)]
pub(super) struct Actions {
    key: Option<(FileRev, Range<usize>)>,
    available: bool,
    task: Option<Task<()>>,
}

fn applicable(edit: &LspWorkspaceEdit) -> bool {
    edit.changes.iter().any(|f| !f.edits.is_empty())
}
fn usable(item: &LspCodeAction) -> bool {
    item.edit.as_ref().is_some_and(applicable)
}

/// Translate only known Tinymist titles. The menu and workspace-edit
/// confirmation share this label, while the edit itself stays untouched.
fn action_title_zh(title: &str) -> Option<String> {
    let fixed = match title {
        "Create missing variable" => "创建缺失的变量",
        "Add spaces between letters" => "在字母之间添加空格",
        "Convert to relative path" => "转换为相对路径",
        "Convert to absolute path" => "转换为绝对路径",
        "Wrap with content block" => "用内容块包裹",
        "Decrease depth of heading" => "提升标题级别",
        "Increase depth of heading" => "降低标题级别",
        "Convert to inline equation" | "Convert equation to inline" => "转换为行内公式",
        "Convert to block equation" | "Convert equation to block" => "转换为独立公式",
        "Convert to multiple-line block equation" => "转换为多行独立公式",
        "Invert condition" => "反转条件",
        "Invert if statement" => "反转 if 语句",
        "Extract variable" => "提取变量",
        "Extract function" => "提取函数",
        "Remove unused import" => "移除未使用的导入",
        "Remove unused variable" => "移除未使用的变量",
        "Inline variable" => "内联变量",
        "Inline function" => "内联函数",
        "Export PDF" | "Export to PDF" => "导出为 PDF",
        "Export HTML" | "Export to HTML" => "导出为 HTML",
        "Export to SVG" => "导出为 SVG",
        "Export to PNG" => "导出为 PNG",
        _ => {
            if let Some(path) = title
                .strip_prefix("Create missing file at `")
                .and_then(|s| s.strip_suffix('`'))
            {
                return Some(format!("创建缺失的文件 `{path}`"));
            }
            if let Some(target) = title.strip_prefix("Rewrite equation to ") {
                let form = match target {
                    "inline" | "inline equation" => "行内公式",
                    "block" | "block equation" => "独立公式",
                    "multiple-line block equation" => "多行独立公式",
                    code if code.starts_with('`') && code.ends_with('`') => code,
                    _ => return None,
                };
                return Some(format!("将公式改写为{form}"));
            }
            let kind = match title
                .strip_prefix("Wrap ")?
                .strip_suffix(" in figure with a caption")?
            {
                "content block" => "内容块",
                "code block" => "代码块",
                "raw block" => "原样文本块",
                "raw" => "原样文本",
                "image" => "图片",
                "table" => "表格",
                _ => return None,
            };
            return Some(format!("将{kind}放入带题注的图表中"));
        }
    };
    Some(fixed.to_owned())
}

#[test]
fn action_titles_preserve_payloads_and_leave_unrecognized_actions_alone() {
    for (title, expected) in [
        ("Convert to block equation", "转换为独立公式"),
        ("Convert equation to inline", "转换为行内公式"),
        (
            "Convert to multiple-line block equation",
            "转换为多行独立公式",
        ),
        (
            "Wrap table in figure with a caption",
            "将表格放入带题注的图表中",
        ),
        (
            "Create missing file at `src/示例.typ`",
            "创建缺失的文件 `src/示例.typ`",
        ),
        ("Rewrite equation to `$a$`", "将公式改写为`$a$`"),
        ("Increase depth of heading", "降低标题级别"),
        ("Decrease depth of heading", "提升标题级别"),
    ] {
        assert_eq!(action_title_zh(title).as_deref(), Some(expected));
    }
    for title in [
        "Rewrite equation to future form",
        "Wrap unknown in figure with a caption",
        "Inline extension",
        "已翻译",
    ] {
        assert_eq!(action_title_zh(title), None);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ActionGroup {
    QuickFix,
    Refactor,
    Other,
}

impl ActionGroup {
    pub fn icon(self) -> icons::Icon {
        match self {
            Self::QuickFix => icons::Icon::Bulb,
            Self::Refactor => icons::Icon::Refactor,
            Self::Other => icons::Icon::Symbol,
        }
    }
}

pub(super) fn action_group(item: &LspCodeAction) -> ActionGroup {
    match item.kind.as_deref().and_then(|s| s.split('.').next()) {
        Some("quickfix") => ActionGroup::QuickFix,
        Some("refactor") => ActionGroup::Refactor,
        _ => ActionGroup::Other,
    }
}

impl EditorView {
    pub(in crate::view) fn bulb_visible(&self, w: &Window) -> bool {
        self.ide.actions.available
            && self.focus.is_focused(w)
            && !self.ime.composing
            && self.review.0.is_empty()
            && self.ide.actions.key.as_ref() == Some(&(self.rev, self.selected_range()))
    }

    pub fn goto_definition(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.definition_at(self.selection.head_utf8, w, cx);
    }
    pub(in crate::view) fn definition_at(
        &mut self,
        at: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request(
            0,
            w,
            cx,
            move |c, p| c.goto_definition(p, at),
            |v, locations, _, cx| {
                if let Some(location) = locations.into_iter().next() {
                    cx.emit(LspEditorEvent::NavigateLocation(location));
                } else {
                    v.notice(v.localized("未找到定义", "No definition found"), cx);
                }
            },
        );
    }

    pub fn find_references(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let at = self.selection.head_utf8;
        self.request(
            0,
            w,
            cx,
            move |c, p| c.find_references(p, at),
            move |v, locations, _, cx| {
                let range = locations
                    .iter()
                    .find(|loc| {
                        v.ide.binding.as_ref().is_some_and(|(_, p)| *p == loc.path)
                            && loc.range_utf8.contains(&at)
                    })
                    .map(|loc| loc.range_utf8.clone())
                    .or_else(|| v.committed.word_range(at))
                    .unwrap_or(at..at);
                let symbol = v.committed.slice(range).to_string();
                cx.emit(LspEditorEvent::ReferencesReady { symbol, locations });
            },
        );
    }

    pub fn start_rename(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let at = self.selection.head_utf8;
        self.ide.dismiss(cx);
        self.request(
            0,
            w,
            cx,
            move |c, p| c.prepare_rename(p, at),
            move |v, range, w, cx| {
                let Some(range) = range.filter(|r| {
                    !r.is_empty()
                        && text::valid(&v.committed, r.start)
                        && text::valid(&v.committed, r.end)
                }) else {
                    v.notice(
                        v.localized("无法重命名此符号", "Cannot rename this symbol"),
                        cx,
                    );
                    return;
                };
                v.open_rename(range, w, cx);
            },
        );
    }

    pub(super) fn open_rename(
        &mut self,
        range: Range<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let original = self.committed.slice(range.clone()).to_string();
        let input = cx.new(|cx| InputState::new(w, cx).default_value(original));
        let serial = self.ide.serial;
        let change = cx.subscribe(&input, move |v, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && v.ide.serial == serial
                && let Some(Card::Rename(r)) = &mut v.ide.popup.card
                && r.invalid
            {
                let value = input.read(cx).value();
                r.invalid =
                    value.trim().is_empty() || v.committed.slice(r.range.clone()) == value.as_str();
                cx.notify();
            }
        });
        let blur = cx.on_blur(&input.focus_handle(cx), w, move |v, _, cx| {
            if v.ide.serial == serial && v.ide.renaming() {
                v.ide.dismiss(cx);
                cx.notify();
            }
        });
        let binding = self.ide.binding.clone();
        let at = self.selection.head_utf8;
        let count = cx.spawn(async move |view, cx| {
            let Some((client, path)) = binding else {
                return;
            };
            let references = client.find_references(&path, at).await;
            let result = cx
                .background_spawn(async move {
                    let mut files = std::collections::HashSet::new();
                    let mut unique = std::collections::HashSet::new();
                    for hit in references.ok()? {
                        files.insert(hit.path.clone());
                        unique.insert((hit.path, hit.range_utf8));
                    }
                    Some((files.len(), unique.len()))
                })
                .await;
            let _ = view.update(cx, |v, cx| {
                if serial == v.ide.serial
                    && let Some(Card::Rename(r)) = &mut v.ide.popup.card
                {
                    r.count = result;
                    cx.notify();
                }
            });
        });
        self.ide.popup.show(
            Card::Rename(Rename {
                range,
                input: input.clone(),
                _blur: blur,
                _change: change,
                _count: count,
                count: None,
                invalid: false,
            }),
            cx,
        );
        input.update(cx, |input, cx| {
            input.focus(w, cx);
            input.select_all(w, cx);
        });
        cx.notify();
    }

    fn rename_key(&mut self, e: &gpui::KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Card::Rename(rename)) = self.ide.current() else {
            return;
        };
        let key = e.keystroke.key.as_str();
        if !matches!(key, "enter" | "escape") || rename.input.read(cx).is_composing() {
            return;
        }
        w.prevent_default();
        cx.stop_propagation();
        let value = rename.input.read(cx).value().to_string();
        if key == "enter"
            && (value.trim().is_empty()
                || self.committed.slice(rename.range.clone()) == value.as_str())
        {
            if let Some(Card::Rename(r)) = &mut self.ide.popup.card {
                r.invalid = true;
            }
            cx.notify();
            return;
        }
        self.ide.dismiss(cx);
        self.focus(w, cx);
        if key == "enter" {
            let at = self.selection.head_utf8;
            let title = format!("{} {value}", self.localized("重命名为", "Rename to"));
            self.request(
                0,
                w,
                cx,
                move |c, p| c.rename(p, at, value),
                move |v, edit, _, cx| {
                    if applicable(&edit) {
                        cx.emit(LspEditorEvent::ApplyWorkspaceEdit { title, edit });
                    } else {
                        v.notice(v.localized("无可应用的修改", "No applicable changes"), cx);
                    }
                },
            );
        }
        cx.notify();
    }

    pub(super) fn rename_view(
        &self,
        r: &Rename,
        safe: Bounds<Pixels>,
        anchor: Bounds<Pixels>,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(Bounds<Pixels>, Div)> {
        let ui = self.palette.ui;
        let name = self.committed.slice(r.range.clone()).to_string();
        let width = (self.measure(&name, 13., FontWeight::NORMAL, w, cx) + px(18.))
            .clamp(px(220.), px(320.))
            .min(safe.size.width);
        let x = (anchor.left() - px(9.)).clamp(safe.left(), safe.right() - width);
        let input_height = px(28.);
        let gap = px(4.);
        if safe.size.height <= input_height + gap {
            return None;
        }
        let detail = if r.invalid {
            if r.input.read(cx).value().trim().is_empty() {
                self.localized("名称不能为空", "Name cannot be empty")
            } else {
                self.localized("请输入不同的名称", "Choose a different name")
            }
            .to_owned()
        } else if let Some((files, refs)) = r.count {
            if self.strings.locale().tag().starts_with("zh") {
                format!("{files} 个文件 · {refs} 处引用")
            } else {
                format!("{files} files · {refs} references")
            }
        } else {
            self.localized("正在统计…", "Counting…").to_owned()
        };
        let detail: SharedString = detail.into();
        let detail_width = (width - px(16.) - if r.invalid { px(20.) } else { px(0.) }).max(px(1.));
        let mut run = w.text_style().to_run(detail.len());
        run.color = rgb(if r.invalid {
            ui.diagnostic_error
        } else {
            ui.text_secondary
        })
        .into();
        let measured = layout::wrapped_extent(
            w,
            detail.clone(),
            std::slice::from_ref(&run),
            px(12.),
            px(18.),
            detail_width,
        )?;
        let detail_height = (measured.height + px(2.)).min(safe.size.height - input_height - gap);
        let height = input_height + gap + detail_height;
        let y = anchor.top() + (anchor.size.height - input_height) * 0.5;
        let above = y + height > safe.bottom();
        let top = if above { y - gap - detail_height } else { y };
        let rect = Bounds::new(
            point(
                x,
                top.clamp(safe.top(), (safe.bottom() - height).max(safe.top())),
            ),
            size(width, height),
        );
        let input = typeditor_theme::tokens::field_border(
            div(),
            self.palette.mode,
            r.input.focus_handle(cx).is_focused(w),
        )
        .w_full()
        .h(input_height)
        .flex_shrink_0()
        .rounded(px(6.))
        .bg(rgb(ui.bg_elevated))
        .flex()
        .items_center()
        .px(px(8.))
        .font_family(self.mono(cx))
        .text_size(px(13.))
        .line_height(px(18.))
        .debug_selector(|| "lsp-rename".into())
        .capture_key_down(cx.listener(Self::rename_key))
        .child(
            Input::new(&r.input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false),
        );
        let feedback = div()
            .id("rename-feedback")
            .debug_selector(|| "lsp-rename-detail".into())
            .role(if r.invalid {
                gpui::Role::Alert
            } else {
                gpui::Role::Status
            })
            .aria_label(detail.clone())
            .flex()
            .flex_shrink_0()
            .gap(px(4.))
            .h(detail_height)
            .w_full()
            .overflow_y_scroll()
            .rounded(px(4.))
            .px(px(8.))
            .py(px(1.))
            .bg(rgb(self.palette.surfaces.popup_bg))
            .text_size(px(12.))
            .line_height(px(18.))
            .when(r.invalid, |d| {
                d.child(
                    div()
                        .debug_selector(|| "lsp-rename-error".into())
                        .flex_shrink_0()
                        .child(icons::draw(icons::Icon::Error, ui.diagnostic_error)),
                )
            })
            .child(
                div()
                    .w(detail_width)
                    .min_w_0()
                    .child(StyledText::new(detail).with_runs(vec![run])),
            );
        let group = div().flex().flex_col().gap(gap);
        Some((
            rect,
            if above {
                group.child(feedback).child(input)
            } else {
                group.child(input).child(feedback)
            },
        ))
    }

    pub fn trigger_code_actions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let range = self.selected_range();
        self.ide.dismiss(cx);
        self.request(
            0,
            w,
            cx,
            move |c, p| c.code_actions(p, range),
            |v, items, w, cx| v.show_actions(items, w, cx),
        );
    }

    pub(super) fn show_actions(
        &mut self,
        mut items: Vec<LspCodeAction>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        items.retain(usable);
        self.ide.actions = Actions {
            key: Some((self.rev, self.selected_range())),
            available: !items.is_empty(),
            task: None,
        };
        if items.is_empty() {
            self.notice(
                self.localized("没有可用的代码操作", "No code actions available"),
                cx,
            );
            return;
        }
        items.sort_by_key(|item| (action_group(item), !item.is_preferred));
        if self.strings.locale().tag().starts_with("zh") {
            for item in &mut items {
                if let Some(title) = action_title_zh(&item.title) {
                    item.title = title;
                }
            }
        }
        let menu = Menu::new(
            Choices::Actions(items),
            self.selection.head_utf8,
            String::new(),
            w,
            self,
            cx,
        );
        self.ide.popup.show(Card::Completion(menu), cx);
        cx.notify();
    }

    pub(super) fn lightbulb(
        &mut self,
        caret: Bounds<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.ime.composing || !self.focus.is_focused(w) || !self.review.0.is_empty() {
            return None;
        }
        let key = (self.rev, self.selected_range());
        if self.ide.actions.key.as_ref() != Some(&key) {
            let (client, path) = self.ide.binding.clone()?;
            self.ide.actions.key = Some(key.clone());
            self.ide.actions.available = false;
            self.ide.actions.task = Some(cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(240))
                    .await;
                let result = client.code_actions(&path, key.1.clone()).await;
                let _ = view.update(cx, |v, cx| {
                    if v.ide.actions.key.as_ref() == Some(&key)
                        && result.is_ok_and(|items| items.iter().any(usable))
                    {
                        v.ide.actions.available = true;
                        cx.notify();
                    }
                });
            }));
        }
        if !self.bulb_visible(w) {
            return None;
        }
        let row = self.committed.offset_to_point(self.selection.head_utf8).row;
        let warning = self
            .decorations
            .diagnostics
            .first(row..row + 1)
            .is_some_and(|d| d.severity == typeditor_core::contracts::Severity::Warning);
        let ui = self.palette.ui;
        let icon = icons::draw(
            icons::Icon::Bulb,
            if warning {
                ui.diagnostic_warning
            } else {
                ui.text_secondary
            },
        );
        let rect = Bounds::new(
            point(self.ide.bounds?.left(), caret.top()),
            size(px(24.), caret.size.height),
        );
        Some(
            self.layer(
                rect,
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .debug_selector(|| "lsp-lightbulb".into())
                    .child(icon)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _, w, cx| {
                            cx.stop_propagation();
                            v.trigger_code_actions(w, cx);
                        }),
                    ),
            ),
        )
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use crate::view::tests::mounted;
    use typeditor_theme::{contracts::ThemeMode, tokens::Theme};

    #[test]
    fn rename_validation_follows_the_first_and_last_visual_lines() {
        let src = format!("word{}word", "\n".repeat(64));
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for at in [0, src.len() - 4] {
                let (app, mut visual, editor) = mounted(&src);
                visual.update(|w, cx| {
                    editor.update(cx, |v, cx| {
                        v.set_theme(&Theme::new(mode), cx);
                        v.set_reduce_motion(true);
                        v.focus(w, cx);
                        v.select(at, at, false, w, cx);
                        v.projection.reveal(at, false);
                        cx.notify();
                    })
                });
                visual.run_until_parked();
                visual.update(|w, cx| {
                    editor.update(cx, |v, cx| {
                        v.open_rename(at..at + 4, w, cx);
                        let Some(Card::Rename(r)) = &mut v.ide.popup.card else {
                            panic!("rename")
                        };
                        r.count = Some((2, 17));
                    })
                });
                visual.run_until_parked();
                let input = visual.debug_bounds("lsp-rename").expect("input");
                assert_eq!(input.size, size(px(220.), px(28.)));
                assert!(visual.debug_bounds("lsp-rename-error").is_none());
                for keys in ["enter", "backspace enter"] {
                    visual.simulate_keystrokes(keys);
                    visual.run_until_parked();
                    let detail = visual
                        .debug_bounds("lsp-rename-detail")
                        .expect("validation");
                    let error = visual.debug_bounds("lsp-rename-error").expect("error icon");
                    assert!(detail.contains(&error.center()));
                    assert!(detail.top() >= px(8.) && detail.bottom() <= px(532.));
                    if at == 0 {
                        assert_eq!(detail.top(), input.bottom() + px(4.));
                    } else {
                        assert_eq!(detail.bottom() + px(4.), input.top());
                    }
                    app.read(|cx| {
                        let Some(Card::Rename(r)) = editor.read(cx).ide.current() else {
                            panic!("closed")
                        };
                        assert_eq!(r.input.read(cx).value().is_empty(), keys != "enter");
                    });
                    visual.update(|w, cx| {
                        editor.update(cx, |v, cx| {
                            let Some(Card::Rename(r)) = v.ide.current() else {
                                panic!("closed")
                            };
                            let safe = Bounds::new(point(px(8.), px(8.)), size(px(78.), px(200.)));
                            let (group, _) = v
                                .rename_view(r, safe, input, w, cx)
                                .expect("narrow validation");
                            assert!(group.size.height > px(52.));
                            assert!(group.top() >= safe.top() && group.bottom() <= safe.bottom());
                        })
                    });
                }
                visual.simulate_input("other");
                visual.run_until_parked();
                assert!(visual.debug_bounds("lsp-rename-error").is_none());
                assert!(visual.debug_bounds("lsp-rename-detail").is_some());
                visual.simulate_keystrokes("escape");
                app.read(|cx| {
                    let v = editor.read(cx);
                    assert!(!v.ide.renaming());
                    assert_eq!(v.snapshot(), src.as_str());
                });
            }
        }
    }
}
