//! Tinymist requests follow committed revisions. Only large documents use
//! a moving window, and accepted hints outlive that window.
use super::*;
use typeditor_core::lsp::{LspError, LspInlayHint, LspInlayKind};

#[cfg(test)]
mod tests;

const LIMIT: usize = 4096;
const BLOCK: usize = 200;
const MARGIN: usize = 400;
const GUARD: usize = 150;
const DEBOUNCE: Duration = Duration::from_millis(180);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Native,
    Inferred,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hint {
    pub at: usize,
    pub label: SharedString,
    pub kind: LspInlayKind,
    pub origin: Origin,
}

fn enabled(config: InlayHintsConfig, kind: LspInlayKind) -> bool {
    config.enabled
        && match kind {
            LspInlayKind::Type => config.type_hints,
            LspInlayKind::Parameter => config.parameter_names,
            LspInlayKind::Other => false,
        }
}

fn whole(text: &Rope) -> bool {
    text.lines_len() <= 4_000 && text.len() <= 256 * 1024
}

#[derive(Default)]
pub(super) struct Fetch {
    revision: Option<FileRev>,
    requested: Option<Range<usize>>,
    current_coverage: bool,
    task: Option<Task<()>>,
}

impl Fetch {
    // The pending range also counts for hysteresis. Crossing a block edge
    // while an RPC is in flight must not continually restart it.
    fn plan(
        &mut self,
        text: &Rope,
        rev: FileRev,
        lines: Range<usize>,
        covered: Option<&Range<usize>>,
    ) -> Option<(Range<usize>, Duration)> {
        let changed = self.revision != Some(rev) || self.requested.is_none();
        let range = if whole(text) {
            if !changed {
                return None;
            }
            0..text.len()
        } else {
            let offset = |line| text.line_start_offset(line);
            if !changed {
                let guard = offset(lines.start.saturating_sub(GUARD))..offset(lines.end + GUARD);
                if self
                    .requested
                    .iter()
                    .chain(covered.filter(|_| self.current_coverage))
                    .any(|r| r.start <= guard.start && guard.end <= r.end)
                {
                    return None;
                }
            }
            let start = lines.start.saturating_sub(MARGIN) / BLOCK * BLOCK;
            let end = (lines.end + MARGIN).next_multiple_of(BLOCK);
            offset(start)..offset(end)
        };
        let delay = if changed && self.revision.is_some() {
            DEBOUNCE
        } else {
            Duration::ZERO
        };
        if changed {
            // Shifted hints stay paintable. Only this revision can extend
            // the interval proven current by a successful response.
            self.current_coverage = false;
        }
        self.revision = Some(rev);
        self.requested = Some(range.clone());
        Some((range, delay))
    }
}

impl analysis::State {
    fn merge_hints(&mut self, range: Range<usize>, origin: Origin, mut next: Vec<Hint>) -> bool {
        let first = self.hints.partition_point(|h| h.at < range.start);
        let end = self.hints.partition_point(|h| h.at <= range.end);
        let old = &self.hints[first..end];
        let mut covered = range.clone();
        if let Some(prev) = &self.covered
            && prev.start <= range.end
            && range.start <= prev.end
        {
            covered = prev.start.min(range.start)..prev.end.max(range.end);
        }
        // No let bindings in this window. Don't copy thousands of parameters.
        if origin == Origin::Inferred && next.is_empty() && !old.iter().any(|h| h.origin == origin)
        {
            self.covered = Some(covered);
            return false;
        }
        // Each response replaces only its own layer. Keep shifted types
        // visible while hover signatures are pending, even across edits.
        let fresh = next.len();
        for h in old {
            if h.origin != origin {
                next.push(h.clone());
            } else if !self.incomplete.is_empty() {
                let i = self.incomplete.partition_point(|r| r.end <= h.at);
                if self.incomplete.get(i).is_some_and(|r| r.contains(&h.at))
                    && next[..fresh]
                        .binary_search_by_key(&h.at, |item| item.at)
                        .is_err()
                {
                    next.push(h.clone());
                }
            }
        }
        if next.len() != fresh {
            // Native types win collisions. Never displace native parameters
            // at the document limit just because a hover finished later.
            next.sort_by_key(|h| {
                (
                    h.at,
                    h.kind == LspInlayKind::Parameter,
                    h.origin == Origin::Inferred,
                )
            });
            next.dedup_by_key(|h| (h.at, h.kind));
            if next.len() > LIMIT {
                let native = next.iter().filter(|h| h.origin == Origin::Native).count();
                let mut spare = native..LIMIT;
                next.retain(|h| h.origin == Origin::Native || spare.next().is_some());
            }
        }
        next.truncate(LIMIT);
        let changed = old != next;
        if changed {
            // Evict before splicing to avoid doubling the allocation at the
            // cap. Preserve the fresh interval plus its nearest neighbors.
            let budget = LIMIT - next.len();
            let suffix = self.hints.len() - end;
            let excess = (first + suffix).saturating_sub(budget);
            let left = first.saturating_sub(budget / 2).min(excess);
            if excess != 0 {
                self.hints.truncate(self.hints.len() - (excess - left));
                self.hints.drain(..left);
                covered = range;
            }
            self.hints.splice(first - left..end - left, next);
        }
        self.covered = Some(covered);
        changed
    }
}

impl EditorView {
    pub fn set_inlay_hints(&mut self, config: InlayHintsConfig, cx: &mut Context<Self>) {
        if self.hint_config != config {
            self.hint_config = config;
            self.ide.hints = Fetch {
                revision: self.ide.binding.as_ref().map(|_| self.rev),
                ..Default::default()
            };
            self.analysis.covered = None;
            self.analysis.hints.retain(|h| enabled(config, h.kind));
            self.projection.replacements_changed();
            cx.notify();
        }
    }

    pub(super) fn reset_hints(&mut self, cx: &mut Context<Self>) {
        self.analysis.hints = Vec::new();
        self.analysis.covered = None;
        self.projection.replacements_changed();
        if whole(&self.committed) {
            self.request_hints(0..self.committed.lines_len(), cx);
        }
    }

    pub(super) fn request_hints(&mut self, lines: Range<usize>, cx: &mut Context<Self>) {
        let config = self.hint_config;
        if self.ime.composing || !config.enabled || !(config.parameter_names || config.type_hints) {
            return;
        }
        let Some((client, path)) = &self.ide.binding else {
            return;
        };
        let rev = self.rev;
        let Some((range, delay)) =
            self.ide
                .hints
                .plan(&self.committed, rev, lines, self.analysis.covered.as_ref())
        else {
            return;
        };
        if range.is_empty() {
            self.ide.hints.task = None;
            return;
        }
        let (client, path) = (client.clone(), path.clone());
        self.ide.hints.task = Some(cx.spawn(async move |view, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            for origin in [Origin::Native, Origin::Inferred] {
                if origin == Origin::Inferred && !config.type_hints {
                    break;
                }
                for attempt in 0..4 {
                    let request = match origin {
                        Origin::Native => client.inlay_hints(&path, range.clone()),
                        Origin::Inferred => client.inferred_type_hints(&path, range.clone()),
                    };
                    let hints = match request.await {
                        Ok(hints) => hints,
                        Err(LspError::Cancelled | LspError::Busy) if attempt < 3 => {
                            cx.background_executor()
                                .timer(Duration::from_millis(110 << attempt))
                                .await;
                            continue;
                        }
                        Err(_) => break,
                    };
                    let applied = view.update(cx, |v, cx| {
                        if v.rev != rev
                            || v.hint_config != config
                            || v.ide.hints.requested.as_ref() != Some(&range)
                        {
                            return false;
                        }
                        v.apply_hints(range.clone(), origin, hints, cx);
                        true
                    });
                    if !matches!(applied, Ok(true)) {
                        return;
                    }
                    break;
                }
            }
        }));
    }

    fn apply_hints(
        &mut self,
        range: Range<usize>,
        origin: Origin,
        hints: Vec<LspInlayHint>,
        cx: &mut Context<Self>,
    ) {
        let next = hints
            .into_iter()
            .filter(|h| {
                enabled(self.hint_config, h.kind)
                    && !h.label.trim().is_empty()
                    && !h.label.contains(['\r', '\n'])
                    && (range.start..=range.end).contains(&h.byte_offset)
                    && text::valid(&self.committed, h.byte_offset)
            })
            .take(LIMIT)
            .map(|h| Hint {
                at: h.byte_offset,
                label: h.label.into(),
                kind: h.kind,
                origin,
            })
            .collect();
        if !self.ide.hints.current_coverage {
            self.analysis.covered = None;
            self.ide.hints.current_coverage = true;
        }
        // A fast scroll may cancel inference after the native layer is
        // visible. Only completed windows suppress requests on return.
        let previous = self.analysis.covered.clone();
        let changed = self.analysis.merge_hints(range, origin, next);
        if origin == Origin::Native && self.hint_config.type_hints {
            self.analysis.covered = previous.filter(|prev| {
                self.analysis
                    .covered
                    .as_ref()
                    .is_some_and(|r| r.start <= prev.start && prev.end <= r.end)
            });
        }
        if changed {
            self.projection.replacements_changed();
            cx.notify();
        }
    }
}
