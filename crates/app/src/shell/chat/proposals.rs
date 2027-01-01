//! All edit coordinates refer to the same snapshot captured at send time.
//! Matching and minimal-span calculation stay on the worker; GPUI verifies
//! the editor identity and revision once more before publishing review hunks.
use super::*;
pub(super) struct Target {
    pub editor: WeakEntity<EditorView>,
    pub rev: FileRev,
    pub path: PathBuf,
    pub snapshot: Rope,
}
pub(super) struct Proposal {
    pub old: Option<String>,
    pub start: Option<usize>,
    pub end: Option<usize>,
    pub replacement: String,
}
impl Proposal {
    fn resolve(self, source: &str, id: u64) -> Option<InlineDiffHunk> {
        let mut range = match (self.start, self.end, self.old.as_deref()) {
            (Some(a), Some(b), old) => {
                let actual = source.get(a..b)?;
                if old.is_some_and(|s| s != actual) {
                    return None;
                }
                a..b
            }
            (None, None, Some(old)) if old == source => 0..source.len(),
            (None, None, Some(old)) if !old.is_empty() => {
                let at = source.find(old)?;
                if source.rfind(old)? != at {
                    return None;
                }
                at..at + old.len()
            }
            _ => return None,
        };
        let mut inserted = self.replacement;
        if range == (0..source.len()) && self.start.is_none() {
            let prefix = source
                .chars()
                .zip(inserted.chars())
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a.len_utf8())
                .sum::<usize>();
            let suffix = source[prefix..]
                .chars()
                .rev()
                .zip(inserted[prefix..].chars().rev())
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a.len_utf8())
                .sum::<usize>();
            range = prefix..source.len() - suffix;
            inserted.truncate(inserted.len() - suffix);
            inserted.drain(..prefix);
        }
        (source[range.clone()] != inserted).then_some(InlineDiffHunk {
            id,
            replace_utf8: range,
            inserted,
        })
    }
}

impl Workbench {
    pub(super) fn resolve_proposals(
        &mut self,
        turn: usize,
        target: Target,
        proposals: Vec<Proposal>,
        w: &Window,
        cx: &mut Cx,
    ) {
        let generation = self.live.generation;
        let expected = proposals.len();
        work(
            w,
            cx,
            move || {
                let source = target.snapshot.to_string();
                proposals
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, p)| p.resolve(&source, i as u64 + 1))
                    .collect::<Vec<_>>()
            },
            move |s, hunks, _, cx| {
                if s.live.generation != generation {
                    return;
                }
                let mut published = false;
                let installed = target.editor.upgrade().is_some_and(|e| {
                    if e.read(cx).revision() != target.rev
                        || e.read(cx).inline_diff_count() != 0
                        || hunks.is_empty()
                    {
                        return false;
                    }
                    e.update(cx, |editor, cx| editor.set_inline_diff(hunks, cx));
                    let count = e.read(cx).inline_diff_count();
                    published = count > 0;
                    if published {
                        s.assistant.chat.review_source = Some((target.editor, turn));
                    }
                    count == expected
                });
                if !installed && let Some(msg) = s.assistant.chat.messages.get_mut(turn) {
                    msg.error = Some(s.settings.label(L::SkippedProposal).into());
                    s.notify_assistant(cx);
                }
                if published {
                    cx.notify();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::Proposal;

    #[test]
    fn replacements_require_unique_utf8_matches_and_minimize_whole_files() {
        let propose = |old: &str| Proposal {
            old: Some(old.into()),
            start: None,
            end: None,
            replacement: "甲b乙".into(),
        };
        let h = propose("甲a乙").resolve("甲a乙", 1).unwrap();
        assert_eq!(h.replace_utf8, 3..4);
        assert_eq!(h.inserted, "b");
        assert!(propose("aa").resolve("aaa", 1).is_none());
        assert!(propose("stale").resolve("new", 1).is_none());
        assert!(
            Proposal {
                start: Some(1),
                end: Some(2),
                ..propose("甲")
            }
            .resolve("甲", 1)
            .is_none()
        );
        assert!(
            Proposal {
                start: Some(0),
                end: Some(3),
                ..propose("乙")
            }
            .resolve("甲", 1)
            .is_none()
        );
    }
}
