//! Viewport-scoped Tinymist projections. The parser has no hint state.
use super::*;
use crate::InlayHintsConfig as Config;
use typeditor_core::lsp::{LspError, LspInlayKind};

/// Existing Workbench settings literal. New callers use the crate-level config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlayHintsConfig {
    pub enabled: bool,
    pub parameter_names: bool,
    pub inferred_types: bool,
}
impl Default for InlayHintsConfig {
    fn default() -> Self {
        let c = Config::default();
        Self {
            enabled: c.enabled,
            parameter_names: c.parameter_names,
            inferred_types: c.type_hints,
        }
    }
}
impl From<InlayHintsConfig> for Config {
    fn from(c: InlayHintsConfig) -> Self {
        Self {
            enabled: c.enabled,
            parameter_names: c.parameter_names,
            type_hints: c.inferred_types,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hint {
    pub at: usize,
    pub label: SharedString,
    pub kind: LspInlayKind,
}

fn enabled(config: Config, kind: LspInlayKind) -> bool {
    config.enabled
        && match kind {
            LspInlayKind::Type => config.type_hints,
            LspInlayKind::Parameter => config.parameter_names,
            LspInlayKind::Other => false,
        }
}

#[derive(Default)]
pub(super) struct Fetch {
    key: Option<(FileRev, Range<usize>, Config)>,
    task: Option<Task<()>>,
}

impl EditorView {
    pub fn set_inlay_hints(&mut self, config: impl Into<Config>, cx: &mut Context<Self>) {
        let config = config.into();
        if self.hint_config != config {
            self.hint_config = config;
            self.ide.hints = Fetch::default();
            self.analysis.hints.retain(|h| enabled(config, h.kind));
            cx.notify();
        }
    }

    pub(super) fn request_hints(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let config = self.hint_config;
        if self.composing
            || range.is_empty()
            || !config.enabled
            || !(config.parameter_names || config.type_hints)
        {
            self.ide.hints = Fetch::default();
            return;
        }
        let key = (self.rev, range, config);
        if self.ide.hints.key.as_ref() == Some(&key) {
            return;
        }
        let Some((client, path)) = self.ide.binding.clone() else {
            return;
        };
        self.ide.hints.key = Some(key.clone());
        // Replacing the task drops the future, signalling $/cancelRequest.
        self.ide.hints.task = Some(cx.spawn(async move |view, cx| {
            let mut delay = 110;
            for attempt in 0..4 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let hints = match client.inlay_hints(&path, key.1.clone()).await {
                    Ok(hints) => hints,
                    Err(LspError::Cancelled | LspError::Busy) if attempt < 3 => {
                        delay *= 2;
                        continue;
                    }
                    Err(_) => return,
                };
                let _ = view.update(cx, |v, cx| {
                    if v.rev != key.0 || v.composing || v.ide.hints.key.as_ref() != Some(&key) {
                        return;
                    }
                    let mut next = hints
                        .into_iter()
                        .filter(|h| {
                            enabled(config, h.kind)
                                && !h.label.trim().is_empty()
                                && !h.label.contains(['\r', '\n'])
                                && (key.1.start..=key.1.end).contains(&h.byte_offset)
                                && text::valid(&v.committed, h.byte_offset)
                        })
                        .take(1024)
                        .map(|h| Hint {
                            at: h.byte_offset,
                            label: h.label.into(),
                            kind: h.kind,
                        })
                        .collect::<Vec<_>>();
                    // An unfinished sibling can temporarily swallow valid calls.
                    // Retain only shifted anchors in the affected parser spans.
                    let mut retained = Vec::new();
                    for h in &v.analysis.hints {
                        let bad = &v.analysis.incomplete;
                        let i = bad.partition_point(|r| r.end <= h.at);
                        if (key.1.start..=key.1.end).contains(&h.at)
                            && bad.get(i).is_some_and(|r| r.contains(&h.at))
                            && next.binary_search_by_key(&h.at, |item| item.at).is_err()
                        {
                            retained.push(h.clone());
                        }
                    }
                    if !retained.is_empty() {
                        next.extend(retained);
                        next.sort_by_key(|h| h.at);
                        next.truncate(1024);
                    }
                    if v.analysis.hints != next {
                        v.analysis.hints = next;
                        // Projection compares replacement runs per line, preserving the row tree.
                        cx.notify();
                    }
                });
                break;
            }
        }));
    }
}
