//! Project overlapping diagnostics into disjoint runs by priority on the
//! worker. The same index supplies gutter summaries, including collapsed rows.
use super::*;
use std::{collections::BTreeSet, path::Path};
use typeditor_core::contracts::{CompileOutcome, DiagnosticItem, Severity};

#[derive(Default)]
pub(super) struct Index {
    pub ticks: Vec<(f32, Severity)>,
    pub runs: Vec<(Range<usize>, Severity)>,
    // One set of disjoint intervals per priority. The earliest input wins ties.
    rows: [Vec<(Range<usize>, Arc<DiagnosticItem>)>; 3],
}

impl Index {
    pub fn build(path: &Path, text: &Rope, items: &[DiagnosticItem]) -> Self {
        let mut index = Self::default();
        // Bound paint work even for cascading diagnostics in large files.
        let mut bins = [2usize; 1024];
        let mut changes = Vec::new();
        let mut rows: [Vec<_>; 3] = Default::default();
        for (i, item) in items.iter().enumerate() {
            if item.file_path.as_deref() != Some(path) {
                continue;
            }
            let range = if let Some(range) = &item.byte_range {
                if range.start > range.end
                    || !text::valid(text, range.start)
                    || !text::valid(text, range.end)
                {
                    continue;
                }
                range.clone()
            } else if let Some(line) = item.line.filter(|&line| line < text.lines_len()) {
                let slice = text.slice_line(line);
                let col = item.col.unwrap_or(0).min(slice.len_chars());
                let byte = text.line_start_offset(line) + slice.char_to_byte_idx(col);
                byte..byte
            } else {
                continue;
            };
            let priority = match item.severity {
                Severity::Error => 0,
                Severity::Warning => 1,
                Severity::Info => 2,
            };
            let start_row = text.offset_to_point(range.start).row;
            let bin = start_row * 1024 / text.lines_len().max(1);
            bins[bin] = bins[bin].min(priority);
            let end_row = text
                .offset_to_point(range.end.saturating_sub(1).max(range.start))
                .row;
            rows[priority].push((start_row, true, i));
            rows[priority].push((end_row + 1, false, i));
            let mut bytes = range;
            if bytes.is_empty() {
                if bytes.start < text.line_end_offset(start_row) {
                    bytes.end = text.ceil_char_boundary(bytes.start + 1);
                } else if bytes.start > text.line_start_offset(start_row) {
                    bytes.start = text.floor_char_boundary(bytes.start - 1);
                } else {
                    continue;
                }
            }
            changes.push((bytes.start, true, (priority, i)));
            changes.push((bytes.end, false, (priority, i)));
        }
        for (i, p) in bins.into_iter().enumerate() {
            if p < 2 {
                index.ticks.push((
                    i as f32 / 1024.,
                    if p == 0 {
                        Severity::Error
                    } else {
                        Severity::Warning
                    },
                ));
            }
        }
        sweep(changes, |range, (_, i)| {
            index.runs.push((range, items[i].severity))
        });
        for (out, events) in index.rows.iter_mut().zip(rows) {
            sweep(events, |range, i| {
                out.push((range, Arc::new(items[i].clone())))
            });
        }
        index
    }

    pub fn first(&self, rows: Range<usize>) -> Option<&DiagnosticItem> {
        self.rows.iter().find_map(|set| {
            let i = set.partition_point(|(r, _)| r.end <= rows.start);
            let (r, item) = set.get(i)?;
            (r.start < rows.end).then_some(item.as_ref())
        })
    }
}

fn sweep<T: Copy + Ord>(
    mut events: Vec<(usize, bool, T)>,
    mut output: impl FnMut(Range<usize>, T),
) {
    events.sort_unstable();
    let mut active = BTreeSet::new();
    let mut pos = 0;
    for (next, insert, key) in events {
        if pos < next
            && let Some(&winner) = active.first()
        {
            output(pos..next, winner);
        }
        if insert {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        pos = next;
    }
}

pub(super) fn color(ui: UiColorTokens, severity: Severity) -> gpui::Hsla {
    gpui::rgb(match severity {
        Severity::Error => ui.diagnostic_error,
        Severity::Warning => ui.diagnostic_warning,
        Severity::Info => ui.diagnostic_info,
    })
    .into()
}

impl EditorView {
    pub(super) fn clear_diagnostics(&mut self) {
        self.diagnostics_serial += 1;
        self.diagnostics = Arc::default();
    }

    /// Accept diagnostics only for the current wanted build and exact file
    /// revision. Automatic completion retries once the matching lease arrives.
    pub fn publish(
        &mut self,
        publication: &BuildPublication,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if publication.id != self.build {
            return false;
        }
        let available = publication.outcome == CompileOutcome::Success
            && publication
                .last_success
                .as_ref()
                .is_some_and(|snapshot| snapshot.id == self.build);
        self.set_preview_snapshot(publication.last_success.clone(), cx);
        if !available {
            self.ide.publication(false);
            cx.notify();
        }
        if !publication
            .source_map
            .get(&self.id)
            .is_some_and(|file| file.rev == self.rev && file.path == self.path)
        {
            return false;
        }
        self.diagnostics_serial += 1;
        let serial = self.diagnostics_serial;
        let items = publication.diagnostics.clone();
        let path = self.path.clone();
        let text = self.snapshot();
        let work = cx.background_spawn(async move { Arc::new(Index::build(&path, &text, &items)) });
        cx.spawn(async move |view, cx| {
            let index = work.await;
            let _ = view.update(cx, |this, cx| {
                if this.diagnostics_serial == serial {
                    this.diagnostics = index;
                    cx.notify();
                }
            });
        })
        .detach();
        if available && let Some(explicit) = self.ide.publication(true) {
            self.schedule_completion(explicit, window, cx);
        }
        true
    }
}
