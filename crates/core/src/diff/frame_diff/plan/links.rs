use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::{Path, PathBuf},
};

use typst_syntax::Span;

use super::{BandHunkLink, Change, SourceHunkRef, SpanResolver, Token};
#[derive(Clone, Copy)]
struct Hunk<'a> {
    range: &'a Range<usize>,
    source: &'a SourceHunkRef,
}

#[derive(Default)]
pub(super) struct HunkIndex<'a> {
    before: HashMap<&'a Path, FileHunks<'a>>,
    after: HashMap<&'a Path, FileHunks<'a>>,
}

impl<'a> HunkIndex<'a> {
    pub(super) fn new(hunks: &'a [SourceHunkRef]) -> Self {
        let mut index = Self::default();
        for hunk in hunks {
            for (side, range) in [
                (&mut index.before, &hunk.baseline_utf8),
                (&mut index.after, &hunk.current_utf8),
            ] {
                if hunk.baseline_utf8.start <= hunk.baseline_utf8.end
                    && hunk.current_utf8.start <= hunk.current_utf8.end
                {
                    side.entry(&hunk.path).or_default().starts.push(Hunk {
                        range,
                        source: hunk,
                    });
                }
            }
        }
        for file in index.before.values_mut().chain(index.after.values_mut()) {
            file.index();
        }
        index
    }
}

pub(super) struct PageLinks<'a, 'b> {
    before: SpanLinks<'a, 'b>,
    after: SpanLinks<'a, 'b>,
}

impl<'a, 'b> HunkIndex<'a> {
    pub(super) fn page(
        &'b self,
        before: SpanResolver<'a>,
        after: SpanResolver<'a>,
    ) -> PageLinks<'a, 'b> {
        PageLinks {
            before: SpanLinks::new(before, &self.before),
            after: SpanLinks::new(after, &self.after),
        }
    }
}

impl PageLinks<'_, '_> {
    pub(super) fn for_change(&mut self, change: &Change) -> Vec<BandHunkLink> {
        let mut links = BandLinks::default();
        if let Some(group) = &change.before {
            self.before.collect(&group.tokens, &mut links);
        }
        if let Some(group) = &change.after {
            self.after.collect(&group.tokens, &mut links);
        }
        links.finish()
    }
}

#[derive(Default)]
struct FileHunks<'a> {
    starts: Vec<Hunk<'a>>,
    ends: Vec<Hunk<'a>>,
    max_ends: Vec<usize>,
}

impl<'a> FileHunks<'a> {
    fn index(&mut self) {
        self.starts
            .sort_by_key(|hunk| (hunk.range.start, hunk.range.end, hunk.source.hunk_id));
        self.ends.clone_from(&self.starts);
        self.ends
            .sort_by_key(|hunk| (hunk.range.end, hunk.range.start, hunk.source.hunk_id));
        let leaves = self.starts.len().next_power_of_two();
        self.max_ends.resize(leaves * 2, 0);
        for (end, hunk) in self.max_ends[leaves..].iter_mut().zip(&self.starts) {
            if !hunk.range.is_empty() {
                *end = hunk.range.end;
            }
        }
        for node in (1..leaves).rev() {
            self.max_ends[node] = self.max_ends[node * 2].max(self.max_ends[node * 2 + 1]);
        }
    }

    fn visit(&self, range: &Range<usize>, mut visitor: impl FnMut(&'a SourceHunkRef)) {
        if range.is_empty() {
            return;
        }
        let end = self
            .starts
            .partition_point(|hunk| hunk.range.start < range.end);
        self.overlap(
            1,
            0,
            self.max_ends.len() / 2,
            end,
            range.start,
            &mut visitor,
        );
    }

    fn overlap(
        &self,
        node: usize,
        start: usize,
        width: usize,
        end: usize,
        target_start: usize,
        visitor: &mut impl FnMut(&'a SourceHunkRef),
    ) {
        if start >= end || self.max_ends[node] <= target_start {
            return;
        }
        if width == 1 {
            visitor(self.starts[start].source);
            return;
        }
        let half = width / 2;
        self.overlap(node * 2, start, half, end, target_start, visitor);
        self.overlap(node * 2 + 1, start + half, half, end, target_start, visitor);
    }

    fn nearest(&self, range: &Range<usize>) -> Option<(usize, &'a SourceHunkRef)> {
        let left = self
            .ends
            .partition_point(|hunk| hunk.range.end <= range.start);
        let right = self
            .starts
            .partition_point(|hunk| hunk.range.start < range.start);
        let mut best = [
            left.checked_sub(1).and_then(|i| self.ends.get(i)),
            self.starts.get(right),
        ]
        .into_iter()
        .flatten()
        .map(|hunk| {
            let distance = range
                .start
                .saturating_sub(hunk.range.end)
                .max(hunk.range.start.saturating_sub(range.end));
            (distance, hunk.source)
        })
        .min_by_key(|&candidate| fallback_order(candidate));
        if range.is_empty()
            && let Some(end) = range.start.checked_add(1)
        {
            self.visit(&(range.start..end), |hunk| {
                let candidate = (0, hunk);
                if best.is_none_or(|old| fallback_order(candidate) < fallback_order(old)) {
                    best = Some(candidate);
                }
            });
        }
        best
    }
}

struct SpanLinks<'a, 'b> {
    resolver: SpanResolver<'a>,
    hunks: &'b HashMap<&'a Path, FileHunks<'a>>,
    resolved: HashMap<Span, Option<(PathBuf, Range<usize>)>>,
}

impl<'a, 'b> SpanLinks<'a, 'b> {
    fn new(resolver: SpanResolver<'a>, hunks: &'b HashMap<&'a Path, FileHunks<'a>>) -> Self {
        Self {
            resolver,
            hunks,
            resolved: HashMap::new(),
        }
    }

    fn collect(&mut self, tokens: &[Token], links: &mut BandLinks<'a>) {
        if self.hunks.is_empty() {
            return;
        }
        for token in tokens.iter().filter(|token| !token.span.is_detached()) {
            let Some((path, range)) = self
                .resolved
                .entry(token.span)
                .or_insert_with(|| (self.resolver)(token.span))
            else {
                continue;
            };
            let Some((&path, hunks)) = self.hunks.get_key_value(path.as_path()) else {
                continue;
            };
            if range.start > range.end {
                continue;
            }
            let target = match &token.cluster {
                Some(cluster)
                    if cluster.start < cluster.end && cluster.end <= range.end - range.start =>
                {
                    range.start + cluster.start..range.start + cluster.end
                }
                _ => range.clone(),
            };

            let selected = links.0.entry(path).or_default();
            hunks.visit(&target, |hunk| {
                selected
                    .exact
                    .entry(hunk.hunk_id)
                    .and_modify(|line| *line = (*line).min(hunk.current_utf8.start))
                    .or_insert(hunk.current_utf8.start);
            });
            if selected.exact.is_empty()
                && let Some(candidate) = hunks.nearest(&target)
                && selected
                    .nearest
                    .is_none_or(|old| fallback_order(candidate) < fallback_order(old))
            {
                selected.nearest = Some(candidate);
            }
        }
    }
}

fn fallback_order((distance, hunk): (usize, &SourceHunkRef)) -> (usize, usize, u64) {
    (distance, hunk.current_utf8.start, hunk.hunk_id)
}

#[derive(Default)]
struct BandLinks<'a>(BTreeMap<&'a Path, PathLinks<'a>>);

#[derive(Default)]
struct PathLinks<'a> {
    exact: BTreeMap<u64, usize>,
    nearest: Option<(usize, &'a SourceHunkRef)>,
}

impl BandLinks<'_> {
    fn finish(self) -> Vec<BandHunkLink> {
        let mut result = Vec::new();
        for (path, mut links) in self.0 {
            if links.exact.is_empty()
                && let Some((_, fallback)) = links.nearest
            {
                links
                    .exact
                    .insert(fallback.hunk_id, fallback.current_utf8.start);
            }
            result.extend(
                links
                    .exact
                    .into_iter()
                    .map(|(hunk_id, line_hint_utf8)| BandHunkLink {
                        path: path.to_path_buf(),
                        hunk_id,
                        line_hint_utf8,
                    }),
            );
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::frame_diff::{RectPt, VisualMark, VisualMarkKind};
    use typst_syntax::Source;

    #[test]
    fn cluster_ranges_link_exact_half_open_hunks_and_fallback_per_file() {
        let a = PathBuf::from("a.typ");
        let b = PathBuf::from("b.typ");
        let hunks = [
            SourceHunkRef {
                path: a.clone(),
                hunk_id: 1,
                baseline_utf8: 6..10,
                current_utf8: 20..24,
            },
            SourceHunkRef {
                path: a.clone(),
                hunk_id: 2,
                baseline_utf8: 10..13,
                current_utf8: 24..24,
            },
            SourceHunkRef {
                path: a.clone(),
                hunk_id: 2,
                baseline_utf8: 10..13,
                current_utf8: 23..23,
            },
            SourceHunkRef {
                path: b.clone(),
                hunk_id: 2,
                baseline_utf8: 3..12,
                current_utf8: 7..8,
            },
        ];
        let index = HunkIndex::new(&hunks);
        let source = Source::detached("text");
        let root = source.root().span();
        let child = source.root().children().next().expect("text node").span();
        let resolver = |span| {
            if span == root {
                Some((a.clone(), 6..16))
            } else {
                Some((b.clone(), 11..11))
            }
        };
        let mut old = SpanLinks::new(&resolver, &index.before);
        let mut glyph = Token {
            key: 0,
            page: 0,
            span: root,
            cluster: None,
            mark: VisualMark {
                kind: VisualMarkKind::Glyph,
                rect_pt: RectPt {
                    x: 0.0,
                    y: 0.0,
                    width: 4.0,
                    height: 10.0,
                },
            },
        };
        glyph.cluster = Some(4..7);
        let mut links = BandLinks::default();
        old.collect(&[glyph.clone(), glyph.clone()], &mut links);
        glyph.span = child;
        glyph.cluster = Some(9..11);
        old.collect(&[glyph], &mut links);
        assert_eq!(
            links.finish(),
            [
                BandHunkLink {
                    path: a,
                    hunk_id: 2,
                    line_hint_utf8: 23
                },
                BandHunkLink {
                    path: b,
                    hunk_id: 2,
                    line_hint_utf8: 7
                },
            ]
        );
    }
}
