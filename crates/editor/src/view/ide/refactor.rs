use super::*;
use TextKey as K;
use gpui_component::input::{Input, InputEvent, InputState};
use lookup::Choices;
use std::borrow::Cow;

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

/// Translate recognized titles for presentation. Dynamic paths and code
/// fragments are interpolated verbatim.
pub(super) fn action_title<'a>(tr: &'a dyn Translator, title: &str) -> Option<Cow<'a, str>> {
    let key = match title {
        "Create missing variable" => K::CodeActionCreateMissingVariable,
        "Add spaces between letters" => K::CodeActionAddSpacesBetweenLetters,
        "Convert to relative path" => K::CodeActionConvertToRelativePath,
        "Convert to absolute path" => K::CodeActionConvertToAbsolutePath,
        "Wrap with content block" => K::CodeActionWrapWithContentBlock,
        "Decrease depth of heading" => K::CodeActionDecreaseDepthOfHeading,
        "Increase depth of heading" => K::CodeActionIncreaseDepthOfHeading,
        "Convert to inline equation" => K::CodeActionConvertToInlineEquation,
        "Convert equation to inline" => K::CodeActionConvertEquationToInline,
        "Convert to block equation" => K::CodeActionConvertToBlockEquation,
        "Convert equation to block" => K::CodeActionConvertEquationToBlock,
        "Convert to multiple-line block equation" => {
            K::CodeActionConvertToMultipleLineBlockEquation
        }
        "Invert condition" => K::CodeActionInvertCondition,
        "Invert if statement" => K::CodeActionInvertIfStatement,
        "Extract variable" => K::CodeActionExtractVariable,
        "Extract function" => K::CodeActionExtractFunction,
        "Remove unused import" => K::CodeActionRemoveUnusedImport,
        "Remove unused variable" => K::CodeActionRemoveUnusedVariable,
        "Inline variable" => K::CodeActionInlineVariable,
        "Inline function" => K::CodeActionInlineFunction,
        "Export PDF" => K::CodeActionExportPdf,
        "Export to PDF" => K::CodeActionExportToPdf,
        "Export HTML" => K::CodeActionExportHtml,
        "Export to HTML" => K::CodeActionExportToHtml,
        "Export to SVG" => K::CodeActionExportToSvg,
        "Export to PNG" => K::CodeActionExportToPng,
        _ => {
            if let Some(path) = title
                .strip_prefix("Create missing file at `")
                .and_then(|s| s.strip_suffix('`'))
            {
                return Some(Cow::Owned(
                    tr.text(K::CodeActionCreateMissingFileAt)
                        .replace("{path}", path),
                ));
            }
            if let Some(target) = title.strip_prefix("Rewrite equation to ") {
                let form = match target {
                    "inline" => tr.text(K::CodeActionInline),
                    "inline equation" => tr.text(K::CodeActionInlineEquation),
                    "block" => tr.text(K::CodeActionBlock),
                    "block equation" => tr.text(K::CodeActionBlockEquation),
                    "multiple-line block equation" => {
                        tr.text(K::CodeActionMultipleLineBlockEquation)
                    }
                    code if code.starts_with('`') && code.ends_with('`') => code,
                    _ => return None,
                };
                return Some(Cow::Owned(
                    tr.text(K::CodeActionRewriteEquationTo)
                        .replace("{form}", form),
                ));
            }
            let kind = match title
                .strip_prefix("Wrap ")?
                .strip_suffix(" in figure with a caption")?
            {
                "content block" => K::CodeActionContentBlock,
                "code block" => K::CodeActionCodeBlock,
                "raw block" => K::CodeActionRawBlock,
                "raw" => K::CodeActionRaw,
                "image" => K::CodeActionImage,
                "table" => K::CodeActionTable,
                _ => return None,
            };
            return Some(Cow::Owned(
                tr.text(K::CodeActionWrapInFigureWithACaption)
                    .replace("{kind}", tr.text(kind)),
            ));
        }
    };
    Some(Cow::Borrowed(tr.text(key)))
}

#[test]
fn action_titles_preserve_payloads_and_leave_unrecognized_actions_alone() {
    let zh = I18nBundle::default();
    let en = I18nBundle::builtin(typeditor_theme::contracts::Locale::EnUs);
    for (title, expected) in [
        ("Convert to block equation", "转换为独立公式"),
        ("Convert equation to inline", "转换为行内公式"),
        ("Export to PDF", "导出为 PDF"),
        (
            "Rewrite equation to inline equation",
            "将公式改写为行内公式",
        ),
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
        assert_eq!(action_title(&zh, title).as_deref(), Some(expected));
        assert_eq!(action_title(&en, title).as_deref(), Some(title));
    }
    for title in [
        "Rewrite equation to future form",
        "Wrap unknown in figure with a caption",
        "Inline extension",
        "已翻译",
    ] {
        assert_eq!(action_title(&zh, title), None);
        assert_eq!(action_title(&en, title), None);
    }
}

#[test]
fn code_action_overrides_translate_labels_and_keep_interpolated_values() {
    let tr = I18nBundle::with_overrides(
        typeditor_theme::contracts::Locale::EnUs,
        r#"{
            "CodeActionExportToPdf": "Save a PDF",
            "CodeActionCreateMissingFileAt": "File to create: {path}",
            "CodeActionRewriteEquationTo": "{form} is the target",
            "CodeActionInline": "inline math",
            "CodeActionWrapInFigureWithACaption": "Captioned figure for {kind}",
            "CodeActionTable": "tabular content"
        }"#,
    )
    .unwrap();
    for (title, expected) in [
        ("Export to PDF", "Save a PDF"),
        ("Export PDF", "Export PDF"),
        (
            "Create missing file at `src/{name}.typ`",
            "File to create: src/{name}.typ",
        ),
        ("Rewrite equation to inline", "inline math is the target"),
        ("Rewrite equation to `$a$`", "`$a$` is the target"),
        (
            "Wrap table in figure with a caption",
            "Captioned figure for tabular content",
        ),
    ] {
        assert_eq!(action_title(&tr, title).as_deref(), Some(expected));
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
                    v.notice(v.strings.text(K::NoDefinition), cx);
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
                    v.notice(v.strings.text(K::CannotRename), cx);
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
            let title = self.strings.text(K::RenameTo).replace("{name}", &value);
            self.request(
                0,
                w,
                cx,
                move |c, p| c.rename(p, at, value),
                move |v, edit, _, cx| {
                    if applicable(&edit) {
                        cx.emit(LspEditorEvent::ApplyWorkspaceEdit { title, edit });
                    } else {
                        v.notice(v.strings.text(K::NoApplicableChanges), cx);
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
            let key = if r.input.read(cx).value().trim().is_empty() {
                K::EmptyName
            } else {
                K::ChooseDifferentName
            };
            self.strings.text(key).to_owned()
        } else if let Some((files, refs)) = r.count {
            self.strings
                .text(K::RenameReferences)
                .replace("{files}", &files.to_string())
                .replace("{refs}", &refs.to_string())
        } else {
            self.strings.text(K::CountingReferences).to_owned()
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
            self.notice(self.strings.text(K::NoCodeActions), cx);
            return;
        }
        items.sort_by_key(|item| (action_group(item), !item.is_preferred));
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
