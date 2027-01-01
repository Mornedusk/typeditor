//! Session-local follow-ups. The editable payload contains CPU data only.
use super::*;
use std::{cell::RefCell, collections::VecDeque};
use typeditor_theme::{
    contracts::{CARD_RADIUS, SCROLLBAR_TRACK_WIDTH},
    tokens::FOCUS_CLEARANCE,
};

const CAPACITY: usize = 16;
const ROW_HEIGHT: f32 = 26.;
const VISIBLE_ROWS: usize = 3;

pub(super) fn reveal_scroll_item(
    item: Stateful<Div>,
    id: u64,
    index: usize,
    axis: Axis,
    scroll: &ScrollHandle,
    w: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let state = w.use_keyed_state(("scroll-item-focus", id), cx, |_, cx| {
        // Image chips are tab stops. Queue rows contain tab stops.
        (
            cx.focus_handle().tab_stop(axis == Axis::Horizontal),
            RefCell::new(None),
        )
    });
    let (focus, previous) = state.read(cx);
    let leaf = focus
        .contains_focused(w, cx)
        .then(|| w.focused(cx))
        .flatten();
    let leaf = leaf.map(|handle| handle.downgrade());
    let changed = *previous.borrow() != leaf;
    let reveal = changed && leaf.is_some() && w.last_input_was_keyboard();
    if changed {
        previous.replace(leaf);
    }
    // A wheel gesture can move past the focused item until keyboard focus moves again.
    if reveal && let Some(bounds) = scroll.bounds_for_item(index) {
        let view = scroll.bounds();
        let gap = px(FOCUS_CLEARANCE);
        let mut offset = scroll.offset();
        let min = (view.origin - bounds.origin).along(axis) + gap;
        let max = (view.bottom_right() - bounds.bottom_right()).along(axis) - gap;
        let next = offset.along(axis).clamp(min, max.max(min));
        if next != offset.along(axis) {
            match axis {
                Axis::Horizontal => offset.x = next,
                Axis::Vertical => offset.y = next,
            }
            scroll.set_offset(offset);
        }
    }
    item.track_focus(focus)
}

pub(super) struct QueuedPrompt {
    id: u64,
    pub(super) submission: Submission,
    pub(super) backup: live::Backup,
    pub(super) state: FollowUpState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FollowUpState {
    Waiting,
    Unconfirmed,
    RejectedImage(usize),
}

#[derive(Default)]
pub(in crate::shell) struct FollowUps {
    pub(super) waiting: VecDeque<QueuedPrompt>,
    pub(super) steering: Option<QueuedPrompt>,
    pub(super) dispatching: Option<QueuedPrompt>,
    pub(super) blocked: bool,
    pub(super) reserved_image: bool,
    serial: u64,
}

impl FollowUps {
    pub(in crate::shell) fn len(&self) -> usize {
        self.waiting.len() + usize::from(self.steering.is_some())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.steering.is_none()
    }

    pub(super) fn full(&self) -> bool {
        // Keep space to restore the promoted prompt until the peer accepts it.
        self.len() + usize::from(self.dispatching.is_some()) + usize::from(self.reserved_image)
            >= CAPACITY
    }

    pub(super) fn capture(&mut self, submission: Submission, backup: live::Backup) -> QueuedPrompt {
        self.serial += 1;
        QueuedPrompt {
            id: self.serial,
            submission,
            backup,
            state: FollowUpState::Waiting,
        }
    }

    pub(super) fn next_sendable(&self) -> Option<usize> {
        self.waiting
            .iter()
            .position(|entry| entry.state == FollowUpState::Waiting)
    }

    pub(super) fn retry(&mut self, entry: QueuedPrompt) {
        let index = self
            .waiting
            .partition_point(|waiting| waiting.id < entry.id);
        self.waiting.insert(index, entry);
    }
}

impl Workbench {
    pub(in crate::shell) fn queued_stack(
        &self,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Option<Stateful<Div>> {
        let followups = &self.assistant.chat.followups;
        let queue = &followups.waiting;
        if queue.is_empty() {
            return None;
        }
        let generation = self.live.generation;
        let ui = self.ui();
        let edit = self.t(K::ChatEditQueued);
        let remove = self.t(K::ChatRemoveQueued);
        let sendable =
            (!self.assistant.chat.running() && !self.live.switching && self.live.connected())
                .then(|| followups.next_sendable())
                .flatten();
        let viewport = col()
            .id("queued-stack-viewport")
            .debug_selector(|| "queued-stack-viewport".into())
            .overflow_y_scroll()
            .max_h(px(ROW_HEIGHT * VISIBLE_ROWS as f32 + 2. * FOCUS_CLEARANCE))
            .p(px(FOCUS_CLEARANCE));
        let scroll = (queue.len() > VISIBLE_ROWS).then(|| {
            w.use_keyed_state(("queued-stack-scroll", generation), cx, |_, _| {
                ScrollHandle::new()
            })
            .read(cx)
            .clone()
        });
        let viewport = viewport.when_some(scroll.as_ref(), |d, scroll| {
            d.track_scroll(scroll)
                .pr(px(FOCUS_CLEARANCE + SCROLLBAR_TRACK_WIDTH))
        });
        let viewport = w.with_id(("queued-stack-focus", generation), |w| {
            viewport.children(queue.iter().enumerate().map(|(index, entry)| {
                let id = entry.id;
                let selector = format!("queued-{index}");
                let edit_selector = format!("edit-queued-{index}");
                let remove_selector = format!("remove-queued-{index}");
                let send_selector = format!("send-queued-{index}");
                let prompt = &entry.submission.prompt.plain;
                let preview = if prompt.trim().is_empty() {
                    entry
                        .submission
                        .quotes
                        .iter()
                        .find_map(|q| q.comment.as_deref())
                } else {
                    Some(prompt.as_ref())
                };
                let image_count = entry.backup.images.len();
                let preview = preview
                    .and_then(|text| text.trim().lines().next())
                    .unwrap_or_default();
                let end = preview.floor_char_boundary(256);
                let preview = if end == preview.len() {
                    preview.to_owned()
                } else {
                    format!("{}…", &preview[..end])
                };
                let row = row()
                    .id(("queued-prompt", id))
                    .debug_selector(move || selector.clone())
                    .h(px(ROW_HEIGHT))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(4.))
                    .child(div().min_w_0().flex_1().truncate().child(preview))
                    .when(entry.state == FollowUpState::Unconfirmed, |d| {
                        d.child(div().min_w_0().truncate().child(self.t(K::ChatUnconfirmed)))
                    })
                    .when(image_count > 0, |d| {
                        d.child(
                            div().flex_shrink_0().child(
                                self.tr
                                    .text(K::DropImagesCount)
                                    .replace("{count}", &image_count.to_string()),
                            ),
                        )
                    })
                    .when(sendable == Some(index), |d| {
                        let label = self.t(K::Send);
                        d.child(
                            self.icon_button(
                                ("send-queued", id),
                                "send",
                                label.clone(),
                                false,
                                cx,
                                move |s, w, cx| {
                                    let queue = &s.assistant.chat.followups;
                                    if s.live.generation == generation
                                        && let Some(index) = queue.next_sendable()
                                        && queue.waiting[index].id == id
                                    {
                                        let before = s.assistant_signal();
                                        s.drain_followup(w, cx);
                                        s.notify_chat_change(before, cx);
                                    }
                                },
                            )
                            .debug_selector(move || send_selector.clone())
                            .aria_label(label),
                        )
                    })
                    .child(
                        self.icon_button(
                            ("edit-queued", id),
                            "write",
                            edit.clone(),
                            false,
                            cx,
                            move |s, w, cx| {
                                s.change_queued(generation, id, true, w, cx);
                            },
                        )
                        .debug_selector(move || edit_selector.clone())
                        .aria_label(edit.clone())
                        .flex_shrink_0(),
                    )
                    .child(
                        self.icon_button(
                            ("remove-queued", id),
                            "x",
                            remove.clone(),
                            false,
                            cx,
                            move |s, w, cx| {
                                s.change_queued(generation, id, false, w, cx);
                            },
                        )
                        .debug_selector(move || remove_selector.clone())
                        .aria_label(remove.clone())
                        .flex_shrink_0(),
                    );
                row.when_some(scroll.as_ref(), |row, scroll| {
                    reveal_scroll_item(row, id, index, Axis::Vertical, scroll, w, cx)
                })
            }))
        });
        Some(
            col()
                .id("queued-stack")
                .debug_selector(|| "queued-stack".into())
                .role(Role::Group)
                .aria_label(self.t(K::ChatQueued))
                .relative()
                .flex_shrink_0()
                .rounded(px(CARD_RADIUS))
                .border_1()
                .border_color(rgb(ui.border_subtle))
                .bg(rgb(ui.bg_canvas))
                .text_size(px(12.))
                .text_color(rgb(ui.text_secondary))
                .child(viewport)
                .when_some(scroll, |card, scroll| {
                    card.child(
                        typeditor_theme::vertical_scrollbar!(
                            "queued-stack-scrollbar",
                            &scroll,
                            ui.text_muted
                        )
                        .debug_selector(|| "queued-stack-scrollbar".into()),
                    )
                }),
        )
    }

    fn change_queued(&mut self, generation: u64, id: u64, edit: bool, w: &mut Window, cx: &mut Cx) {
        if generation != self.live.generation || self.live.switching {
            return;
        }
        let Some(index) = self
            .assistant
            .chat
            .followups
            .waiting
            .iter()
            .position(|entry| entry.id == id)
        else {
            return;
        };
        let before = self.assistant_signal();
        let available = match self.assistant.chat.followups.waiting[index].state {
            FollowUpState::RejectedImage(_) => live::Backup::draft_empty(&self.assistant, cx),
            _ => live::Backup::composer_empty(&self.assistant, cx),
        };
        if edit && !available {
            self.live.error = Some(self.t(K::ChatDraftOccupied));
        } else if let Some(mut entry) = self.assistant.chat.followups.waiting.remove(index) {
            self.live.error = None;
            if let FollowUpState::RejectedImage(turn) = entry.state
                && let Some(row) = self.assistant.chat.messages.get_mut(turn)
                && row.unaccepted
                && let Some((displayed, backed_up)) =
                    row.images.first().zip(entry.backup.images.first())
                && std::ptr::eq(displayed.attachment(), backed_up.attachment())
            {
                row.images = row.images.iter().map(images::Photo::for_history).collect();
            }
            if edit {
                entry.backup.restore(&mut self.assistant, w, cx);
                retire(entry.submission, cx);
                self.sync_chat_images(w, cx);
                w.focus(&self.assistant.draft.focus_handle(cx), cx);
            } else {
                retire(entry, cx);
            }
        }
        self.notify_chat_change(before, cx);
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn queued_stack_preserves_focus_clearance_in_narrow_composer() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use typeditor_theme::contracts::PANE_PADDING_X;

    let _lane = WORKFLOW.lock();
    for theme in [K::ThemeDark, K::ThemeLight] {
        let (_dir, app, mut v, shell) = project_window("Hello");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.assistant_width = Some(pane_grid::MIN_ASSISTANT);
                s.assistant.open = true;
                s.live.snapshot.caps.supports_steer = false;
                s.command(theme, w, cx);
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value("Start", w, cx));
                s.submit_prompt(false, w, cx);
            });
        });
        v.run_until_parked();
        assert!(v.debug_bounds("queued-stack").is_none());
        assert!(v.debug_bounds("queued-stack-viewport").is_none());

        let check_buttons = |v: &mut VisualTestContext, selectors: &[&'static str], right| {
            let view = v.debug_bounds("queued-stack-viewport").unwrap();
            for &selector in selectors {
                let button = v.debug_bounds(selector).unwrap();
                let clearance = px(FOCUS_CLEARANCE);
                assert!(button.left() - view.left() >= clearance, "{selector} left");
                assert!(
                    view.right() - button.right() >= px(right),
                    "{selector} right"
                );
                assert!(button.top() - view.top() >= clearance, "{selector} top");
                assert!(
                    view.bottom() - button.bottom() >= clearance,
                    "{selector} bottom"
                );
            }
        };
        for count in 1..=4 {
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.assistant.draft.update(cx, |d, cx| {
                        d.set_value(format!("Follow-up {count}"), w, cx);
                    });
                    s.submit_prompt(false, w, cx);
                    assert_eq!(s.assistant.chat.followups.waiting.len(), count);
                    if count == 4 {
                        s.consume(SessionEvent::TurnCancelled, w, cx);
                    }
                });
            });
            v.run_until_parked();
            let card = v.debug_bounds("queued-stack").unwrap();
            let view = v.debug_bounds("queued-stack-viewport").unwrap();
            let composer = v.debug_bounds("assistant-composer").unwrap();
            let track = v.debug_bounds("queued-stack-scrollbar");
            assert_eq!(
                composer.size.width,
                px(pane_grid::MIN_ASSISTANT - 2. * PANE_PADDING_X)
            );
            assert!((card.left() - composer.left()).abs() <= px(0.5));
            assert!((card.right() - composer.right()).abs() <= px(0.5));
            assert_eq!(view.size.height, px(26. * count.min(3) as f32 + 8.));
            assert_eq!(card.size.height - view.size.height, px(2.));
            assert_eq!(v.debug_bounds("queued-0").unwrap().size.height, px(26.));
            assert_eq!(track.is_some(), count > 3);
            let right = if let Some(track) = track {
                assert_eq!(track.right(), view.right());
                FOCUS_CLEARANCE + SCROLLBAR_TRACK_WIDTH
            } else {
                FOCUS_CLEARANCE
            };
            check_buttons(&mut v, &["edit-queued-0", "remove-queued-0"], right);
            if count >= 3 {
                check_buttons(
                    &mut v,
                    &[
                        "edit-queued-1",
                        "remove-queued-1",
                        "edit-queued-2",
                        "remove-queued-2",
                    ],
                    right,
                );
            }
            if count == 4 {
                check_buttons(&mut v, &["send-queued-0"], right);
                let last = v.debug_bounds("queued-3").unwrap();
                assert!(last.bottom() > view.bottom());
                v.simulate_event(ScrollEvent {
                    position: view.center(),
                    delta: ScrollDelta::Pixels(point(px(0.), -last.size.height)),
                    modifiers: Default::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                });
                v.run_until_parked();
                check_buttons(&mut v, &["edit-queued-3", "remove-queued-3"], right);
                v.simulate_event(ScrollEvent {
                    position: view.center(),
                    delta: ScrollDelta::Pixels(point(px(0.), last.size.height)),
                    modifiers: Default::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                });
                let core = v.update(|_, cx| shell.read(cx).theme.mode().surfaces().focus);
                assistant::tab_to_painted_focus(&mut v, "remove-queued-2", core, "tab");
                v.simulate_keystrokes("tab");
                v.run_until_parked();
                let edit = v.debug_bounds("edit-queued-3").unwrap();
                v.update(|w, _| crate::shell::tests::assert_field_paint(w, edit, view, core));
                v.simulate_event(ScrollEvent {
                    position: view.center(),
                    delta: ScrollDelta::Pixels(point(px(0.), last.size.height)),
                    modifiers: Default::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                });
                v.run_until_parked();
                assert!(v.debug_bounds("edit-queued-3").unwrap().bottom() > view.bottom());
                v.simulate_keystrokes("tab");
                v.run_until_parked();
                let remove = v.debug_bounds("remove-queued-3").unwrap();
                v.update(|w, _| crate::shell::tests::assert_field_paint(w, remove, view, core));
                let first =
                    assistant::tab_to_painted_focus(&mut v, "send-queued-0", core, "shift-tab");
                v.update(|w, _| crate::shell::tests::assert_field_paint(w, first, view, core));
            }
        }
        app.quit();
    }
}
