use super::super::{ReviewHunkAction, diff::Review};
use super::{EditorView, Palette, RowKind, RowPaint, TextKey, fragments};
use gpui::{
    AnyElement, ContentMask, Context, CursorStyle, IntoElement, KeyDownEvent, Window, div, fill,
    point, prelude::*, px, rgb, size,
};
use std::ops::Range;
use typeditor_theme::{
    contracts::{ISLAND_RADIUS, ROW_INSET, ROW_RADIUS, Rgb, ThemeMode},
    tokens::{FOCUS_CLEARANCE, IconHint, Theme, icon_svg, keyboard_focus},
};

const TOOLBAR_HEIGHT: f32 = 28.;
const BUTTON_SIZE: f32 = TOOLBAR_HEIGHT - 2. * ROW_INSET;
const BUTTON_GAP: f32 = 4.;
const TOOLBAR_WIDTH: f32 = 3. * BUTTON_SIZE + 2. * BUTTON_GAP + 2. * ROW_INSET;

pub(super) fn toolbar_fills(palette: &Palette) -> [Rgb; 3] {
    let ui = palette.ui;
    let theme = Theme::new(palette.mode);
    [
        ui.bg_elevated,
        theme.hover_surface(ui.bg_elevated),
        match palette.mode {
            ThemeMode::Dark => theme.selected_bg(),
            ThemeMode::Light => theme.active_surface(ui.bg_elevated),
        },
    ]
}

pub(super) fn prepaint(
    view: &EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> Vec<AnyElement> {
    if view.ime.composing || view.review.is_empty() {
        return Vec::new();
    }
    let bounds = view.projection.viewport;
    let width = px(TOOLBAR_WIDTH);
    let edge = px(FOCUS_CLEARANCE);
    let x = (bounds.right() - width - edge).max(bounds.left() + edge);
    let mut toolbars = Vec::new();
    for (row, top) in view.projection.rows() {
        if let RowKind::Actions(id) = row.kind {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let height = px(TOOLBAR_HEIGHT);
                let mut child = toolbar(view, id, cx).into_any_element();
                child.layout_as_root(size(width, height).into(), window, cx);
                let top = top + px((row.height - TOOLBAR_HEIGHT) / 2.);
                child.prepaint_at(point(x, top), window, cx);
                toolbars.push(child);
            });
        }
    }
    toolbars
}

fn toolbar(view: &EditorView, id: u64, cx: &Context<EditorView>) -> impl IntoElement {
    let palette = view.palette;
    let ui = palette.ui;
    let [rest, hover, active] = toolbar_fills(&palette).map(rgb);
    let buttons = [
        (
            "review-keep",
            "check",
            TextKey::AiKeep,
            ReviewHunkAction::Keep(id),
        ),
        (
            "review-revert",
            "rebuild",
            TextKey::AiRevert,
            ReviewHunkAction::Revert(id),
        ),
        (
            "review-comment",
            "comment",
            TextKey::AiComment,
            ReviewHunkAction::Comment(id),
        ),
    ];
    div()
        .id(("review-toolbar", id))
        .debug_selector(move || format!("review-toolbar-{id}"))
        .block_mouse_except_scroll()
        .cursor(CursorStyle::Arrow)
        // A pointer press leaves the editor's current focus and selection in place.
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_hover(cx.listener(|view, hovered, _, cx| {
            if *hovered {
                view.leave_hover(cx);
            }
        }))
        .w(px(TOOLBAR_WIDTH))
        .h(px(TOOLBAR_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(BUTTON_GAP))
        .rounded(px(ISLAND_RADIUS))
        .border_1()
        .border_color(rgb(ui.border_subtle))
        .bg(rest)
        .children(buttons.into_iter().map(|(name, icon, text, action)| {
            keyboard_focus(
                div()
                    .id((name, id))
                    .debug_selector(move || format!("{name}-{id}"))
                    .size(px(BUTTON_SIZE))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(ROW_RADIUS))
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(move |button| button.bg(hover))
                    .active(move |button| button.bg(active))
                    .on_key_down(|event: &KeyDownEvent, _, cx| {
                        let stroke = &event.keystroke;
                        if matches!(stroke.key.as_str(), "enter" | "space")
                            && !stroke.modifiers.modified()
                        {
                            cx.stop_propagation();
                        }
                    })
                    .icon_hint(view.strings.text(text).to_owned())
                    .child(icon_svg(icon, 14., ui.text_primary)),
                palette.mode,
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                if view.review_hunk_action(action, window, cx)
                    && matches!(
                        action,
                        ReviewHunkAction::Keep(_) | ReviewHunkAction::Revert(_)
                    )
                {
                    view.focus(window, cx);
                }
            }))
        }))
}

pub(super) fn paint_emphasis(
    review: &Review,
    palette: &Palette,
    geom: RowPaint<'_>,
    window: &mut Window,
) {
    let row = geom.row;
    let (Some(first), Some(last)) = (row.pieces.first(), row.pieces.last()) else {
        return;
    };
    let visible = first.source.start..last.source.end;
    let mut paint = |ranges: &[Range<usize>], origin: usize, color| {
        let start = visible.start.saturating_sub(origin);
        let end = visible.end.saturating_sub(origin);
        let first = ranges.partition_point(|range| range.end <= start);
        for range in &ranges[first..] {
            if range.start >= end {
                break;
            }
            let bytes = origin + range.start..origin + range.end;
            fragments(row, &bytes, |left, width| {
                window.paint_quad(fill(geom.rect(left, width), color))
            });
        }
    };
    match row.kind {
        RowKind::Source => {
            let color = rgb(palette.surfaces.diff_inserted_emphasis);
            for hunk in review.applied_touching(visible.clone()) {
                paint(&hunk.added_emphasis, hunk.current_utf8.start, color);
            }
        }
        RowKind::Deleted(id) => {
            if let Some(hunk) = review.applied_by_id(id) {
                paint(
                    &hunk.removed_emphasis,
                    0,
                    rgb(palette.surfaces.diff_deleted_emphasis),
                );
            }
        }
        RowKind::Actions(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::tests::{applied_hunk, mounted};
    use gpui::{KeyUpEvent, Keystroke};

    #[test]
    fn focused_review_action_activates_on_enter_and_space_without_editing_source() {
        for key in ["enter", "space"] {
            let source = "changed\n";
            let (mut app, mut visual, editor) = mounted(source);
            let mut events = app.events::<ReviewHunkAction, _>(&editor);
            visual.update(|window, cx| {
                editor.update(cx, |view, cx| {
                    view.set_applied_diff(
                        vec![applied_hunk(source, 1, 0..7, "original")],
                        window,
                        cx,
                    );
                    view.focus(window, cx);
                });
            });
            visual.run_until_parked();
            visual.update(|window, cx| window.focus_next(cx));
            visual.run_until_parked();
            visual.update(|window, cx| assert!(!editor.read(cx).focus.is_focused(window)));

            visual.simulate_keystrokes(key);
            assert!(events.try_recv().is_err(), "{key} activated before release");
            visual.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).expect("activation key"),
            });
            visual.run_until_parked();
            assert_eq!(
                events
                    .try_recv()
                    .unwrap_or_else(|error| panic!("{key}: {error}")),
                ReviewHunkAction::Keep(1)
            );
            assert!(events.try_recv().is_err(), "{key} activated twice");
            visual.update(|window, cx| {
                let view = editor.read(cx);
                assert_eq!(view.snapshot(), source);
                assert!(view.applied_diff_hunks().is_empty());
                assert!(view.focus.is_focused(window));
            });
        }
    }
}
