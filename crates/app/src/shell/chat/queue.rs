//! Session-local follow-ups. The editable payload contains CPU data only.
use super::*;
use std::collections::VecDeque;

const CAPACITY: usize = 16;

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
    pub(in crate::shell) fn queued_stack(&self, cx: &mut Cx) -> Option<AnyElement> {
        let followups = &self.assistant.chat.followups;
        let queue = &followups.waiting;
        if queue.is_empty() {
            return None;
        }
        let generation = self.live.generation;
        let fg = self.ui().text_secondary;
        let edit = self.t(K::ChatEditQueued);
        let remove = self.t(K::ChatRemoveQueued);
        let sendable =
            (!self.assistant.chat.running() && !self.live.switching && self.live.connected())
                .then(|| followups.next_sendable())
                .flatten();
        Some(
            col()
                .id("queued-stack")
                .role(Role::Group)
                .aria_label(self.t(K::ChatQueued))
                .max_h(px(78.))
                .overflow_y_scroll()
                .text_size(px(12.))
                .text_color(rgb(fg))
                .children(queue.iter().enumerate().map(|(index, entry)| {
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
                    row()
                        .id(("queued-prompt", id))
                        .debug_selector(move || selector.clone())
                        .h(px(26.))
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
                        )
                }))
                .into_any_element(),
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
