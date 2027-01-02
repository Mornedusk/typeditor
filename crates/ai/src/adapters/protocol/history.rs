//! Display-only replay state, independent of the live turn.
use super::jsonrpc::{MAX_FRAME_BYTES, MAX_PENDING_REQUESTS};
use super::tools::{Call, LIMIT, prefix, replay_text, valid_id};
use super::{Event, Result, Ui, history_turn_heap_bytes, plan_heap_bytes};
use crate::{HistorySegment, HistoryTurn, PlanStep};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

// A draft uses 1/8 of a frame and completed turns use 1/4. The other 5/8
// leave headroom for the draft and its display snapshot to overlap (including
// cloned tool output), bounded indexes, and other deferred events.
pub(super) const TURN_BYTES: usize = MAX_FRAME_BYTES / 8;
const FINISHED_BYTES: usize = MAX_FRAME_BYTES / 4;

#[derive(Default)]
pub(super) struct History {
    draft: Draft,
    finished: VecDeque<(HistoryTurn, usize)>,
    finished_bytes: usize,
}

#[derive(Default)]
struct Draft {
    prompt: Text,
    parts: Vec<Part>,
    // Index storage and duplicate IDs are bounded by the request count and
    // tools::valid_id, independent of the byte budget for the tool records.
    tools: HashMap<String, usize>,
    bytes: usize,
}

enum Part {
    Thinking(Text),
    Text(Text),
    Plan(Vec<PlanStep>),
    Tool(Box<Tool>),
}

struct Tool {
    id: Option<String>,
    done: bool,
    call: Call,
}

#[derive(Default)]
struct Text {
    raw: String,
    truncated: bool,
}

impl Text {
    fn append(&mut self, text: &str, bytes: &mut usize) {
        if self.truncated || text.is_empty() {
            return;
        }
        let capacity = self.raw.capacity();
        let limit = LIMIT.min(capacity + (TURN_BYTES - *bytes));
        let accepted = prefix(text, limit - self.raw.len());
        let needed = self.raw.len() + accepted.len();
        if needed > capacity {
            let target = needed.max(capacity * 2).min(limit);
            self.raw.reserve_exact(target - self.raw.len());
            *bytes += self.raw.capacity() - capacity;
        }
        self.raw.push_str(accepted);
        self.truncated = accepted.len() != text.len();
    }

    fn display(self) -> String {
        let displayed = replay_text(&self.raw, self.truncated);
        if displayed == self.raw {
            self.raw
        } else {
            displayed.to_owned()
        }
    }
}

impl Draft {
    fn push(&mut self, part: Part, heap: usize) -> bool {
        let capacity = self.parts.capacity();
        let growth = if self.parts.len() == capacity {
            capacity.max(1)
        } else {
            0
        };
        if heap + growth * size_of::<Part>() > TURN_BYTES - self.bytes {
            return false;
        }
        self.parts.reserve_exact(growth);
        self.bytes += heap + (self.parts.capacity() - capacity) * size_of::<Part>();
        self.parts.push(part);
        true
    }
}

impl History {
    pub(super) fn user_chunk(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.draft.parts.is_empty() {
            self.next_turn();
        }
        self.draft.prompt.append(text, &mut self.draft.bytes);
    }

    pub(super) fn user_message_parts<'a>(&mut self, parts: impl Iterator<Item = &'a str>) {
        let mut parts = parts.filter(|part| !part.is_empty()).peekable();
        if parts.peek().is_some() && !self.draft.prompt.raw.is_empty() {
            self.draft.prompt.append("\n", &mut self.draft.bytes);
        }
        for part in parts {
            self.draft.prompt.append(part, &mut self.draft.bytes);
        }
    }

    pub(super) fn next_turn(&mut self) {
        let draft = std::mem::take(&mut self.draft);
        let turn = HistoryTurn {
            prompt: draft.prompt.display(),
            segments: draft
                .parts
                .into_iter()
                .filter_map(|part| {
                    Some(match part {
                        Part::Thinking(text) if !text.raw.is_empty() => {
                            HistorySegment::Thinking(text.display())
                        }
                        Part::Text(text) if !text.raw.is_empty() => {
                            HistorySegment::Text(text.display())
                        }
                        Part::Thinking(_) | Part::Text(_) => return None,
                        Part::Plan(steps) => HistorySegment::Plan(steps),
                        Part::Tool(tool) => {
                            HistorySegment::Tool(Box::new(tool.call.snapshot(tool.id, tool.done)))
                        }
                    })
                })
                .collect(),
        };
        if turn.prompt.is_empty() && turn.segments.is_empty() {
            return;
        }
        let bytes = size_of::<HistoryTurn>() + history_turn_heap_bytes(&turn);
        if bytes > FINISHED_BYTES {
            return;
        }
        while self.finished.len() == MAX_PENDING_REQUESTS
            || self.finished_bytes + bytes > FINISHED_BYTES
        {
            if let Some((_, dropped)) = self.finished.pop_front() {
                self.finished_bytes -= dropped;
            }
        }
        self.finished_bytes += bytes;
        self.finished.push_back((turn, bytes));
    }

    pub(super) fn thinking(&mut self, text: &str) {
        self.segment_text(text, true);
    }

    pub(super) fn text(&mut self, text: &str) {
        self.segment_text(text, false);
    }

    fn segment_text(&mut self, text: &str, thinking: bool) {
        if text.is_empty() {
            return;
        }
        let draft = &mut self.draft;
        let matches_kind = |part: &Part| {
            matches!(
                (thinking, part),
                (true, Part::Thinking(_)) | (false, Part::Text(_))
            )
        };
        if !draft.parts.last().is_some_and(matches_kind) {
            let chunk = Text::default();
            let part = if thinking {
                Part::Thinking(chunk)
            } else {
                Part::Text(chunk)
            };
            if !draft.push(part, 0) {
                return;
            }
        }
        if let Some(Part::Thinking(chunk) | Part::Text(chunk)) = draft.parts.last_mut() {
            chunk.append(text, &mut draft.bytes);
        }
    }

    pub(super) fn plan(&mut self, steps: Vec<PlanStep>) {
        if steps.iter().any(|step| !step.content.trim().is_empty()) {
            let heap = plan_heap_bytes(&steps);
            self.draft.push(Part::Plan(steps), heap);
        }
    }

    pub(super) fn tool(&mut self, id: Option<&str>, done: bool, update: impl FnOnce(&mut Call)) {
        let draft = &mut self.draft;
        let id = id.filter(|id| valid_id(id));
        if let Some(&index) = id.and_then(|id| draft.tools.get(id)) {
            if let Part::Tool(tool) = &mut draft.parts[index] {
                let old_bytes = tool.call.heap_bytes();
                // An opaque update can replace any fields. Keep the previous
                // snapshot and fragment guards if the replacement exceeds the budget.
                let mut call = tool.call.clone();
                update(&mut call);
                let bytes = draft.bytes - old_bytes + call.heap_bytes();
                if bytes <= TURN_BYTES {
                    tool.call = call;
                    tool.done |= done;
                    draft.bytes = bytes;
                }
            }
            return;
        }
        if id.is_some() && draft.tools.len() == MAX_PENDING_REQUESTS {
            return;
        }
        let mut call = Call::default();
        update(&mut call);
        let tool = Tool {
            id: id.map(str::to_owned),
            done,
            call,
        };
        let heap = size_of::<Tool>()
            + tool.call.heap_bytes()
            + tool.id.as_ref().map_or(0, String::capacity);
        let index = draft.parts.len();
        if draft.push(Part::Tool(Box::new(tool)), heap)
            && let Some(id) = id
        {
            draft.tools.insert(id.to_owned(), index);
        }
    }

    pub(super) fn emit(mut self, ui: &mut Ui) -> Result<()> {
        self.next_turn();
        if self.finished.is_empty() {
            return Ok(());
        }
        ui.emit(Event::HistoryLoaded(
            self.finished.into_iter().map(|(turn, _)| turn).collect(),
        ))
    }
}

pub(super) fn text_parts(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
        .iter()
        .filter_map(|part| {
            if let Some(text) = part.as_str() {
                return Some(text);
            }
            match part.get("type") {
                None => {}
                Some(kind)
                    if matches!(
                        kind.as_str(),
                        Some(
                            "text"
                                | "input_text"
                                | "output_text"
                                | "summary_text"
                                | "reasoning_text"
                                | "inputText"
                                | "outputText"
                                | "summaryText"
                                | "reasoningText"
                        )
                    ) => {}
                _ => return None,
            }
            part.get("text")?.as_str()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HistoryToolCall, PlanStepStatus, ToolLocation};
    use serde_json::json;

    #[test]
    fn history_chunks_preserve_boundaries_and_redact_joined_fields() -> Result<()> {
        let mut history = History::default();
        history.thinking("Initial reasoning");
        history.user_chunk("type ");
        history.user_chunk("here");
        history.thinking("Authori");
        history.thinking("zation: example-secret");
        history.text("the ");
        history.text("answer");
        history.user_chunk("api_");
        history.user_chunk("key=example-secret");
        history.text(&"界".repeat(LIMIT));
        history.text("discarded after UTF-8 truncation");

        let (_commands, _overflow, mut ui, events) = super::super::tests::ui();
        history.emit(&mut ui)?;
        assert_eq!(
            events.try_recv(),
            Ok(Event::HistoryLoaded(vec![
                HistoryTurn {
                    prompt: String::new(),
                    segments: vec![HistorySegment::Thinking("Initial reasoning".into())],
                },
                HistoryTurn {
                    prompt: "type here".into(),
                    segments: vec![
                        HistorySegment::Thinking("[REDACTED]".into()),
                        HistorySegment::Text("the answer".into()),
                    ],
                },
                HistoryTurn {
                    prompt: "[REDACTED]".into(),
                    segments: vec![HistorySegment::Text("界".repeat(LIMIT / "界".len()))],
                },
            ]))
        );
        assert!(events.is_empty());
        assert!(ui.delivery.events.is_empty());
        Ok(())
    }

    #[test]
    fn history_tool_updates_preserve_position_and_reset_at_turn_boundary() {
        let mut history = History::default();
        history.user_message_parts(["first", " message"].into_iter());
        history.tool(Some("tool"), false, |call| {
            call.status = Some("waiting".into());
            call.acp_output(&json!("Authori"));
        });
        history.text("between updates");
        history.user_message_parts(["", "steer", "ed"].into_iter());
        history.tool(Some("tool"), true, |call| {
            call.acp_output(&json!("zation: example-secret"));
            call.acp_content([&json!("more output")].into_iter());
        });
        history.tool(Some("tool"), false, |call| call.exit_code = Some(0));
        for id in [None, Some("sk-example")] {
            history.tool(id, true, |call| call.name = "detached".into());
        }
        history.next_turn();
        history.next_turn();
        history.tool(Some("tool"), true, |call| {
            call.status = Some("complete".into())
        });
        history.next_turn();

        assert_eq!(history.finished.len(), 2);
        let first = &history.finished[0].0;
        assert_eq!(first.prompt, "first message\nsteered");
        let [
            HistorySegment::Tool(call),
            HistorySegment::Text(text),
            HistorySegment::Tool(detached),
            HistorySegment::Tool(invalid),
        ] = first.segments.as_slice()
        else {
            panic!("unexpected first turn: {first:?}");
        };
        assert_eq!(call.call_id.as_deref(), Some("tool"));
        assert!(call.detail.is_empty());
        assert_eq!(call.status.as_deref(), Some("waiting"));
        assert_eq!(call.exit_code, Some(0));
        assert_eq!(call.output.as_deref(), Some("[REDACTED]\nmore output"));
        assert_eq!(text, "between updates");
        assert_eq!(detached.call_id, None);
        assert_eq!(invalid.call_id, None);

        let second = &history.finished[1].0;
        let [HistorySegment::Tool(call)] = second.segments.as_slice() else {
            panic!("unexpected second turn: {second:?}");
        };
        assert_eq!(call.call_id.as_deref(), Some("tool"));
        assert_eq!(call.output, None);
        assert_eq!(call.exit_code, None);
    }

    #[test]
    fn history_ignores_empty_plans_and_rejects_oversized_plans_atomically() -> Result<()> {
        let (_commands, _overflow, mut ui, events) = super::super::tests::ui();
        let mut history = History::default();
        history.plan(Vec::new());
        history.plan(vec![PlanStep {
            content: " \n".into(),
            status: PlanStepStatus::Pending,
        }]);
        history.plan(vec![PlanStep {
            content: String::with_capacity(TURN_BYTES + 1) + "one step",
            status: PlanStepStatus::Pending,
        }]);
        history.emit(&mut ui)?;
        assert!(events.is_empty());
        Ok(())
    }

    #[test]
    fn history_tool_id_limit_preserves_in_place_updates_at_capacity() {
        let mut history = History::default();
        for n in 0..MAX_PENDING_REQUESTS {
            history.tool(Some(&n.to_string()), false, |call| {
                call.name = "tool".into()
            });
        }
        history.tool(Some("excess"), true, |_| panic!("excess tool admitted"));
        history.tool(Some("0"), false, |call| {
            call.name = "oversized replacement".into();
            call.input = Some(String::with_capacity(TURN_BYTES));
        });
        history.tool(Some("0"), true, |call| call.exit_code = Some(42));
        history.next_turn();

        let segments = &history.finished[0].0.segments;
        assert_eq!(segments.len(), MAX_PENDING_REQUESTS);
        let HistorySegment::Tool(call) = &segments[0] else {
            panic!("first segment must be the original tool");
        };
        assert_eq!(call.call_id.as_deref(), Some("0"));
        assert_eq!(call.name, "tool");
        assert_eq!(call.input, None);
        assert_eq!(call.exit_code, Some(42));
    }

    #[test]
    fn history_evicts_old_turns_by_count_and_combined_capacity() {
        let mut history = History::default();
        for n in 0..=MAX_PENDING_REQUESTS {
            history.user_chunk(&format!("prompt {n}"));
            history.next_turn();
        }
        assert_eq!(history.finished.len(), MAX_PENDING_REQUESTS);
        assert_eq!(history.finished[0].0.prompt, "prompt 1");

        let content = "x".repeat(LIMIT);
        // A single turn can hold several large snapshots, but their sum
        // across turns will reach the finished budget before the count cap.
        for n in 0..MAX_PENDING_REQUESTS {
            history.user_chunk(&format!("large {n}"));
            history.plan(vec![
                PlanStep {
                    content: content.clone(),
                    status: PlanStepStatus::Pending,
                };
                TURN_BYTES / (2 * LIMIT)
            ]);
            for _ in 0..(TURN_BYTES / LIMIT) {
                history.tool(None, true, |call| call.input = Some(content.clone()));
            }
            assert!(history.draft.bytes <= TURN_BYTES);
            assert!(history.draft.parts.len() < TURN_BYTES / LIMIT);
            history.next_turn();
            assert!(history.finished_bytes <= FINISHED_BYTES);
        }
        assert!(history.finished.len() < MAX_PENDING_REQUESTS);
        assert_eq!(
            history.finished.back().expect("recent turn").0.prompt,
            format!("large {}", MAX_PENDING_REQUESTS - 1),
        );
    }

    #[test]
    fn history_queue_accounts_for_box_vectors_string_spare_capacity_and_paths() -> Result<()> {
        let mut turns = Vec::with_capacity(3);
        let mut segments = Vec::with_capacity(2);
        let mut locations = Vec::with_capacity(5);
        locations.push(ToolLocation {
            path: String::with_capacity(13),
            line: Some(10),
        });
        let mut plan = Vec::with_capacity(4);
        plan.push(PlanStep {
            content: String::with_capacity(29),
            status: PlanStepStatus::Completed,
        });
        segments.push(HistorySegment::Tool(Box::new(HistoryToolCall {
            call_id: Some(String::with_capacity(3)),
            name: String::with_capacity(4),
            detail: String::with_capacity(5),
            status: Some(String::with_capacity(6)),
            input: Some(String::with_capacity(7)),
            output: Some(String::with_capacity(8)),
            exit_code: Some(0),
            kind: crate::ToolKind::Execute,
            cwd: Some(String::with_capacity(9)),
            locations,
            diff: Some(String::with_capacity(10)),
        })));
        segments.push(HistorySegment::Plan(plan));
        turns.push(HistoryTurn {
            prompt: String::with_capacity(17),
            segments,
        });
        let expected = 3 * size_of::<HistoryTurn>()
            + 2 * size_of::<HistorySegment>()
            + size_of::<HistoryToolCall>()
            + 5 * size_of::<ToolLocation>()
            + 4 * size_of::<PlanStep>()
            + (3..=10).sum::<usize>()
            + 13
            + 17
            + 29;
        let event = Event::HistoryLoaded(turns);
        let mut delivery = super::super::Delivery::default();
        delivery.push(event)?;
        assert_eq!(delivery.bytes, expected);
        assert!(matches!(
            delivery.pop_front(),
            Some(Event::HistoryLoaded(_))
        ));
        assert_eq!(delivery.bytes, 0);
        Ok(())
    }

    #[test]
    fn history_text_parts_skip_nontext_blocks_even_with_a_text_field() {
        let value = json!([
            "direct",
            {"text": "untyped"},
            {"type": "input_text", "text": "input"},
            {"type": "summary_text", "text": "summary"},
            {"type": "reasoning_text", "text": "reasoning"},
            {"type": "image", "text": "ignore"},
            {"type": "future_variant", "text": "ignore"},
            {"type": "text", "text": 8},
        ]);
        assert_eq!(
            text_parts(&value).collect::<Vec<_>>(),
            ["direct", "untyped", "input", "summary", "reasoning"],
        );
        let direct = json!("single");
        let object = json!({"type": "output_text", "text": "object"});
        assert_eq!(text_parts(&direct).next(), Some("single"));
        assert_eq!(text_parts(&object).next(), Some("object"));
    }
}
