//! A single window-space collision solver shared by all editor overlays.
use super::*;
use gpui::{Size, canvas, deferred};
use gpui_component::ActiveTheme;
use lookup::Documentation;
use typeditor_theme::tokens::popup_frame;

type Rect = Bounds<Pixels>;
const DOCK_MIN_HEIGHT: Pixels = px(74.);

/// Measure the very same runs rendered by StyledText, including hard breaks
/// and every soft wrap at the actual content width.
pub(super) fn wrapped_extent(
    w: &Window,
    text: SharedString,
    runs: &[gpui::TextRun],
    font_size: Pixels,
    line_height: Pixels,
    width: Pixels,
) -> Option<Size<Pixels>> {
    let lines = w
        .text_system()
        .shape_text(text, font_size, runs, Some(width), None)
        .ok()?;
    let mut extent = size(px(0.), px(0.));
    for line in lines {
        let measured = line.size(line_height);
        extent.width = extent.width.max(measured.width);
        extent.height += measured.height;
    }
    Some(extent)
}

pub(super) fn place(safe: Rect, anchor: Rect, wanted: Size<Pixels>, left: Pixels) -> Option<Rect> {
    let below = safe.bottom() - anchor.bottom() - px(4.);
    let above = anchor.top() - safe.top() - px(4.);
    let flip = below < wanted.height && above > below;
    let h = wanted.height.min(above.max(below));
    let width = wanted.width.min(safe.size.width);
    if h <= px(0.) || width <= px(0.) {
        return None;
    }
    let y = if flip {
        anchor.top() - px(4.) - h
    } else {
        anchor.bottom() + px(4.)
    };
    Some(Rect::new(
        point(left.clamp(safe.left(), safe.right() - width), y),
        size(width, h),
    ))
}

pub(super) fn dock(safe: Rect, list: Rect) -> Option<Rect> {
    if list.size.height < DOCK_MIN_HEIGHT {
        return None;
    }
    let right = safe.right() - list.right();
    let left = list.left() - safe.left();
    let (x, width) = if right >= px(281.) {
        (list.right() + px(1.), (right - px(1.)).min(px(340.)))
    } else if left >= px(281.) {
        let width = (left - px(1.)).min(px(340.));
        (list.left() - px(1.) - width, width)
    } else {
        return None;
    };
    Some(Rect::new(
        point(x, list.top()),
        size(width, list.size.height),
    ))
}

impl EditorView {
    pub(super) fn mono(&self, cx: &App) -> SharedString {
        self.font
            .clone()
            .unwrap_or_else(|| cx.theme().mono_font_family.clone())
    }

    pub(super) fn measure(
        &self,
        text: &str,
        size: f32,
        weight: FontWeight,
        w: &Window,
        cx: &App,
    ) -> Pixels {
        // Tinymist returns multiline signatures and detail strings.
        text.lines()
            .map(|line| {
                let mut run = w.text_style().to_run(line.len());
                run.font.family = self.mono(cx);
                run.font.weight = weight;
                w.text_system()
                    .shape_line(line.to_owned().into(), px(size), &[run], None)
                    .width
            })
            .max()
            .unwrap_or_default()
    }

    pub(super) fn frame(&self) -> Div {
        popup_frame(self.palette.mode)
            .text_color(rgb(self.palette.ui.text_primary))
            .text_size(px(13.))
            .line_height(px(18.))
            .overflow_hidden()
    }

    pub(super) fn layer(&self, rect: Rect, d: Div) -> AnyElement {
        let origin = self.ide.bounds.unwrap_or_default().origin;
        deferred(
            d.absolute()
                .left(rect.left() - origin.x)
                .top(rect.top() - origin.y)
                .w(rect.size.width)
                .h(rect.size.height),
        )
        .with_priority(2)
        .into_any_element()
    }

    fn card_anchor(&self, card: &Card) -> Option<Rect> {
        let at = match card {
            Card::Documentation(at, _) | Card::Thumbnail(at, _) => *at,
            Card::Rename(r) => r.range.start,
            Card::Completion(_) => self.selection.head_utf8,
        };
        self.projection.bounds(at).or_else(|| {
            self.visible_atoms()
                .find(|a| a.source.contains(&at))
                .and_then(|a| self.projection.bounds(a.source.start))
        })
    }

    // Edits evict affected rows before GPUI renders, and prepaint replaces them.
    // Resolve a missing anchor against the new projection before dismissing.
    pub(in crate::view) fn check_popup_anchor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.ide.current() else {
            return;
        };
        let new = self.card_anchor(card);
        if new.is_none() {
            let rename = self.ide.renaming();
            self.ide.close_card(cx);
            if rename {
                self.focus(w, cx);
            }
            cx.notify();
        } else if new != self.ide.popup.anchor {
            cx.notify();
        }
    }

    pub(in crate::view) fn popups(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut result = Vec::new();
        let Some(room) = self.ide.bounds else {
            return result;
        };
        let safe = Rect::new(point(px(0.), px(0.)), w.viewport_size()).dilate(-px(8.));
        if safe.size.width <= px(0.) || safe.size.height <= px(0.) {
            return result;
        }
        let caret = self
            .projection
            .bounds(self.selection.head_utf8)
            .filter(|b| room.intersects(b));
        if let Some(caret) = caret
            && let Some(light) = self.lightbulb(caret, w, cx)
        {
            result.push(light);
        }
        let mut occupied = None;
        if self.ide.popup.card.is_some() {
            let open = self.ide.popup.open;
            let offset = self.ide.popup.sample(
                cx.background_executor().now(),
                self.reduced || cx.reduce_motion(),
            );
            if self.ide.popup.track.is_active() {
                w.request_animation_frame();
            } else if !open {
                self.ide.retire(Some(w), cx);
            }
            if let Some(mut card) = self.ide.popup.card.take() {
                if open {
                    self.ide.popup.anchor = self.card_anchor(&card);
                }
                if let Some(anchor) = self.ide.popup.anchor.filter(|b| room.intersects(b))
                    && let Some((mut rect, body)) = self.card(&mut card, safe, anchor, w, cx)
                {
                    let dy = if rect.top() >= anchor.bottom() {
                        offset
                    } else {
                        -offset
                    };
                    rect.origin.y = (rect.top() + dy).clamp(
                        safe.top(),
                        (safe.bottom() - rect.size.height).max(safe.top()),
                    );
                    occupied = Some(rect);
                    let frame = body
                        .debug_selector(|| "editor-ide-popup".into())
                        .opacity(self.ide.popup.track.value())
                        .when(open, |d| {
                            d.occlude()
                                // Occlusion shields the source. Let pointer events bubble
                                // to GPUI's window selection layer for QuickDoc drags.
                                .on_mouse_move(cx.listener(|v, _, _, _| {
                                    v.ide.hover_exit = None;
                                }))
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                        });
                    result.push(self.layer(rect, frame));
                }
                self.ide.popup.card = Some(card);
                if occupied.is_none() && open && self.ide.popup.anchor.is_some() {
                    // An invisible list must never consume Enter or Tab.
                    let rename = self.ide.renaming();
                    self.ide.close_card(cx);
                    if rename {
                        self.focus(w, cx);
                    }
                }
            }
        }
        if let Some(caret) = caret
            && let Some(strip) = self.parameter_strip(safe, caret, occupied, w, cx)
        {
            result.push(strip);
        }
        result
    }

    fn card(
        &self,
        card: &mut Card,
        safe: Rect,
        anchor: Rect,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(Rect, Div)> {
        let frame = self.frame();
        match card {
            Card::Completion(menu) => {
                let (count, row, extra) = menu.metrics();
                let start = self
                    .projection
                    .bounds(menu.start)
                    .filter(|b| b.top() == anchor.top())
                    .unwrap_or(anchor);
                let x = if menu.actions() {
                    anchor.left()
                } else {
                    start.left() - px(34.)
                };
                let mut rect = place(
                    safe,
                    anchor,
                    size(menu.width, px(count as f32 * row + extra)),
                    x,
                )?;
                let rows = ((f32::from(rect.size.height) - extra) / row).floor() as usize;
                if rows == 0 {
                    return None;
                }
                let h = px(rows as f32 * row + extra);
                if rect.top() < anchor.top() {
                    rect.origin.y += rect.size.height - h;
                }
                rect.size.height = h;
                if rows != menu.rows {
                    menu.scroll
                        .scroll_to_item(menu.selected, gpui::ScrollStrategy::Nearest);
                }
                menu.rows = rows;
                if menu.documentation.visible() {
                    menu.documentation = match menu.documentation {
                        Documentation::AutoDockedCitation => Documentation::Auto,
                        Documentation::Docked if self.ide.auto_docs && !menu.citation_lookup() => {
                            Documentation::Auto
                        }
                        _ => Documentation::Requested,
                    };
                }
                let list = self.menu_view(menu, rect.size.width, w, cx);
                if menu.documentation != Documentation::Off
                    && (menu.documentation != Documentation::Auto
                        || self.ide.auto_docs
                        || menu.selected_citation())
                    && let Some(doc) = &menu.preview
                {
                    let above = rect.top() < anchor.top();
                    let mut dock_rect = rect;
                    if menu.selected_citation() && rect.size.height < DOCK_MIN_HEIGHT {
                        // One row plus its footer is shorter than a readable
                        // preview. Extend only the side panel away from the caret.
                        if above && rect.bottom() - safe.top() >= DOCK_MIN_HEIGHT {
                            dock_rect.origin.y = rect.bottom() - DOCK_MIN_HEIGHT;
                            dock_rect.size.height = DOCK_MIN_HEIGHT;
                        } else if !above && safe.bottom() - rect.top() >= DOCK_MIN_HEIGHT {
                            dock_rect.size.height = DOCK_MIN_HEIGHT;
                        }
                    }
                    if let Some(side) = dock(safe, dock_rect) {
                        menu.documentation = if menu.citation_lookup()
                            && menu.documentation == Documentation::Auto
                        {
                            Documentation::AutoDockedCitation
                        } else {
                            Documentation::Docked
                        };
                        let on_left = side.left() < rect.left();
                        let preview = div()
                            .w(side.size.width + px(1.))
                            .h_full()
                            .flex_shrink_0()
                            .when(on_left, |d| d.border_r_1())
                            .when(!on_left, |d| d.border_l_1())
                            .border_color(rgb(self.palette.ui.border_subtle))
                            .child(doc.render(self, w, cx));
                        let expanded = side.size.height > rect.size.height;
                        let list = list.when(expanded, |d| d.h(rect.size.height));
                        let frame = frame.flex().when(expanded && above, |d| d.items_end());
                        let frame = if on_left {
                            frame.child(preview).child(list)
                        } else {
                            frame.child(list).child(preview)
                        };
                        return Some((rect.union(&side), frame));
                    } else if menu.documentation == Documentation::Requested {
                        menu.documentation = Documentation::Standalone;
                        return Some((
                            place(safe, anchor, doc.preferred(self, w, cx), anchor.left())?,
                            frame.child(doc.render(self, w, cx)),
                        ));
                    }
                }
                Some((rect, frame.child(list)))
            }
            Card::Documentation(_, doc) => Some((
                place(safe, anchor, doc.preferred(self, w, cx), anchor.left())?,
                frame.child(doc.render(self, w, cx)),
            )),
            Card::Thumbnail(_, image) => {
                let dimensions = image.size(0);
                let image = image.clone();
                let owner = cx.weak_entity();
                let extent = size(
                    px(dimensions.width.0 as f32 / self.scale.max(1.) + 18.),
                    px(dimensions.height.0 as f32 / self.scale.max(1.) + 18.),
                );
                Some((
                    place(safe, anchor, extent, anchor.left())?,
                    frame.p(px(8.)).child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                let _ = owner.update(cx, |v, _| {
                                    v.analysis.uploads.paint(bounds, &image, window)
                                });
                            },
                        )
                        .size_full(),
                    ),
                ))
            }
            Card::Rename(r) => self.rename_view(r, safe, anchor, w, cx),
        }
    }
}
