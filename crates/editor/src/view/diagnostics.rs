//! Project overlapping diagnostics into disjoint runs by priority on the
//! worker. The same index supplies gutter summaries, including collapsed rows.
use super::*;
use std::{collections::BTreeSet, path::Path};
use typeditor_core::contracts::{CompileOutcome, DiagnosticItem, Severity};

#[derive(Clone, Default)]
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
            // Resolve line-only diagnostics once, on the worker. Editing an
            // unrelated line must not rescan text for every diagnostic.
            let location = (i, range.start, range.end);
            rows[priority].push((start_row, true, location));
            rows[priority].push((end_row + 1, false, location));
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
        index.set_ticks(bins);
        sweep(changes, |range, (_, i)| {
            index.runs.push((range, items[i].severity))
        });
        for (out, events) in index.rows.iter_mut().zip(rows) {
            sweep(events, |range, (i, start, end)| {
                let mut item = items[i].clone();
                item.byte_range = Some(start..end);
                out.push((range, Arc::new(item)))
            });
        }
        index
    }

    fn set_ticks(&mut self, bins: [usize; 1024]) {
        self.ticks.clear();
        for (i, p) in bins.into_iter().enumerate() {
            if p < 2 {
                self.ticks.push((
                    i as f32 / 1024.,
                    if p == 0 {
                        Severity::Error
                    } else {
                        Severity::Warning
                    },
                ));
            }
        }
    }

    /// Translate the already disjoint summaries. A replacement invalidates
    /// only the corresponding source locations, never the entire index.
    pub fn edit(&mut self, edit: &buffer::EditShift, row_delta: isize, text: &Rope) {
        let lines = text.lines_len();
        self.runs.retain_mut(|(range, _)| edit.range(range));
        if self.rows.iter().all(Vec::is_empty) {
            return;
        }
        let mut bins = [2usize; 1024];
        for (priority, rows) in self.rows.iter_mut().enumerate() {
            rows.retain_mut(|(interval, item)| {
                let Some(mut source) = item.byte_range.clone() else {
                    return false;
                };
                let after = source.start >= edit.removed.end;
                if !edit.range(&mut source) {
                    return false;
                }
                if after || !edit.gaps.is_empty() {
                    let shift = if after {
                        row_delta
                    } else {
                        text.offset_to_point(source.start).row as isize - interval.start as isize
                    };
                    interval.start = interval.start.saturating_add_signed(shift);
                    interval.end = interval.end.saturating_add_signed(shift);
                    let item = Arc::make_mut(item);
                    // The tooltip derives the exact updated line and column
                    // from the translated byte offset only when hovered.
                    item.line = None;
                    item.col = None;
                    item.byte_range = Some(source);
                }
                let bin = interval.start * 1024 / lines.max(1);
                bins[bin] = bins[bin].min(priority);
                true
            });
        }
        self.set_ticks(bins);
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

impl Index {
    pub fn visible(
        &self,
        lines: Range<usize>,
        committed: &Rope,
        pre: Option<&buffer::Preedit>,
    ) -> Option<&DiagnosticItem> {
        if self.rows.iter().all(Vec::is_empty) {
            return None;
        }
        let Some(pre) = pre else {
            return self.first(lines);
        };
        let bytes =
            pre.text.line_start_offset(lines.start)..text::line_end(&pre.text, lines.end - 1);
        let source = pre.source_window(committed.len(), bytes.clone());
        let first = committed.offset_to_point(source.start).row;
        let last = committed.offset_to_point(source.end).row;
        let shift = pre.shift(committed.len());
        self.rows.iter().find_map(|set| {
            let i = set.partition_point(|(r, _)| r.end <= first);
            set[i..]
                .iter()
                .take_while(|(r, _)| r.start <= last)
                .find_map(|(_, item)| {
                    let r = shift.projected_range(item.byte_range.as_ref()?)?;
                    (r.start <= bytes.end && (r.end > bytes.start || r.start == bytes.start))
                        .then_some(item.as_ref())
                })
        })
    }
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
