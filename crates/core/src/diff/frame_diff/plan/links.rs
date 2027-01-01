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
    max_ends: Vec<usize>,
}

impl<'a> FileHunks<'a> {
    fn index(&mut self) {
        self.starts
            .sort_by_key(|hunk| (hunk.range.start, hunk.range.end, hunk.source.hunk_id));
        let leaves = self.starts.len().next_power_of_two();
        self.max_ends.resize(leaves * 2, 0);
        for (end, hunk) in self.max_ends[leaves..].iter_mut().zip(&self.starts) {
            *end = hunk.range.end;
        }
        for node in (1..leaves).rev() {
            self.max_ends[node] = self.max_ends[node * 2].max(self.max_ends[node * 2 + 1]);
        }
    }

    fn visit(&self, range: &Range<usize>, mut visitor: impl FnMut(&'a SourceHunkRef, bool)) {
        let end = self
            .starts
            .partition_point(|hunk| hunk.range.start <= range.end);
        self.intersect(
            1,
            0,
            self.max_ends.len() / 2,
            end,
            range.start,
            &mut |hunk| {
                let overlaps = hunk.range.start.max(range.start) < hunk.range.end.min(range.end);
                visitor(hunk.source, overlaps);
            },
        );
    }

    fn intersect(
        &self,
        node: usize,
        start: usize,
        width: usize,
        end: usize,
        target_start: usize,
        visitor: &mut impl FnMut(Hunk<'a>),
    ) {
        if start >= end || self.max_ends[node] < target_start {
            return;
        }
        if width == 1 {
            visitor(self.starts[start]);
            return;
        }
        let half = width / 2;
        self.intersect(node * 2, start, half, end, target_start, visitor);
        self.intersect(node * 2 + 1, start + half, half, end, target_start, visitor);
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

            hunks.visit(&target, |hunk, overlaps| {
                let selected = links.0.entry(path).or_default();
                if !overlaps && selected.has_overlap {
                    return;
                }
                if overlaps && !selected.has_overlap {
                    selected.matches.clear();
                    selected.has_overlap = true;
                }
                selected
                    .matches
                    .entry(hunk.hunk_id)
                    .and_modify(|line| *line = (*line).min(hunk.current_utf8.start))
                    .or_insert(hunk.current_utf8.start);
            });
        }
    }
}

#[derive(Default)]
struct BandLinks<'a>(BTreeMap<&'a Path, PathLinks>);

#[derive(Default)]
struct PathLinks {
    matches: BTreeMap<u64, usize>,
    has_overlap: bool,
}

impl BandLinks<'_> {
    fn finish(self) -> Vec<BandHunkLink> {
        let mut result = Vec::new();
        for (path, links) in self.0 {
            result.extend(links.matches.into_iter().map(|(hunk_id, line_hint_utf8)| {
                BandHunkLink {
                    path: path.to_path_buf(),
                    hunk_id,
                    line_hint_utf8,
                }
            }));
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
    fn source_ranges_match_only_overlaps_and_direct_touches() {
        let path = PathBuf::from("main.typ");
        let hunks = [
            (0..0, 20..20),
            (1..3, 21..23),
            (3..3, 23..23),
            (3..5, 23..25),
            (usize::MAX..usize::MAX, 25..25),
            (5..6, Range { start: 26, end: 25 }),
            (Range { start: 7, end: 6 }, 26..27),
        ]
        .into_iter()
        .enumerate()
        .map(|(id, (baseline_utf8, current_utf8))| SourceHunkRef {
            path: path.clone(),
            hunk_id: id as u64,
            baseline_utf8,
            current_utf8,
        })
        .collect::<Vec<_>>();
        let index = HunkIndex::new(&hunks);
        let matches = |file: &FileHunks<'_>, target| {
            let mut matches = Vec::new();
            file.visit(&target, |hunk, overlaps| {
                matches.push((hunk.hunk_id, overlaps));
            });
            matches
        };
        let before = &index.before[path.as_path()];
        let after = &index.after[path.as_path()];
        assert_eq!(matches(before, 0..0), [(0, false)]);
        assert_eq!(matches(before, 2..2), [(1, false)]);
        assert_eq!(matches(before, 3..3), [(1, false), (2, false), (3, false)]);
        assert_eq!(matches(before, 2..4), [(1, true), (2, false), (3, true)]);
        assert_eq!(matches(before, 5..5), [(3, false)]);
        assert!(matches(before, 6..7).is_empty());
        assert_eq!(matches(before, usize::MAX..usize::MAX), [(4, false)]);
        assert!(matches(after, 2..4).is_empty());
        assert_eq!(matches(after, 24..25), [(3, true), (4, false)]);
        assert!(matches(after, 26..27).is_empty());
    }

    #[test]
    fn cluster_ranges_prefer_half_open_overlaps_to_touches_per_file() {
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
