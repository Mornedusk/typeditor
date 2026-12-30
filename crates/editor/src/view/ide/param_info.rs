use super::*;

pub(super) fn active_range(
    signature: &LspSignatureInfo,
    active: Option<usize>,
) -> Option<Range<usize>> {
    let i = signature.active_parameter.or(active)?;
    signature.parameters.get(i)?;
    let label = &signature.label;
    let mut at = label.find('(').map_or(0, |i| i + 1);
    for (index, parameter) in signature.parameters.iter().enumerate() {
        if parameter.is_empty() {
            return None;
        }
        let start = at + label.get(at..)?.find(parameter)?;
        at = start + parameter.len();
        if index == i {
            return Some(start..at);
        }
    }
    None
}

type Rect = Bounds<Pixels>;
pub(super) fn strip_bounds(
    safe: Rect,
    caret: Rect,
    occupied: Option<Rect>,
    x: Pixels,
    extent: gpui::Size<Pixels>,
) -> Option<Rect> {
    if extent.width > safe.size.width {
        return None;
    }
    let x = x.clamp(safe.left(), safe.right() - extent.width);
    let ceiling = occupied
        .filter(|r| r.bottom() <= caret.top())
        .map_or(caret.top(), |r| r.top());
    [ceiling - px(4.) - extent.height, caret.bottom() + px(4.)]
        .into_iter()
        .map(|y| Rect::new(point(x, y), extent))
        .find(|r| {
            r.top() >= safe.top()
                && r.bottom() <= safe.bottom()
                && occupied.is_none_or(|b| !b.intersects(r))
        })
}

impl EditorView {
    // Only locate the visual anchor. Parameter identity always comes from the server.
    pub(super) fn call_start(&self) -> Option<usize> {
        let head = self.selection.head_utf8;
        let mut depth = 0;
        let mut spans = self.spans.as_slice();
        for (i, b) in self
            .committed
            .bytes_at(head)
            .reversed()
            .take(2048)
            .enumerate()
        {
            if !matches!(b, b'(' | b')') {
                continue;
            }
            let at = head - i - 1;
            while spans.last().is_some_and(|s| s.range_utf8.start > at) {
                spans = &spans[..spans.len() - 1];
            }
            if spans.last().is_some_and(|s| {
                s.range_utf8.contains(&at)
                    && matches!(s.role, SyntaxRole::String | SyntaxRole::Comment)
            }) {
                continue;
            }
            if b == b')' {
                depth += 1;
            } else if depth == 0 {
                return Some(at);
            } else {
                depth -= 1;
            }
        }
        None
    }
    pub fn trigger_signature_help(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        self.signature(true, cx);
    }
    pub(super) fn signature(&mut self, explicit: bool, cx: &mut Context<Self>) {
        if self.composing || self.ide.renaming() {
            return;
        }
        let Some((client, path)) = self.ide.binding.clone() else {
            if explicit {
                self.notice(
                    self.localized("语言服务不可用", "Language service unavailable"),
                    cx,
                );
            }
            return;
        };
        let serial = self.cursor_serial;
        let at = self.selection.head_utf8;
        self.ide.signature_task = Some(cx.spawn(async move |view, cx| {
            if !explicit {
                cx.background_executor()
                    .timer(Duration::from_millis(85))
                    .await;
            }
            let result = client.signature_help(&path, at).await;
            let _ = view.update(cx, |v, cx| {
                if v.composing || serial != v.cursor_serial {
                    return;
                }
                v.ide.signature_task = None;
                v.ide.signature = match result {
                    Ok(Some(help)) if !help.signatures.is_empty() => Some(help),
                    other => {
                        if explicit {
                            v.notice(
                                other.err().map_or_else(
                                    || v.strings.text(TextKey::NoResults).to_owned(),
                                    |e| e.to_string(),
                                ),
                                cx,
                            );
                        }
                        None
                    }
                };
                cx.notify();
            });
        }));
    }

    pub(super) fn parameter_strip(
        &self,
        safe: Rect,
        caret: Rect,
        occupied: Option<Rect>,
        w: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let help = self.ide.signature.as_ref()?;
        let index = help.active_signature.unwrap_or(0);
        let signature = help.signatures.get(index)?;
        let ui = self.palette.ui;
        let count = help.signatures.len();
        let counter = (count > 1).then(|| format!("[{}/{}]", index + 1, count));
        let extra = counter.as_ref().map_or(px(0.), |s| {
            self.measure(s, 11.5, FontWeight::NORMAL, w, cx) + px(8.)
        });
        let mut label = signature.label.replace(['\r', '\n'], " ");
        let mut active = active_range(signature, help.active_parameter);
        let measure = |s: &str| self.measure(s, 12., FontWeight::BOLD, w, cx);
        let available = safe.size.width - px(18.) - extra;
        if available < px(24.) {
            return None;
        }
        if measure(&label) > available
            && let Some(r) = &active
        {
            let focus = &label[r.clone()];
            let end = "…".len() + focus.len();
            label = format!("…{focus}…");
            active = Some("…".len()..end);
        }
        let width = measure(&label);
        let lines = (width / available).ceil().max(1.);
        let extent = size(
            width.min(available) + px(18.) + extra,
            px(10. + 16. * lines),
        );
        let x = self
            .call_start()
            .and_then(|at| self.projection.bounds(at))
            .unwrap_or(caret)
            .left()
            - px(9.);
        let rect = strip_bounds(safe, caret, occupied, x, extent)?;
        let mut spans = Vec::new();
        if let Some(range) = &active
            && let Some(end) = label.find('(')
            && end <= range.start
        {
            spans.push((
                0..end,
                HighlightStyle {
                    color: Some(rgb(ui.text_primary).into()),
                    ..Default::default()
                },
            ));
        }
        if let Some(r) = active {
            spans.push((
                r,
                HighlightStyle {
                    color: Some(rgb(ui.accent_brand).into()),
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                },
            ));
        }
        let body = self
            .frame()
            .flex()
            .items_center()
            .rounded(px(6.))
            .px(px(8.))
            .py(px(4.))
            .font_family(self.mono(cx))
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(rgb(ui.text_secondary))
            .debug_selector(|| "lsp-signature".into())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(StyledText::new(label).with_highlights(spans)),
            )
            .when_some(counter, |d, c| {
                d.child(
                    div()
                        .ml(px(8.))
                        .text_size(px(11.5))
                        .text_color(rgb(ui.text_muted))
                        .child(c),
                )
            });
        Some(self.layer(rect, body))
    }
}
