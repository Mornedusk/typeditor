use super::*;
use gpui_component::{Icon, Sizable, spinner::Spinner};
use typeditor_ai::{PlanStep, PlanStepStatus, ToolKind, ToolLocation};
use typeditor_theme::ui::{BadgeTone, ControlSize, TextSize, UiBadge, UiButton, UiDisclosure};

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
        let status = step.status.as_deref().and_then(tool_status);
        let active = running && !step.done && !failed && status != Some(K::ChatPlanPending);
        let (glyph, tone, ink) = if failed {
            ("error", BadgeTone::Danger, palette.crimson)
        } else if step.done {
            ("check", BadgeTone::Success, palette.emerald)
        } else if active {
            ("clock", BadgeTone::Info, palette.blue)
        } else {
            ("clock", BadgeTone::Neutral, palette.neutral)
        };
        let elapsed = step
            .completed_at
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(step.started_at);
        let duration = timeline::duration(&self.tr, elapsed);
        let raw_summary = step.summary();
        let name = tool_title(&self.tr, step.kind, &step.name);
        let root = self.assistant.origin.as_deref();
        let (name, summary) = tool_heading(&self.tr, name, &raw_summary, step.kind, root);
        let mut heading = name.clone();
        if !summary.is_empty() {
            heading.push_str(" · ");
            heading.push_str(&summary);
        }
        let status = if failed {
            K::AiToolFailed
        } else if step.done {
            K::AiToolCompleted
        } else {
            status.unwrap_or(if active {
                K::AiToolRunning
            } else {
                K::ChatPlanPending
            })
        };
        heading.push_str(" · ");
        heading.push_str(self.tr.text(status));
        let animated = active && !self.settings.reduce;
        let badge = UiBadge::new(mode, ui.bg_editor, tone, self.t(status)).text_size(TextSize::Xs);
        let badge = if animated { badge } else { badge.icon(glyph) };
        let header = if step.has_details() {
            UiDisclosure::new(
                ("tool-header", index),
                mode,
                ui.bg_editor,
                heading.clone(),
                step.expanded,
            )
            .frame()
            .justify_start()
            .on_click(cx.listener(move |s, _, _, cx| {
                cx.stop_propagation();
                if let Some(step) = s.chat_tool_mut(turn, index)
                    && step.has_details()
                {
                    step.expanded = !step.expanded;
                    s.notify_assistant(cx);
                }
            }))
        } else {
            row().id(("tool-header", index)).aria_label(heading.clone())
        };
        let header = header
            .debug_selector(move || format!("tool-header-{turn}-{index}"))
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px(px(6.))
            .gap(px(4.))
            .whitespace_nowrap()
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(rgb(ui.text_secondary))
            .tooltip(move |w, cx| Tooltip::new(heading.clone()).build(w, cx))
            .child(chrome::icon(kind_icon, 14., ui.text_secondary).flex_shrink_0())
            .child(
                div()
                    .max_w(relative(0.42))
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(ui.text_primary))
                    .child(name),
            )
            .child(div().min_w_0().flex_1().truncate().child(summary))
            .when(animated, |d| {
                d.child(
                    div().size(px(14.)).flex_shrink_0().child(
                        Spinner::new()
                            .icon(Icon::default().path("icons/spinner.svg"))
                            .with_size(px(14.))
                            .color(rgb(ink).into()),
                    ),
                )
            })
            .child(badge.build())
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(TextSize::Xs.px()))
                    .child(duration),
            )
            .when_some(step.exit_code, |d, code| {
                d.child(
                    div()
                        .debug_selector(move || format!("tool-exit-{turn}-{index}-{code}"))
                        .flex_shrink_0()
                        .text_size(px(TextSize::Xs.px()))
                        .text_color(rgb(ink))
                        .child(
                            self.tr
                                .text(K::ChatToolExit)
                                .replace("{code}", &code.to_string()),
                        ),
                )
            })
            .when(step.has_details(), |d| {
                d.child(
                    chrome::icon(
                        if step.expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        14.,
                        palette.neutral,
                    )
                    .flex_shrink_0(),
                )
            });
        col()
            .id(SharedString::from(format!("tool-{turn}-{index}")))
            .w_full()
            .min_w_0()
            .flex_shrink_0()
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
            .px(px(6.))
            .pb(px(6.))
            .gap(px(4.))
            .text_size(px(12.))
            .line_height(px(18.))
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
                        .text_color(rgb(ui.text_secondary))
                        .child(chrome::icon("folder", 12., ui.text_secondary).flex_shrink_0())
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family("monospace")
                                .child(display_tool_path(&cwd, self.assistant.origin.as_deref())),
                        ),
                )
            })
            .when_some(step.input.as_ref(), |details, input| {
                let copy = self.chat_copy(format!("tool-copy-input-{turn}-{index}"), input.clone());
                if execute {
                    return details.child(
                        row()
                            .debug_selector(move || format!("tool-command-{turn}-{index}"))
                            .items_start()
                            .flex_shrink_0()
                            .min_w_0()
                            .gap(px(6.))
                            .px(px(6.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(rgb(ui.bg_elevated))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family("monospace")
                                    .text_color(rgb(ui.text_secondary))
                                    .child("$"),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .font_family("monospace")
                                    .child(input.clone()),
                            )
                            .child(CopyText {
                                host: ui.bg_elevated,
                                ..copy
                            }),
                    );
                }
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
                        .child(div().font_family("monospace").child(input.clone())),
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
                            UiDisclosure::new(
                                "tool-output-toggle",
                                mode,
                                ui.bg_editor,
                                label.clone(),
                                step.output_open,
                            )
                            .size(ControlSize::Sm)
                            .text_size(TextSize::Sm)
                            .with_label()
                            .build()
                            .debug_selector(move || format!("tool-output-toggle-{turn}-{index}"))
                            .px(px(4.))
                            .gap(px(4.))
                            .on_click(cx.listener(
                                move |s, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(step) = s.chat_tool_mut(turn, index) {
                                        step.output_open = !step.output_open;
                                        s.notify_assistant(cx);
                                    }
                                },
                            )),
                        )
                    })
                    .when(!execute, |heading| heading.child(label))
                    .child(spacer())
                    .child(
                        self.chat_copy(format!("tool-copy-output-{turn}-{index}"), output.clone()),
                    );
                details.child(col().flex_shrink_0().min_w_0().child(heading).when(
                    !execute || step.output_open,
                    |section| {
                        section.child(
                            div()
                                .debug_selector(move || format!("tool-output-body-{turn}-{index}"))
                                .font_family("monospace")
                                .child(output),
                        )
                    },
                ))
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
        let path_label = display_tool_path(&location.path, self.assistant.origin.as_deref());
        let label = if let Some(line) = line {
            format!("{path_label}:{}", line + 1)
        } else {
            path_label
        };
        UiButton::new(("tool-location", j), mode, ui.bg_editor, label.clone())
            .text_size(TextSize::Sm)
            .frame()
            .justify_start()
            .debug_selector(move || format!("tool-location-{turn}-{index}-{j}"))
            .min_w_0()
            .flex_shrink_0()
            .gap(px(4.))
            .px(px(4.))
            .role(Role::Link)
            .text_color(rgb(ink))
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
            let (icon, tone, status) = match step.status {
                PlanStepStatus::Pending => ("radio", BadgeTone::Neutral, K::ChatPlanPending),
                PlanStepStatus::InProgress => ("play-outline", BadgeTone::Info, K::ChatPlanActive),
                PlanStepStatus::Completed => ("check", BadgeTone::Success, K::ChatPlanDone),
            };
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
                    .child(div().min_w_0().flex_1().truncate().child(content))
                    .child(
                        UiBadge::new(mode, ui.bg_elevated, tone, self.t(status))
                            .text_size(TextSize::Xs)
                            .icon(icon)
                            .build(),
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

pub(super) fn tool_status(status: &str) -> Option<K> {
    match status.to_ascii_lowercase().as_str() {
        "completed" | "complete" | "succeeded" | "success" => Some(K::AiToolCompleted),
        "running" | "inprogress" | "in_progress" | "started" => Some(K::AiToolRunning),
        "pending" | "queued" | "waiting" => Some(K::ChatPlanPending),
        "failed" | "error" | "cancelled" | "canceled" | "denied" | "declined" | "interrupted" => {
            Some(K::AiToolFailed)
        }
        _ => None,
    }
}

fn tool_title(tr: &I18nBundle, kind: ToolKind, name: &str) -> String {
    let default = name.trim().is_empty() || tool_status(name).is_some();
    let key = match (kind, name.to_ascii_lowercase().as_str()) {
        (_, "file") => K::MenuFile,
        (ToolKind::Execute, "commandexecution" | "execute" | "shell" | "terminal") => {
            K::CommandKind
        }
        (ToolKind::Read, "read") => K::OpenFile,
        (ToolKind::Edit, "edit" | "filechange" | "delete" | "move") => K::MenuEdit,
        (ToolKind::Web, "fetch") => K::OpenExternalLink,
        (ToolKind::Search | ToolKind::Web, "search" | "websearch") => K::Search,
        (ToolKind::Agent, "collabagenttoolcall" | "collabtoolcall") => K::Agent,
        (ToolKind::Image, "imageview" | "imagegeneration") => K::CodeActionImage,
        _ if default => match kind {
            ToolKind::Execute => K::CommandKind,
            ToolKind::Read => K::OpenFile,
            ToolKind::Edit => K::MenuEdit,
            ToolKind::Search | ToolKind::Web => K::Search,
            ToolKind::Agent => K::Agent,
            ToolKind::Image => K::CodeActionImage,
            ToolKind::Mcp => return "MCP".into(),
            ToolKind::Other => K::CommandColumn,
        },
        _ => return name.to_owned(),
    };
    tr.text(key).to_owned()
}

fn drive_path(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

fn normalized_drive_path(path: &str) -> &str {
    path.strip_prefix('/')
        .filter(|text| drive_path(text))
        .unwrap_or(path)
}

fn display_tool_path(path: &str, root: Option<&Path>) -> String {
    let path = normalized_drive_path(path);
    root.and_then(|root| Path::new(path).strip_prefix(root).ok())
        .filter(|relative| !relative.as_os_str().is_empty())
        .map_or_else(
            || path.to_owned(),
            |relative| relative.to_string_lossy().into_owned(),
        )
}

fn tool_heading(
    tr: &I18nBundle,
    name: String,
    summary: &str,
    kind: ToolKind,
    root: Option<&Path>,
) -> (String, String) {
    let file_title = name.strip_prefix("File ");
    let path_like = |text: &str| drive_path(normalized_drive_path(text));
    let file = matches!(kind, ToolKind::Read | ToolKind::Edit | ToolKind::Image)
        || file_title.is_some()
        || path_like(&name)
        || path_like(summary);
    if !file || kind == ToolKind::Execute {
        let summary = if name == summary {
            String::new()
        } else {
            summary.to_owned()
        };
        return (name, summary);
    }
    let path = display_tool_path(file_title.unwrap_or(&name), root);
    let mut summary = display_tool_path(summary, root);
    if path == summary {
        summary.clear();
    }
    let name = if file_title.is_some() {
        format!("{} {path}", tr.text(K::MenuFile))
    } else {
        path
    };
    (name, summary)
}

// Older snapshots can carry an already-redacted ACP input object.
pub(super) fn normalize_command_input(input: String) -> String {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('{') {
        return input;
    }
    (input.len() <= DISPLAY_BYTES)
        .then(|| serde_json::from_str::<serde_json::Value>(&input).ok())
        .flatten()
        .and_then(|value| {
            ["CommandLine", "commandLine", "command", "cmd", "argv"]
                .into_iter()
                .filter_map(|key| value[key].as_str())
                .find(|command| !command.trim_start().starts_with('{'))
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

fn canonical_tool_target(root: &Path, path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(windows)]
    let path = path
        .to_str()
        .map(|path| Path::new(normalized_drive_path(path)))
        .unwrap_or(path);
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
        assert_eq!(normalize_command_input(wrapped), command);
        assert_eq!(normalize_command_input(command.into()), command);

        for invalid in [r#"{"unrecognized":"example"}"#, r#"{"command":"partial"#] {
            assert!(normalize_command_input(invalid.into()).is_empty());
        }
    }

    #[::core::prelude::v1::test]
    fn tool_file_heading_localizes_and_shows_one_normalized_path() {
        let summary = "/D:/paper/doc.typ";
        for (locale, label, states) in [
            (Locale::ZhCn, "文件", ["已完成", "运行中", "失败"]),
            (Locale::EnUs, "File", ["Completed", "Running", "Failed"]),
        ] {
            let tr = I18nBundle::builtin(locale);
            for (status, label) in ["completed", "running", "failed"].into_iter().zip(states) {
                assert_eq!(tr.text(tool_status(status).unwrap()), label);
            }
            assert_eq!(
                tool_heading(
                    &tr,
                    format!("File {summary}"),
                    summary,
                    ToolKind::Other,
                    None
                ),
                (format!("{label} D:/paper/doc.typ"), String::new())
            );
            assert_eq!(
                tool_heading(
                    &tr,
                    summary.into(),
                    "D:/paper/doc.typ",
                    ToolKind::Other,
                    None
                ),
                ("D:/paper/doc.typ".into(), String::new())
            );
        }
        let root = std::env::temp_dir().join("workspace");
        let path = root.join("chapters").join("doc.typ");
        assert_eq!(
            display_tool_path(&path.to_string_lossy(), Some(&root)),
            Path::new("chapters").join("doc.typ").to_string_lossy()
        );
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[::core::prelude::v1::test]
    fn tool_disclosures_clear_hover_and_keep_terminal_controls() {
        use crate::shell::tests::{WORKFLOW, project_window};

        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hi");
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.open = true;
                s.settings.assistant_width = Some(520.);
                let mut message = Message::default();
                message.observe(
                    SessionEvent::ToolActivity {
                        call_id: Some("tool".into()),
                        name: "commandExecution".into(),
                        detail: "List files".into(),
                        status: Some("inProgress".into()),
                        input: Some(r#"{"CommandLine":"ls -a"}"#.into()),
                        output: Some("first\nfirst\nsecond".into()),
                        done: false,
                        exit_code: None,
                        kind: ToolKind::Execute,
                        cwd: None,
                        locations: Vec::new(),
                        diff: None,
                    },
                    Instant::now(),
                );
                s.assistant.chat.messages.push(message);
                cx.notify();
            })
        });
        v.run_until_parked();
        let work = v.debug_bounds("worked-0-0").unwrap().center();
        v.simulate_click(work, Default::default());
        v.run_until_parked();
        let header = v.debug_bounds("tool-header-0-0").unwrap().center();
        assert!(v.debug_bounds("tool-command-0-0").is_none());
        v.simulate_click(header, Default::default());
        v.run_until_parked();
        assert!(v.debug_bounds("tool-command-0-0").is_some());
        assert!(v.debug_bounds("tool-output-body-0-0").is_some());
        for (selector, elevated) in [
            ("tool-header-0-0", false),
            ("tool-output-toggle-0-0", false),
            ("tool-copy-input-0-0", true),
        ] {
            let bounds = v.debug_bounds(selector).unwrap();
            let has_wash = |v: &mut gpui::VisualTestContext| {
                v.update(|w, cx| {
                    let rect = w.pixel_snap_bounds(bounds).scale(w.scale_factor());
                    let shell = shell.read(cx);
                    let ui = shell.ui();
                    let host = if elevated {
                        ui.bg_elevated
                    } else {
                        ui.bg_editor
                    };
                    let paint = rgb(shell.theme.hover_surface(host)).into();
                    w.painted_quads()
                        .iter()
                        .any(|q| q.bounds == rect && q.background == paint)
                })
            };
            v.simulate_mouse_move(bounds.center(), None, Default::default());
            v.run_until_parked();
            assert!(has_wash(&mut v), "{selector} hover");
            v.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Default::default());
            v.run_until_parked();
            assert!(!has_wash(&mut v), "{selector} leave");
        }
        let output = v.debug_bounds("tool-output-toggle-0-0").unwrap().center();
        v.simulate_click(output, Default::default());
        v.run_until_parked();
        assert!(v.debug_bounds("tool-output-body-0-0").is_none());
        let copy = v.debug_bounds("tool-copy-input-0-0").unwrap().center();
        v.simulate_click(copy, Default::default());
        v.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("ls -a")
            );
        });
        app.quit();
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
        let relative_escape = Path::new("..").join("outside.typ");
        for escape in [&relative_escape, &outside] {
            assert_eq!(
                canonical_tool_target(&root, escape).unwrap_err().kind(),
                ErrorKind::PermissionDenied,
            );
        }
        for unchanged in [
            "inside.typ",
            "D:inside.typ",
            "/D:inside.typ",
            "/workspace/inside.typ",
            "//D:/workspace/inside.typ",
            "//server/share/inside.typ",
            r"\\server\share\inside.typ",
            "file:///D:/workspace/inside.typ",
        ] {
            assert_eq!(normalized_drive_path(unchanged), unchanged);
        }
        #[cfg(windows)]
        {
            let drive = |path: &Path| format!("/{}", path.to_string_lossy().replace('\\', "/"));
            assert_eq!(
                canonical_tool_target(&root, Path::new(&drive(&inside)))?,
                inside
            );
            assert_eq!(
                canonical_tool_target(&root, Path::new(&drive(&outside)))
                    .unwrap_err()
                    .kind(),
                ErrorKind::PermissionDenied
            );
            assert_eq!(
                canonical_tool_target(&root, Path::new(&drive(&root)))
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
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
