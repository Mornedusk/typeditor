use super::*;
use typstyle_core::Typstyle;

/// Save this snapshot on the VFS worker. A failed format still yields the
/// original text. A superseded format never authorizes saving stale text.
#[derive(Debug, Clone)]
pub struct SaveReady {
    pub file_id: FileId,
    pub rev: FileRev,
    pub text: Rope,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatStatus {
    #[default]
    Idle,
    Running,
    Failed,
    Stale,
}

#[derive(Default)]
pub(super) struct Formatting {
    pub applying: bool,
    task: Option<Task<()>>,
    status: FormatStatus,
    save: bool,
    on_save: bool,
    serial: u64,
}

struct Change {
    range: Range<usize>,
    insert: String,
    // Sparse monotone anchors at runs of unchanged bytes. A selection can
    // move while formatting. Resolve the current endpoints when applying.
    anchors: Vec<(usize, usize)>,
}

impl Change {
    fn between(old: &str, new: &str) -> Option<Self> {
        if old == new {
            return None;
        }
        let prefix = old
            .bytes()
            .zip(new.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let start = old.floor_char_boundary(prefix);
        let suffix = old[start..]
            .bytes()
            .rev()
            .zip(new[start..].bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = old.len() - old.ceil_char_boundary(old.len() - suffix);
        let range = start..old.len() - suffix;
        let insert = &new[start..new.len() - suffix];
        let mut anchors = vec![(0, 0)];
        let (mut a, mut b) = (start, start);
        while a < range.end && b < new.len() - suffix {
            let x = old[a..].chars().next().unwrap();
            let y = new[b..].chars().next().unwrap();
            if x == y {
                a += x.len_utf8();
                b += y.len_utf8();
                continue;
            }
            anchors.push((a, b));
            if x.is_whitespace() {
                a += x.len_utf8();
            } else if y.is_whitespace() {
                b += y.len_utf8();
            } else {
                // typstyle can also add/remove punctuation (e.g. a trailing
                // comma). Resynchronize locally, never run quadratic diff.
                let left = old[a..]
                    .chars()
                    .take(32)
                    .take_while(|&c| c != y)
                    .map(char::len_utf8)
                    .sum::<usize>();
                let right = new[b..]
                    .chars()
                    .take(32)
                    .take_while(|&c| c != x)
                    .map(char::len_utf8)
                    .sum::<usize>();
                if left <= right && old[a + left..].starts_with(y) {
                    a += left;
                } else if new[b + right..].starts_with(x) {
                    b += right;
                } else {
                    a += x.len_utf8();
                    b += y.len_utf8();
                }
            }
            if a <= range.end && b <= new.len() - suffix {
                anchors.push((a, b));
            }
        }
        anchors.push((range.end, new.len() - suffix));
        Some(Self {
            range,
            insert: insert.to_owned(),
            anchors,
        })
    }

    fn map(&self, offset: usize) -> usize {
        if offset < self.range.start {
            return offset;
        }
        if offset >= self.range.end {
            return self.range.start + self.insert.len() + (offset - self.range.end);
        }
        let i = self.anchors.partition_point(|&(old, _)| old <= offset);
        let (before, after) = self.anchors[i - 1];
        let limit = self.anchors[i].1;
        let new = (after + offset - before).min(limit);
        self.range.start
            + self
                .insert
                .floor_char_boundary(new.saturating_sub(self.range.start).min(self.insert.len()))
    }
}

fn format(text: Rope) -> Result<Option<Change>, ()> {
    let old = text.to_string();
    let new = Typstyle::default()
        .format_text(old.clone())
        .render()
        .map_err(|e| {
            tracing::warn!(error=%e,"Typst formatting failed");
        })?;
    Ok(Change::between(&old, &new))
}

fn can_apply(requested: FileRev, current: FileRev, composing: bool) -> bool {
    requested == current && !composing
}

impl EditorView {
    pub fn set_format_on_save(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.format.on_save = enabled;
        cx.notify();
    }
    pub fn format_on_save(&self) -> bool {
        self.format.on_save
    }
    pub fn format_status(&self) -> FormatStatus {
        self.format.status
    }

    /// Returns false during composition. Otherwise subscribe to SaveReady
    /// before calling. A stale result is reported via format_status().
    pub fn request_save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_composing(cx) {
            return false;
        }
        if self.format.on_save {
            self.start_format(true, window, cx);
        } else {
            self.emit_save(cx);
        }
        true
    }
    pub fn format_document(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_composing(cx) {
            return false;
        }
        self.start_format(false, window, cx);
        true
    }
    fn emit_save(&self, cx: &mut Context<Self>) {
        cx.emit(SaveReady {
            file_id: self.id,
            rev: self.rev,
            text: self.snapshot(),
        });
    }
    fn start_format(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.ide.dismiss();
        self.format.save |= save;
        self.format.status = FormatStatus::Running;
        self.format.serial += 1;
        let serial = self.format.serial;
        let rev = self.rev;
        let snapshot = self.snapshot();
        let work = cx.background_spawn(async move {
            std::panic::catch_unwind(|| format(snapshot)).unwrap_or(Err(()))
        });
        self.format.task = Some(cx.spawn_in(window, async move |view, cx| {
            let result = work.await;
            let _ = view.update_in(cx, |this, window, cx| {
                if this.format.serial != serial {
                    return;
                }
                let save = std::mem::take(&mut this.format.save);
                if !can_apply(rev, this.rev, this.is_composing(cx)) {
                    this.format.status = FormatStatus::Stale;
                    cx.notify();
                    return;
                }
                this.format.status = if result.is_err() {
                    FormatStatus::Failed
                } else {
                    FormatStatus::Idle
                };
                if let Ok(Some(change)) = result {
                    this.format.applying = true;
                    this.input.update(cx, |s, cx| {
                        let selections = s
                            .selections()
                            .into_iter()
                            .map(|(r, rev)| (change.map(r.start)..change.map(r.end), rev))
                            .collect();
                        let h = s
                            .line_height()
                            .map(|h| f64::from(f32::from(h)))
                            .unwrap_or(22.)
                            .max(1.);
                        let y = s.scroll_y_f64();
                        let row = (-y / h).floor() as usize;
                        let anchor =
                            change.map(s.display_map().display_row_column_to_offset(row, 0));
                        s.replace_ranges([(change.range, change.insert)], window, cx);
                        s.set_selections(selections, cx);
                        let target = s.display_map().offset_to_display_row(anchor, false);
                        s.set_scroll_y_f64(y + (row as f64 - target as f64) * h, cx);
                    });
                    cx.defer_in(window, |this, _, _| this.format.applying = false);
                }
                // InputEditsEvent is queued by replace_ranges and must cross
                // the VFS boundary before the shell receives SaveReady.
                if save {
                    cx.defer_in(window, move |this, _, cx| {
                        if this.format.serial == serial {
                            this.emit_save(cx);
                        }
                    });
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_format_preserves_reversed_unicode_selection() {
        let old = "#let a=1\n#let b=2\n中文🙂\n#let c=3";
        let change = format(Rope::from(old)).unwrap().unwrap();
        let mut new = old.to_owned();
        new.replace_range(change.range.clone(), &change.insert);
        assert!(new.contains("#let a = 1"));
        let head = old.find('中').unwrap();
        let anchor = head + "中文🙂".len();
        assert_eq!(&new[change.map(head)..change.map(anchor)], "中文🙂");
        assert!(format(Rope::from(new.as_str())).unwrap().is_none());
    }

    #[test]
    fn stale_and_marked_text_are_never_overwritten() {
        assert!(can_apply(FileRev(2), FileRev(2), false));
        assert!(!can_apply(FileRev(2), FileRev(3), false));
        assert!(!can_apply(FileRev(2), FileRev(2), true));
    }

    #[test]
    fn syntax_error_keeps_original() {
        let original = Rope::from("#let broken = (");
        assert!(format(original.clone()).is_err());
        assert_eq!(original.to_string(), "#let broken = (");
    }
}
