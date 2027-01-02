//! Chronological turn state and the rows projected from it.
use super::*;
use std::ops::Range;
use typeditor_ai::{
    HistorySegment, HistoryToolCall, HistoryTurn, PlanStep, ToolKind, ToolLocation,
};

pub(super) enum TurnSegment {
    Reasoning {
        text: Block,
        started_at: Instant,
        completed_at: Option<Instant>,
        expanded: bool,
    },
    ToolCall(Box<ToolStep>),
    Compaction(Compaction),
    Prose(Block),
    Plan(Vec<PlanStep>),
    Request(usize),
    Steer {
        prompt: Prompt,
        quotes: Vec<QuoteAnchor>,
        images: Vec<images::Photo>,
    },
}

pub(super) enum Compaction {
    Running(Instant),
    Completed(Option<SharedString>),
    Interrupted,
}

pub(super) struct ToolStep {
    pub(super) call_id: Option<String>,
    pub(super) expanded: bool,
    pub(super) done: bool,
    pub(super) name: SharedString,
    pub(super) detail: SharedString,
    pub(super) status: Option<SharedString>,
    pub(super) input: Option<SharedString>,
    pub(super) output: Option<SharedString>,
    pub(super) exit_code: Option<i32>,
    pub(super) kind: ToolKind,
    pub(super) cwd: Option<SharedString>,
    pub(super) locations: Vec<ToolLocation>,
    pub(super) diff: Option<SharedString>,
    pub(super) started_at: Instant,
    pub(super) completed_at: Option<Instant>,
    pub(super) output_open: bool,
}

impl ToolStep {
    fn from_snapshot(call: HistoryToolCall, done: bool, now: Instant) -> Self {
        let input = call.input.map(|input| {
            if call.kind == ToolKind::Execute {
                tools::normalize_command_input(input)
            } else {
                input
            }
        });
        Self {
            call_id: call.call_id,
            name: call.name.into(),
            detail: call.detail.into(),
            done,
            status: call.status.map(Into::into),
            input: nonempty(input).map(Into::into),
            output: nonempty(call.output).map(Into::into),
            exit_code: call.exit_code,
            kind: call.kind,
            cwd: call.cwd.map(Into::into),
            locations: call.locations,
            diff: call.diff.map(Into::into),
            started_at: now,
            completed_at: done.then_some(now),
            expanded: false,
            output_open: true,
        }
    }

    pub(super) fn has_details(&self) -> bool {
        self.input.is_some()
            || self.output.is_some()
            || self.cwd.is_some()
            || !self.locations.is_empty()
            || self.diff.is_some()
    }

    pub(super) fn failed(&self) -> bool {
        self.exit_code.is_some_and(|code| code != 0)
            || self.status.as_deref().and_then(tools::tool_status) == Some(K::AiToolFailed)
    }

    pub(super) fn summary(&self) -> SharedString {
        let line = self
            .detail
            .split(['\r', '\n', '\u{2028}', '\u{2029}'])
            .next()
            .unwrap_or_default();
        if tools::tool_status(line).is_some() {
            return SharedString::default();
        }
        if self.kind == ToolKind::Execute && line.trim_start().starts_with('{') {
            return SharedString::default();
        }
        line.to_owned().into()
    }
}

impl Message {
    pub(super) fn from_history(turn: HistoryTurn, now: Instant) -> Self {
        let mut message = Self {
            prompt: Prompt::new(vec![prompt::MessageNode::Text(turn.prompt)]),
            segments: Vec::with_capacity(turn.segments.len()),
            ..Default::default()
        };
        for part in turn.segments {
            let segment = match part {
                HistorySegment::Thinking(tail) => TurnSegment::Reasoning {
                    text: Block {
                        tail: tail.into(),
                        ..Default::default()
                    },
                    started_at: now,
                    completed_at: None,
                    expanded: false,
                },
                HistorySegment::Tool(call) => {
                    TurnSegment::ToolCall(Box::new(ToolStep::from_snapshot(*call, true, now)))
                }
                HistorySegment::Plan(steps) => TurnSegment::Plan(steps),
                HistorySegment::Text(tail) => {
                    message.text.tail.push_str(&tail);
                    TurnSegment::Prose(Block {
                        tail: tail.into(),
                        ..Default::default()
                    })
                }
            };
            message.push_segment(segment, now);
        }
        message.settle(now);
        // The peer supplies neither an elapsed duration nor a wall-clock timestamp.
        message.completed = Some((Duration::ZERO, SharedString::default()));
        message
    }
}

impl<R> Message<R> {
    pub(super) fn observe(&mut self, event: SessionEvent, now: Instant) {
        if self.completed.is_some() {
            return;
        }

        use SessionEvent as Ev;
        match event {
            Ev::ThinkingDelta(chunk) if !chunk.is_empty() => {
                if let Some(TurnSegment::Reasoning {
                    text,
                    completed_at: None,
                    ..
                }) = self.segments.last_mut()
                {
                    text.tail.push_str(&chunk);
                } else {
                    self.push_segment(
                        TurnSegment::Reasoning {
                            text: Block {
                                tail: chunk.into(),
                                ..Default::default()
                            },
                            started_at: now,
                            completed_at: None,
                            expanded: true,
                        },
                        now,
                    );
                }
            }
            Ev::ThinkingCompleted => self.end_reasoning(now),
            Ev::Compaction {
                in_progress,
                summary,
            } => {
                // The item and thread notifications can describe the same
                // compaction. Keep the first row in place even if other
                // content arrives before either completion.
                let last = self.segments.len().saturating_sub(1);
                let previous =
                    self.segments
                        .iter_mut()
                        .enumerate()
                        .rev()
                        .find_map(|(index, segment)| match segment {
                            TurnSegment::Compaction(state) => Some((index, state)),
                            _ => None,
                        });
                let summary = summary
                    .filter(|text| !text.trim().is_empty())
                    .map(Into::into);
                match (previous, in_progress) {
                    (None, true) => {
                        self.push_segment(TurnSegment::Compaction(Compaction::Running(now)), now)
                    }
                    (None, false) => self
                        .push_segment(TurnSegment::Compaction(Compaction::Completed(summary)), now),
                    (Some((index, Compaction::Completed(_) | Compaction::Interrupted)), true)
                        if index < last =>
                    {
                        self.push_segment(TurnSegment::Compaction(Compaction::Running(now)), now);
                    }
                    (Some((_, state @ Compaction::Running(_))), false) => {
                        *state = Compaction::Completed(summary);
                    }
                    (Some((_, Compaction::Completed(current))), false) if current.is_none() => {
                        *current = summary;
                    }
                    _ => {}
                }
            }
            Ev::CompactionInterrupted => {
                if let Some(TurnSegment::Compaction(state @ Compaction::Running(_))) = self
                    .segments
                    .iter_mut()
                    .rev()
                    .find(|segment| matches!(segment, TurnSegment::Compaction(_)))
                {
                    *state = Compaction::Interrupted;
                }
            }
            Ev::TextDelta(chunk) if !chunk.is_empty() => {
                self.text.tail.push_str(&chunk);
                if let Some(TurnSegment::Prose(text)) = self.segments.last_mut() {
                    text.tail.push_str(&chunk);
                } else {
                    for segment in self.segments.iter_mut().rev() {
                        match segment {
                            TurnSegment::Reasoning { expanded, .. } => *expanded = false,
                            TurnSegment::Prose(_) => break,
                            _ => {}
                        }
                    }
                    self.push_segment(
                        TurnSegment::Prose(Block {
                            tail: chunk.into(),
                            ..Default::default()
                        }),
                        now,
                    );
                }
            }
            Ev::PlanUpdated(steps) => {
                // Keep the first visible snapshot's index when replacing it.
                // A cleared snapshot stays hidden so later row IDs stay stable.
                if let Some(TurnSegment::Plan(plan)) =
                    self.segments.iter_mut().rev().find(
                        |segment| matches!(segment, TurnSegment::Plan(plan) if !plan.is_empty()),
                    )
                {
                    *plan = steps;
                } else if let Some(TurnSegment::Plan(plan)) = self.segments.last_mut() {
                    *plan = steps;
                } else if !steps.is_empty() {
                    self.push_segment(TurnSegment::Plan(steps), now);
                }
            }
            Ev::ToolActivity {
                call_id,
                name,
                detail,
                done,
                status,
                input,
                output,
                exit_code,
                kind,
                cwd,
                locations,
                diff,
            } => {
                let mut step = ToolStep::from_snapshot(
                    HistoryToolCall {
                        call_id,
                        name,
                        detail,
                        status,
                        input: nonempty(input),
                        output: nonempty(output),
                        exit_code,
                        kind,
                        cwd: nonempty(cwd),
                        locations,
                        diff: nonempty(diff),
                    },
                    done,
                    now,
                );
                let existing = step
                    .call_id
                    .as_ref()
                    .and_then(|id| self.tool_indices.get(id));
                if let Some(&index) = existing {
                    let TurnSegment::ToolCall(prior) = &mut self.segments[index] else {
                        unreachable!("tool index must identify a tool call");
                    };
                    // The peer replaces the payload. The row owns its timestamps
                    // and disclosure, including when a snapshot has no payload.
                    step.started_at = prior.started_at;
                    step.completed_at = prior.completed_at.or(step.completed_at);
                    step.done |= prior.done;
                    step.expanded = prior.expanded;
                    step.output_open = prior.output_open;
                    **prior = step;
                    self.end_reasoning(now);
                } else {
                    if let Some(id) = &step.call_id {
                        self.tool_indices.insert(id.clone(), self.segments.len());
                    }
                    self.push_segment(TurnSegment::ToolCall(Box::new(step)), now);
                }
            }
            _ => {}
        }
    }

    pub(super) fn push_segment(&mut self, segment: TurnSegment, now: Instant) {
        if self.completed.is_some() {
            return;
        }
        self.end_reasoning(now);
        if let Some(TurnSegment::Prose(text)) = self.segments.last_mut() {
            text.finish();
        }
        self.segments.push(segment);
    }

    fn end_reasoning(&mut self, now: Instant) {
        if let Some(TurnSegment::Reasoning {
            text, completed_at, ..
        }) = self.segments.last_mut()
            && completed_at.is_none()
        {
            text.finish();
            *completed_at = Some(now);
        }
    }

    pub(super) fn settle(&mut self, now: Instant) {
        self.text.finish();
        self.end_reasoning(now);
        self.tool_indices = Default::default();
        let mut first_prose = None;
        let mut multiple_prose = false;
        for segment in &mut self.segments {
            match segment {
                TurnSegment::ToolCall(step) => {
                    step.completed_at.get_or_insert(now);
                }
                TurnSegment::Compaction(state @ Compaction::Running(_)) => {
                    *state = Compaction::Interrupted;
                }
                TurnSegment::Prose(text) => {
                    if first_prose.is_none() {
                        first_prose = Some(text);
                    } else {
                        multiple_prose = true;
                        text.finish();
                    }
                }
                _ => {}
            }
        }
        if let Some(text) = first_prose.filter(|_| !multiple_prose) {
            text.adopt_frozen(self.text.frozen.clone());
        }
    }

    pub(super) fn retire_tools(&mut self) {
        for segment in &mut self.segments {
            if let TurnSegment::ToolCall(step) = segment {
                step.input = None;
                step.output = None;
                step.cwd = None;
                step.locations = Vec::new();
                step.diff = None;
                step.expanded = false;
                step.output_open = false;
                // Keep the compact header within the original byte budget.
                const DETAIL_BYTES: usize = 256;
                if step.detail.len() > DETAIL_BYTES {
                    step.detail = format!(
                        "{}…",
                        &step.detail[..step.detail.floor_char_boundary(DETAIL_BYTES)]
                    )
                    .into();
                }
            }
        }
    }
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Row {
    Segment(usize),
    Work {
        range: Range<usize>,
        elapsed: Duration,
    },
}

fn work_times(segment: &TurnSegment) -> Option<(Instant, Instant)> {
    let (start, end) = match segment {
        TurnSegment::Reasoning {
            started_at,
            completed_at,
            ..
        } => (*started_at, *completed_at),
        TurnSegment::ToolCall(step) => (step.started_at, step.completed_at),
        _ => return None,
    };
    Some((start, end.unwrap_or(start)))
}

pub(super) fn rows(segments: &[TurnSegment], settled: bool) -> impl Iterator<Item = Row> {
    let last_prose = segments
        .iter()
        .rposition(|segment| matches!(segment, TurnSegment::Prose(_)));
    let mut index = 0;
    std::iter::from_fn(move || {
        while let Some(segment) = segments.get(index) {
            let first = index;
            index += 1;
            if matches!(segment, TurnSegment::Plan(plan) if plan.is_empty())
                || matches!(segment, TurnSegment::Compaction(Compaction::Interrupted))
            {
                continue;
            }
            if (settled || last_prose.is_some_and(|prose| first < prose))
                && let Some((mut start, mut end)) = work_times(segment)
            {
                // Measure one wall-clock span across phases, including parallel calls.
                while let Some((next_start, next_end)) = segments.get(index).and_then(work_times) {
                    start = start.min(next_start);
                    end = end.max(next_end);
                    index += 1;
                }
                return Some(Row::Work {
                    range: first..index,
                    elapsed: end.saturating_duration_since(start),
                });
            }
            return Some(Row::Segment(first));
        }
        None
    })
}

pub(super) fn duration(tr: &dyn Translator, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds >= 60 {
        tr.text(K::ChatMinutesSeconds)
            .replace("{minutes}", &(seconds / 60).to_string())
            .replace("{seconds}", &(seconds % 60).to_string())
    } else {
        tr.text(K::ChatSeconds)
            .replace("{seconds}", &seconds.to_string())
    }
}

pub(super) fn work_label(tr: &dyn Translator, elapsed: Duration, count: usize) -> String {
    let worked = tr
        .text(K::ChatWorked)
        .replace("{duration}", &duration(tr, elapsed));
    let key = if count == 1 {
        K::ChatStep
    } else {
        K::ChatSteps
    };
    let steps = tr.text(key).replace("{count}", &count.to_string());
    format!("{worked} · {steps}")
}

pub(super) fn work_detail(tr: &dyn Translator, segments: &[TurnSegment]) -> String {
    let (mut calls, mut events) = (0, 0);
    for segment in segments {
        if let TurnSegment::ToolCall(step) = segment {
            if step.call_id.is_some() {
                calls += 1;
            } else {
                events += 1;
            }
        }
    }
    let mut parts = Vec::new();
    for (count, singular, plural) in [
        (calls, K::ChatToolCall, K::ChatToolCalls),
        (events, K::ChatEvent, K::ChatEvents),
    ] {
        if count > 0 {
            let key = if count == 1 { singular } else { plural };
            parts.push(tr.text(key).replace("{count}", &count.to_string()));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionEvent as Ev;
    use typeditor_ai::PlanStepStatus;

    #[::core::prelude::v1::test]
    fn duplicate_compaction_completion_keeps_the_original_utf8_timeline_seam() {
        let now = Instant::now();
        let mut message = Message::<()>::default();
        for event in [
            Ev::ThinkingDelta("检查".into()),
            Ev::Compaction {
                in_progress: false,
                summary: None,
            },
            Ev::Compaction {
                in_progress: true,
                summary: None,
            },
            Ev::TextDelta("回复 🌱".into()),
            Ev::Compaction {
                in_progress: false,
                summary: Some("保留关键约束 📝".into()),
            },
            Ev::Compaction {
                in_progress: false,
                summary: Some(" ".into()),
            },
        ] {
            message.observe(event, now);
        }
        message.settle(now);
        assert!(matches!(
            message.segments.as_slice(),
            [
                TurnSegment::Reasoning { completed_at: Some(_), .. },
                TurnSegment::Compaction(Compaction::Completed(Some(summary))),
                TurnSegment::Prose(text)
            ] if summary.as_ref() == "保留关键约束 📝" && text.display().as_ref() == "回复 🌱"
        ));
        assert!(matches!(
            rows(&message.segments, true).collect::<Vec<_>>().as_slice(),
            [Row::Work { range, .. }, Row::Segment(1), Row::Segment(2)] if *range == (0..1)
        ));
    }

    #[::core::prelude::v1::test]
    fn subsequent_compaction_is_independent_and_unconfirmed_end_hides_it() {
        let now = Instant::now();
        let mut message = Message::<()>::default();
        for event in [
            Ev::Compaction {
                in_progress: true,
                summary: None,
            },
            Ev::Compaction {
                in_progress: false,
                summary: None,
            },
            Ev::TextDelta("回复".into()),
            Ev::Compaction {
                in_progress: true,
                summary: None,
            },
        ] {
            message.observe(event, now);
        }
        assert!(matches!(
            message.segments.last(),
            Some(TurnSegment::Compaction(Compaction::Running(_)))
        ));
        assert_eq!(rows(&message.segments, false).count(), 3);
        message.settle(now);
        assert!(matches!(
            message.segments.last(),
            Some(TurnSegment::Compaction(Compaction::Interrupted))
        ));
        assert_eq!(
            rows(&message.segments, true).collect::<Vec<_>>(),
            [Row::Segment(0), Row::Segment(1)]
        );
    }

    fn read(id: Option<&str>, done: bool) -> Ev {
        Ev::ToolActivity {
            call_id: id.map(str::to_owned),
            name: "read".into(),
            detail: String::new(),
            done,
            status: Some(if done { "completed" } else { "running" }.into()),
            input: Some("main.typ".into()),
            output: done.then(|| "hello".into()),
            exit_code: done.then_some(0),
            kind: ToolKind::Read,
            cwd: Some("project".into()),
            locations: vec![ToolLocation {
                path: "main.typ".into(),
                line: Some(1),
            }],
            diff: None,
        }
    }

    fn plan(content: &str, status: PlanStepStatus) -> Vec<PlanStep> {
        vec![PlanStep {
            content: content.into(),
            status,
        }]
    }

    #[::core::prelude::v1::test]
    fn interleaving_keeps_phase_boundaries_and_original_positions() {
        let start = Instant::now();
        let at = |n| start + Duration::from_secs(n);
        let mut message = Message::<()>::default();
        message.observe(Ev::ThinkingCompleted, at(0));
        message.observe(Ev::ThinkingDelta(String::new()), at(0));
        message.observe(Ev::TextDelta(String::new()), at(0));
        message.observe(Ev::PlanUpdated(Vec::new()), at(0));
        assert!(message.segments.is_empty());

        message.observe(Ev::ThinkingDelta("first".into()), at(1));
        message.observe(Ev::ThinkingDelta(" phase".into()), at(2));
        message.observe(Ev::ThinkingCompleted, at(3));
        message.observe(Ev::ThinkingCompleted, at(4));
        message.observe(Ev::ThinkingDelta("second".into()), at(5));
        message.observe(read(Some("a"), false), at(8));
        message.push_segment(TurnSegment::Request(0), at(9));
        message.observe(Ev::TextDelta("first".into()), at(10));
        message.observe(read(Some("a"), true), at(11));
        message.observe(Ev::TextDelta(" answer".into()), at(12));
        message.observe(Ev::ThinkingDelta("third".into()), at(15));
        message.push_segment(
            TurnSegment::Steer {
                prompt: Prompt::default(),
                quotes: Vec::new(),
                images: Vec::new(),
            },
            at(16),
        );
        message.observe(Ev::ThinkingDelta("fourth".into()), at(20));
        message.observe(Ev::TextDelta(" second answer".into()), at(21));

        assert_eq!(message.segments.len(), 9);
        for (i, content, starts, ends) in [
            (0, "first phase", 1, 3),
            (1, "second", 5, 8),
            (5, "third", 15, 16),
            (7, "fourth", 20, 21),
        ] {
            assert!(matches!(
                &message.segments[i],
                TurnSegment::Reasoning {text, started_at, completed_at: Some(end), expanded: false}
                    if text.display().as_ref() == content && *started_at == at(starts) && *end == at(ends)
            ));
        }
        assert!(matches!(&message.segments[3], TurnSegment::Request(0)));
        assert!(matches!(&message.segments[6], TurnSegment::Steer { .. }));
        assert!(matches!(
            &message.segments[4],
            TurnSegment::Prose(text) if text.display().as_ref() == "first answer" && text.tail.is_empty()
        ));
        message.settle(at(50));
        message.settle(at(100));
        assert_eq!(
            message.text.display().as_ref(),
            "first answer second answer"
        );
        assert!(message.text.tail.is_empty());
        assert_eq!(
            rows(&message.segments, true).collect::<Vec<_>>(),
            [
                Row::Work {
                    range: 0..3,
                    elapsed: Duration::from_secs(10)
                },
                Row::Segment(3),
                Row::Segment(4),
                Row::Work {
                    range: 5..6,
                    elapsed: Duration::from_secs(1)
                },
                Row::Segment(6),
                Row::Work {
                    range: 7..8,
                    elapsed: Duration::from_secs(1)
                },
                Row::Segment(8),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn parallel_tools_keep_order_disclosure_and_the_first_completion_time() {
        let start = Instant::now();
        let at = |n| start + Duration::from_secs(n);
        let mut message = Message::<()>::default();
        let en = I18nBundle::builtin(Locale::EnUs);
        message.observe(read(Some("a"), false), at(0));
        assert_eq!(work_detail(&en, &message.segments), "1 tool call");
        if let TurnSegment::ToolCall(step) = &mut message.segments[0] {
            assert!(step.output_open);
            step.expanded = true;
            step.output_open = false;
        }
        message.observe(read(Some("b"), false), at(1));
        let mut empty = read(Some("a"), false);
        if let Ev::ToolActivity {
            input,
            output,
            cwd,
            locations,
            ..
        } = &mut empty
        {
            *input = Some(String::new());
            *output = Some(String::new());
            *cwd = None;
            locations.clear();
        }
        message.observe(empty, at(2));
        assert!(
            matches!(&message.segments[0], TurnSegment::ToolCall(step) if
                !step.has_details() && step.expanded && !step.output_open
            )
        );
        message.observe(read(Some("a"), true), at(3));
        message.observe(read(Some("b"), true), at(5));
        message.observe(read(Some("a"), true), at(6));
        let TurnSegment::ToolCall(step) = &message.segments[0] else {
            panic!("missing first tool call");
        };
        assert_eq!(step.call_id.as_deref(), Some("a"));
        assert!(step.done && step.expanded && !step.output_open);
        assert_eq!(step.started_at, at(0));
        assert_eq!(step.completed_at, Some(at(3)));
        assert!(step.summary().is_empty());
        assert_eq!(
            step.status.as_deref().and_then(tools::tool_status),
            Some(K::AiToolCompleted)
        );
        assert_eq!(step.input.as_deref(), Some("main.typ"));
        assert_eq!(step.output.as_deref(), Some("hello"));
        assert_eq!(work_detail(&en, &message.segments), "2 tool calls");
        assert_eq!(
            rows(&message.segments, false).collect::<Vec<_>>(),
            [Row::Segment(0), Row::Segment(1)]
        );
        message.observe(Ev::TextDelta("answer".into()), at(7));
        assert_eq!(
            rows(&message.segments, false).collect::<Vec<_>>(),
            [
                Row::Work {
                    range: 0..2,
                    elapsed: Duration::from_secs(5)
                },
                Row::Segment(2)
            ]
        );

        message.observe(read(None, false), at(8));
        assert_eq!(work_detail(&en, &message.segments[3..]), "1 event");
        message.observe(read(None, true), at(9));
        assert_eq!(work_detail(&en, &message.segments[3..]), "2 events");
        message.settle(at(12));
        assert!(
            matches!(&message.segments[3], TurnSegment::ToolCall(step) if
                !step.done && step.completed_at == Some(at(12))
            )
        );
        assert_eq!(
            rows(&message.segments, true).last(),
            Some(Row::Work {
                range: 3..5,
                elapsed: Duration::from_secs(4)
            })
        );
        let overrides = I18nBundle::with_overrides(
            Locale::EnUs,
            r#"{"ChatToolCalls":"Calls: {count}","ChatEvents":"Events: {count}"}"#,
        )
        .unwrap();
        assert_eq!(
            work_detail(&overrides, &message.segments),
            "Calls: 2 · Events: 2"
        );
    }

    #[::core::prelude::v1::test]
    fn tool_index_replaces_both_ends_of_a_large_turn_and_is_released_on_settle() {
        const CALLS: usize = 1024;
        let start = Instant::now();
        let done = start + Duration::from_secs(1);
        let mut message = Message::<()>::default();
        for i in 0..CALLS {
            message.observe(read(Some(&i.to_string()), false), start);
        }
        for i in [CALLS - 1, 0] {
            let id = i.to_string();
            message.observe(read(Some(&id), true), done);
            assert_eq!(message.tool_indices.get(&id), Some(&i));
            assert!(
                matches!(&message.segments[i], TurnSegment::ToolCall(step) if
                    step.call_id.as_deref() == Some(id.as_str())
                        && step.started_at == start && step.completed_at == Some(done) && step.done
                )
            );
        }
        assert_eq!(message.segments.len(), CALLS);
        assert_eq!(message.tool_indices.len(), CALLS);
        assert!(
            matches!(&message.segments[1], TurnSegment::ToolCall(step) if
                !step.done && step.completed_at.is_none()
            )
        );
        message.settle(done);
        assert_eq!(message.tool_indices.capacity(), 0);
    }

    #[::core::prelude::v1::test]
    fn settled_single_prose_shares_the_aggregate_buffer() {
        let now = Instant::now();
        let mut message = Message::<()>::default();
        // SharedString stores short strings inline, so exercise a heap-backed answer.
        let introduction =
            "Keep the heading and the first paragraph together by wrapping them in a block.\n\n";
        let example = "```typst\n#block(breakable: false)[\n  == Project notes\n  This paragraph stays with the heading.\n]\n```";
        let expected = format!("{introduction}{example}");
        message.observe(Ev::TextDelta(introduction.into()), now);
        message.observe(Ev::TextDelta(example.into()), now);
        message.observe(read(Some("a"), true), now);
        message.settle(now);
        let settled_buffer = message.text.frozen.as_bytes().as_ptr();
        message.settle(now);
        let TurnSegment::Prose(text) = &message.segments[0] else {
            panic!("missing prose");
        };
        assert_eq!(message.text.frozen.as_ref(), expected.as_str());
        assert_eq!(text.frozen.as_ref(), expected.as_str());
        assert_eq!(message.text.frozen.as_bytes().as_ptr(), settled_buffer);
        assert_eq!(text.frozen.as_bytes().as_ptr(), settled_buffer);
        assert_eq!(text.tail.capacity(), 0);
    }

    #[::core::prelude::v1::test]
    fn plan_updates_and_clears_without_renumbering_requests() {
        let now = Instant::now();
        let mut message = Message::<()>::default();
        message.observe(Ev::PlanUpdated(plan("read", PlanStepStatus::Pending)), now);
        message.push_segment(TurnSegment::Request(0), now);
        message.observe(
            Ev::PlanUpdated(plan("read", PlanStepStatus::Completed)),
            now,
        );
        assert!(matches!(&message.segments[0], TurnSegment::Plan(steps) if
            steps == &plan("read", PlanStepStatus::Completed)
        ));
        message.observe(Ev::PlanUpdated(Vec::new()), now);
        assert_eq!(
            rows(&message.segments, false).collect::<Vec<_>>(),
            [Row::Segment(1)]
        );
        message.observe(
            Ev::PlanUpdated(plan("check", PlanStepStatus::InProgress)),
            now,
        );
        assert_eq!(
            rows(&message.segments, false).collect::<Vec<_>>(),
            [Row::Segment(1), Row::Segment(2)]
        );
    }

    #[::core::prelude::v1::test]
    fn retiring_tools_drops_payloads_and_preserves_utf8_and_timing() {
        let now = Instant::now();
        let mut message = Message::<()>::default();
        let mut event = read(Some("a"), true);
        if let Ev::ToolActivity {
            detail,
            diff,
            exit_code,
            ..
        } = &mut event
        {
            *detail = "文".repeat(100);
            *diff = Some("+example".into());
            *exit_code = Some(17);
        }
        message.observe(event, now);
        message.retire_tools();
        message.retire_tools();
        let TurnSegment::ToolCall(step) = &message.segments[0] else {
            panic!("missing tool call");
        };
        assert!(!step.has_details() && !step.expanded && !step.output_open);
        assert!(step.failed());
        assert_eq!(step.summary().as_ref(), format!("{}…", "文".repeat(85)));
        assert_eq!(step.completed_at, Some(now));
        assert_eq!(step.call_id.as_deref(), Some("a"));
    }

    #[::core::prelude::v1::test]
    fn duration_and_work_labels_use_translated_templates() {
        let en = I18nBundle::builtin(Locale::EnUs);
        assert_eq!(duration(&en, Duration::from_secs(59)), "59s");
        assert_eq!(
            work_label(&en, Duration::from_secs(1), 1),
            "Worked for 1s · 1 step"
        );
        let overrides = I18nBundle::with_overrides(
            Locale::EnUs,
            r#"{"ChatWorked":"Work took {duration}","ChatMinutesSeconds":"{seconds} sec, {minutes} min","ChatStep":"Step: {count}","ChatSteps":"Steps: {count}"}"#,
        )
        .unwrap();
        assert_eq!(
            work_label(&overrides, Duration::from_secs(67), 1),
            "Work took 7 sec, 1 min · Step: 1"
        );
        assert_eq!(
            work_label(&overrides, Duration::from_secs(67), 3),
            "Work took 7 sec, 1 min · Steps: 3"
        );
    }
}
