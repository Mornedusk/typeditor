use super::*;
use gpui_component::input::{Input, InputState};
use lookup::Choices;

pub(super) struct Rename {
    pub range: Range<usize>,
    input: gpui::Entity<InputState>,
    _blur: Subscription,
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

impl EditorView {
    pub(in crate::view) fn bulb_visible(&self, w: &Window) -> bool {
        self.ide.actions.available
            && self.focus.is_focused(w)
            && !self.composing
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
        self.ide.dismiss();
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
        let blur = cx.on_blur(&input.focus_handle(cx), w, move |v, _, cx| {
            if v.ide.serial == serial && v.ide.renaming() {
                v.ide.dismiss();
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
        self.ide.dismiss();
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
            .clamp(px(240.), px(320.))
            .min(safe.size.width);
        let x = (anchor.left() - px(9.)).clamp(safe.left(), safe.right() - width);
        if safe.size.height < px(28.) {
            return None;
        }
        let y = (anchor.top() + (anchor.size.height - px(28.)) * 0.5)
            .clamp(safe.top(), safe.bottom() - px(28.));
        let detail = if r.invalid {
            self.localized("请输入新名称", "Enter a new name")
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
        let input = div()
            .w_full()
            .h(px(28.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(self.palette.surfaces.control_border))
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
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(5.))
                    .border_2()
                    .border_color(rgb(ui.accent_brand)),
            );
        let show_count = y + px(52.) <= safe.bottom();
        let rect = Bounds::new(
            point(x, y),
            size(width, px(if show_count { 52. } else { 28. })),
        );
        Some((
            rect,
            div().child(input).when(show_count, |d| {
                d.child(
                    div()
                        .mt(px(4.))
                        .h(px(20.))
                        .rounded(px(4.))
                        .px(px(8.))
                        .bg(rgb(self.palette.surfaces.popup_bg))
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(rgb(if r.invalid {
                            ui.diagnostic_error
                        } else {
                            ui.text_secondary
                        }))
                        .truncate()
                        .child(detail),
                )
            }),
        ))
    }

    pub fn trigger_code_actions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let range = self.selected_range();
        self.ide.dismiss();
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
        items.sort_by_key(|item| !item.is_preferred);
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
        if self.composing || !self.focus.is_focused(w) || !self.review.0.is_empty() {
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
