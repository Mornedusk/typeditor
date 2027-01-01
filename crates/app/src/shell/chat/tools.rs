use super::*;
use gpui_component::{Icon, Sizable, spinner::Spinner};
use typeditor_ai::{PlanStep, PlanStepStatus, ToolKind, ToolLocation};

// The adapter uses a 16 KiB budget for tool snippets and locations. Apply the
// same aggregate budget to plan rows, counting their metadata as well as text.
const DISPLAY_BYTES: usize = 16 * 1024;
const DETAILS_HEIGHT: f32 = 180.;
const ROW_HEIGHT: f32 = 26.;

impl Workbench {
    pub(super) fn tool_card(
        &self,
        turn: usize,
        index: usize,
        step: &ToolStep,
        running: bool,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let mode = self.theme.mode();
        let ui = self.ui();
        let palette = mode.surfaces();
        let kind_icon = match step.kind {
            ToolKind::Read => "document",
            ToolKind::Edit => "diff",
            ToolKind::Execute => "command",
            ToolKind::Search => "search",
            ToolKind::Mcp => "packages",
            ToolKind::Web => "external",
            ToolKind::Agent => "agent",
            ToolKind::Image => "image",
            ToolKind::Other => "more-horizontal",
        };
        let failed = step.failed();
        let active = running && !step.done && !failed && step.status.as_deref() != Some("pending");
        let (glyph, ink) = if failed {
            ("error", palette.crimson)
        } else if step.done {
            ("check", palette.emerald)
        } else if active {
            ("clock", palette.blue)
        } else {
            ("clock", palette.neutral)
        };
        let state = if active && !self.settings.reduce {
            Spinner::new()
                .icon(Icon::default().path("icons/spinner.svg"))
                .with_size(px(14.))
                .color(rgb(ink).into())
                .into_any_element()
        } else {
            chrome::icon(glyph, 14., ink).into_any_element()
        };
        let elapsed = step
            .completed_at
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(step.started_at);
        let duration = timeline::duration(&self.tr, elapsed);
        let summary = step.summary();
        let mut heading = step.name.to_string();
        if !summary.is_empty() {
            heading.push_str(" · ");
            heading.push_str(&summary);
        }
        if let Some(status) = &step.status
            && status != &summary
        {
            heading.push_str(" · ");
            heading.push_str(status);
        }
        let header = row()
            .id(("tool-header", index))
            .debug_selector(move || format!("tool-header-{turn}-{index}"))
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px(px(6.))
            .gap(px(6.))
            .rounded(px(5.))
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(rgb(ui.text_secondary))
            .aria_label(heading.clone())
            .tooltip(move |w, cx| Tooltip::new(heading.clone()).build(w, cx))
            .child(chrome::icon(kind_icon, 14., ui.text_secondary).flex_shrink_0())
            .child(
                div()
                    .max_w(relative(0.42))
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(ui.text_primary))
                    .child(step.name.clone()),
            )
            .child(div().min_w_0().flex_1().truncate().child(summary))
            .child(div().size(px(14.)).flex_shrink_0().child(state))
            .child(div().flex_shrink_0().text_size(px(11.)).child(duration))
            .when_some(step.exit_code, |d, code| {
                d.child(
                    div()
                        .debug_selector(move || format!("tool-exit-{turn}-{index}-{code}"))
                        .rounded(px(4.))
                        .flex_shrink_0()
                        .px(px(4.))
                        .text_size(px(11.5))
                        .bg(rgb(ui.bg_canvas))
                        .text_color(rgb(ink))
                        .child(
                            self.tr
                                .text(K::ChatToolExit)
                                .replace("{code}", &code.to_string()),
                        ),
                )
            })
            .when(step.has_details(), |d| {
                keyboard_focus(d, mode)
                    .tab_index(0)
                    .role(Role::Button)
                    .aria_expanded(step.expanded)
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(ui.bg_editor)))
                    .child(
                        chrome::icon(disclosure_icon(step.expanded), 14., palette.neutral)
                            .flex_shrink_0(),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(step) = s.chat_tool_mut(turn, index)
                            && step.has_details()
                        {
                            step.expanded = !step.expanded;
                            s.notify_assistant(cx);
                        }
                    }))
            });
        col()
            .id(SharedString::from(format!("tool-{turn}-{index}")))
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .rounded(px(6.))
            .bg(rgb(ui.bg_elevated))
            .child(header)
            .when(step.expanded, |card| {
                card.child(self.tool_details(turn, index, step, cx))
            })
    }

    fn chat_tool_mut(&mut self, turn: usize, index: usize) -> Option<&mut ToolStep> {
        match self
            .assistant
            .chat
            .messages
            .get_mut(turn)?
            .segments
            .get_mut(index)?
        {
            TurnSegment::ToolCall(step) => Some(step),
            _ => None,
        }
    }

    fn tool_details(
        &self,
        turn: usize,
        index: usize,
        step: &ToolStep,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let mode = self.theme.mode();
        let ui = self.ui();
        let execute = step.kind == ToolKind::Execute;
        col()
            .id("tool-details")
            .debug_selector(move || format!("tool-details-{turn}-{index}"))
            .overflow_y_scroll()
            .max_h(px(DETAILS_HEIGHT))
            .min_w_0()
            .p(px(8.))
            .gap(px(8.))
            .rounded(px(6.))
            .text_size(px(12.))
            .line_height(px(18.))
            .bg(rgb(ui.bg_canvas))
            .text_color(rgb(ui.text_primary))
            .when_some(step.cwd.clone(), |details, cwd| {
                details.child(
                    row()
                        .debug_selector(move || format!("tool-cwd-{turn}-{index}"))
                        .h(px(20.))
                        .max_w_full()
                        .flex_shrink_0()
                        .self_start()
                        .gap(px(4.))
                        .px(px(4.))
                        .rounded(px(4.))
                        .bg(rgb(ui.bg_elevated))
                        .text_color(rgb(ui.text_secondary))
                        .child(chrome::icon("folder", 12., ui.text_secondary).flex_shrink_0())
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family("monospace")
                                .child(cwd),
                        ),
                )
            })
            .when_some(step.input.as_ref(), |details, input| {
                let copy = self.chat_copy(format!("tool-copy-input-{turn}-{index}"), input.clone());
                let body = if execute {
                    row()
                        .items_start()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(rgb(ui.text_secondary))
                                .child("$"),
                        )
                        .child(div().min_w_0().flex_1().child(input.clone()))
                } else {
                    div().child(input.clone())
                };
                details.child(
                    col()
                        .flex_shrink_0()
                        .min_w_0()
                        .child(
                            row()
                                .h(px(24.))
                                .text_color(rgb(ui.text_secondary))
                                .child(self.t(K::ChatInput))
                                .child(spacer())
                                .child(copy),
                        )
                        .child(body.font_family("monospace")),
                )
            })
            .when_some(step.output.clone(), |details, output| {
                let label = self.t(K::ChatOutput);
                let heading = row()
                    .h(px(24.))
                    .gap(px(4.))
                    .text_color(rgb(ui.text_secondary))
                    .when(execute, |heading| {
                        heading.child(
                            keyboard_focus(row().id("tool-output-toggle"), mode)
                                .debug_selector(move || {
                                    format!("tool-output-toggle-{turn}-{index}")
                                })
                                .h_full()
                                .px(px(4.))
                                .gap(px(4.))
                                .rounded(px(4.))
                                .tab_index(0)
                                .role(Role::Button)
                                .aria_expanded(step.output_open)
                                .cursor_pointer()
                                .hover(move |d| d.bg(rgb(ui.bg_editor)))
                                .child(chrome::icon(
                                    disclosure_icon(step.output_open),
                                    12.,
                                    ui.text_secondary,
                                ))
                                .child(label.clone())
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(step) = s.chat_tool_mut(turn, index) {
                                        step.output_open = !step.output_open;
                                        s.notify_assistant(cx);
                                    }
                                })),
                        )
                    })
                    .when(!execute, |heading| heading.child(label))
                    .child(spacer())
                    .child(
                        self.chat_copy(format!("tool-copy-output-{turn}-{index}"), output.clone()),
                    );
                details.child(
                    col()
                        .flex_shrink_0()
                        .min_w_0()
                        .child(heading)
                        .when(!execute || step.output_open, |section| {
                            section.child(div().font_family("monospace").child(output))
                        }),
                )
            })
            .children(
                step.locations
                    .iter()
                    .enumerate()
                    .map(|(j, loc)| self.tool_location(turn, index, j, loc, cx)),
            )
            .when_some(
                step.diff.as_ref().filter(|_| step.kind == ToolKind::Edit),
                |details, diff| {
                    let palette = mode.surfaces();
                    details.child(
                        div()
                            .debug_selector(move || format!("tool-diff-{turn}-{index}"))
                            .flex_shrink_0()
                            .font_family("monospace")
                            .child(tool_diff(diff, palette.emerald, palette.crimson)),
                    )
                },
            )
    }

    fn tool_location(
        &self,
        turn: usize,
        index: usize,
        j: usize,
        location: &ToolLocation,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let mode = self.theme.mode();
        let ui = self.ui();
        let ink = mode.surfaces().blue;
        let raw_path = PathBuf::from(&location.path);
        let line = location
            .line
            .and_then(|n| n.checked_sub(1))
            .map(|n| n as usize);
        let label = if let Some(line) = line {
            format!("{}:{}", location.path, line + 1)
        } else {
            location.path.clone()
        };
        keyboard_focus(row().id(("tool-location", j)), mode)
            .debug_selector(move || format!("tool-location-{turn}-{index}-{j}"))
            .h(px(ROW_HEIGHT))
            .min_w_0()
            .flex_shrink_0()
            .gap(px(4.))
            .px(px(4.))
            .rounded(px(4.))
            .tab_index(0)
            .role(Role::Link)
            .cursor_pointer()
            .text_color(rgb(ink))
            .hover(move |d| d.bg(rgb(ui.bg_editor)))
            .tooltip({
                let label = label.clone();
                move |w, cx| Tooltip::new(label.clone()).build(w, cx)
            })
            .child(chrome::icon("link", 12., ink).flex_shrink_0())
            .child(div().min_w_0().truncate().child(label))
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                let Some(root) = s.assistant.origin.clone() else {
                    return;
                };
                let path = raw_path.clone();
                let lines = line.map(|n| (n, n));
                work(
                    w,
                    cx,
                    move || {
                        let target = canonical_tool_target(&root, &path);
                        (root, target)
                    },
                    move |s, (root, target), w, cx| {
                        if s.assistant.origin.as_ref() == Some(&root)
                            && s.session.project.as_ref().is_some_and(|p| p.root() == root)
                        {
                            match target {
                                Ok(path) => s.navigate_target(path, None, lines, w, cx),
                                Err(error) => s.notify_error(K::OpenFailed, error, cx),
                            }
                        }
                    },
                );
            }))
    }

    pub(super) fn plan_card(&self, turn: usize, index: usize, steps: &[PlanStep]) -> Div {
        let mode = self.theme.mode();
        let ui = self.ui();
        let palette = mode.surfaces();
        let mut remaining = DISPLAY_BYTES;
        let mut rows = col()
            .id(SharedString::from(format!("plan-rows-{turn}-{index}")))
            .overflow_y_scroll()
            .max_h(px(DETAILS_HEIGHT))
            .text_color(rgb(ui.text_primary));
        for step in steps {
            let Some(text_budget) = remaining.checked_sub(size_of::<PlanStep>()) else {
                rows = rows.child(div().px(px(6.)).child("…"));
                break;
            };
            let end = step
                .content
                .floor_char_boundary(text_budget.min(step.content.len()));
            remaining = text_budget - end;
            let (icon, ink, status) = match step.status {
                PlanStepStatus::Pending => ("radio", palette.neutral, K::ChatPlanPending),
                PlanStepStatus::InProgress => ("play-outline", palette.blue, K::ChatPlanActive),
                PlanStepStatus::Completed => ("check", palette.emerald, K::ChatPlanDone),
            };
            let label = self.t(status);
            let mut content = step.content[..end].replace(['\r', '\n'], " ");
            if end < step.content.len() {
                content.push('…');
            }
            rows = rows.child(
                row()
                    .h(px(ROW_HEIGHT))
                    .min_w_0()
                    .flex_shrink_0()
                    .px(px(6.))
                    .gap(px(6.))
                    .child(chrome::icon(icon, 14., ink).flex_shrink_0())
                    .child(div().min_w_0().flex_1().truncate().child(content))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(ui.text_secondary))
                            .child(label),
                    ),
            );
            if end < step.content.len() {
                break;
            }
        }
        col()
            .debug_selector(move || format!("plan-{turn}-{index}"))
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(ui.border_subtle))
            .text_size(px(12.))
            .bg(rgb(ui.bg_elevated))
            .child(
                row()
                    .h(px(ROW_HEIGHT))
                    .px(px(6.))
                    .gap(px(6.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(ui.text_primary))
                    .child(chrome::icon("list", 14., ui.text_secondary).flex_shrink_0())
                    .child(self.t(K::ChatPlan)),
            )
            .child(rows)
    }
}

fn disclosure_icon(open: bool) -> &'static str {
    if open {
        "chevron-down"
    } else {
        "chevron-right"
    }
}

// Codex supplies the command itself. ACP can supply a JSON input object with
// the command nested inside it. The card copies the command without the prompt.
pub(super) fn normalize_command_input(input: String, detail: &str) -> String {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('{') || !detail.is_empty() && trimmed.starts_with(detail) {
        return input;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&input)
        && let Some(command) = value["command"].as_str()
    {
        return command.to_owned();
    }
    input
}

fn canonical_tool_target(root: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let path = typeditor_core::vfs::canonical_root(&root.join(path))?;
    if !path.starts_with(root) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    if !path.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(path)
}

fn tool_diff(diff: &SharedString, added: u32, removed: u32) -> StyledText {
    let end = diff.floor_char_boundary(DISPLAY_BYTES.min(diff.len()));
    let text: SharedString = if end == diff.len() {
        diff.clone()
    } else {
        diff[..end].to_owned().into()
    };
    let highlights = diff_ranges(&text, added, removed).map(|(range, color)| {
        (
            range,
            HighlightStyle {
                color: Some(rgb(color).into()),
                ..Default::default()
            },
        )
    });
    StyledText::new(text.clone()).with_highlights(highlights)
}

fn diff_ranges(
    text: &str,
    added: u32,
    removed: u32,
) -> impl Iterator<Item = (std::ops::Range<usize>, u32)> + '_ {
    // ACP starts each preview with a path and a bare section marker. In a
    // unified hunk a bare marker can be a signed line whose contents are "--"
    // or "++", so keep the formats separate.
    let mut head = text.lines();
    let acp = head
        .next()
        .is_some_and(|line| !line.starts_with("@@") && !line.starts_with("diff --git "))
        && matches!(head.next(), Some("---" | "+++"));
    let mut lines = text.split_inclusive('\n').peekable();
    let mut section = None;
    let mut offset = 0;
    std::iter::from_fn(move || {
        lines.next().map(|line| {
            let next = lines
                .peek()
                .copied()
                .map(|line| line.trim_end_matches(['\r', '\n']));
            (line, next)
        })
    })
    .filter_map(move |(line, next)| {
        let start = offset;
        offset += line.len();
        let line = line.trim_end_matches(['\r', '\n']);
        let color = if acp {
            match line {
                "---" => section = Some(removed),
                "+++" => section = Some(added),
                // A path before another deletion, or between two additions,
                // belongs to the next block.
                _ if next == Some("---") || next == Some("+++") && section == Some(added) => {
                    section = None;
                }
                _ => {}
            }
            section?
        } else {
            match line.as_bytes().first()? {
                b'+' => added,
                b'-' => removed,
                _ => return None,
            }
        };
        (!line.is_empty()).then_some((start..start + line.len(), color))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;

    #[::core::prelude::v1::test]
    fn diff_colors_acp_sections_and_unified_lines() {
        let acp = "章节.typ\r\n---\r\n旧版\r\n+旧文本\r\n\r\n+++\r\n新版\r\n-新文本\r\n第二.typ\r\n---\r\n删";
        let unified = "@@ -1,3 +1,3 @@\n---\n-旧版\n unchanged\n+++\n+新版";
        let colors = |text: &str| {
            diff_ranges(text, 1, 2)
                .map(|(range, color)| (text[range].to_owned(), color))
                .collect::<Vec<_>>()
        };
        for (text, expected) in [
            (
                acp,
                &[
                    ("---", 2),
                    ("旧版", 2),
                    ("+旧文本", 2),
                    ("+++", 1),
                    ("新版", 1),
                    ("-新文本", 1),
                    ("---", 2),
                    ("删", 2),
                ][..],
            ),
            (
                unified,
                &[("---", 2), ("-旧版", 2), ("+++", 1), ("+新版", 1)][..],
            ),
        ] {
            assert_eq!(
                colors(text),
                expected
                    .iter()
                    .map(|&(line, color)| (line.to_owned(), color))
                    .collect::<Vec<_>>(),
            );
        }
    }

    #[::core::prelude::v1::test]
    fn execute_command_preserves_raw_text_and_unwraps_acp_input() {
        let command = " cargo test\n  cargo fmt --check ";
        let wrapped = serde_json::json!({"command": command, "cwd": "src"}).to_string();
        assert_eq!(normalize_command_input(wrapped, "cargo test"), command);
        assert_eq!(
            normalize_command_input(command.into(), "cargo test"),
            command
        );

        let literal = r#"{"command":"example"}"#;
        assert_eq!(normalize_command_input(literal.into(), literal), literal);
        let truncated = r#"{"command":"partial"#;
        assert_eq!(normalize_command_input(truncated.into(), ""), truncated);
    }

    #[::core::prelude::v1::test]
    fn tool_targets_require_canonical_files_inside_workspace() -> std::io::Result<()> {
        use std::{fs, io::ErrorKind};

        let temp = Temp::new();
        let root = temp.0.join("workspace");
        fs::create_dir(&root)?;
        let inside = root.join("inside.typ");
        let outside = temp.0.join("outside.typ");
        fs::write(&inside, "inside")?;
        fs::write(&outside, "outside")?;

        assert_eq!(
            canonical_tool_target(&root, Path::new("inside.typ"))?,
            inside
        );
        for escape in [Path::new("..").join("outside.typ"), outside] {
            assert_eq!(
                canonical_tool_target(&root, &escape).unwrap_err().kind(),
                ErrorKind::PermissionDenied,
            );
        }
        assert_eq!(
            canonical_tool_target(&root, Path::new("."))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput,
        );
        assert_eq!(
            canonical_tool_target(&root, Path::new("missing.typ"))
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound,
        );
        Ok(())
    }
}
