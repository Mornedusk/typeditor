//! Implicit treap indexed by logical lines. Unknown intervals occupy one
//! node, regardless of document size. Measured groups retain numbers only:
//! scrolling must not pin glyph buffers, display lists or images.
use super::{Range, Rope, RopeExt};

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(super) struct Metrics {
    pub lines: usize,
    pub bytes: usize,
    pub rows: usize,
    pub height: f64,
    pub width: f32,
}

impl std::ops::Add for Metrics {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            lines: self.lines + other.lines,
            bytes: self.bytes + other.bytes,
            rows: self.rows + other.rows,
            height: self.height + other.height,
            width: self.width.max(other.width),
        }
    }
}

type Link = Option<Box<Node>>;

struct Node {
    rank: u64,
    before: Link,
    after: Link,
    run: Metrics,
    total: Metrics,
    estimated: bool,
}

fn sum(link: &Link) -> Metrics {
    link.as_ref().map_or(Metrics::default(), |n| n.total)
}

impl Node {
    fn update(mut self: Box<Self>) -> Link {
        self.total = sum(&self.before) + self.run + sum(&self.after);
        Some(self)
    }
}

fn join(left: Link, right: Link) -> Link {
    match (left, right) {
        (None, tree) | (tree, None) => tree,
        (Some(mut a), Some(b)) if a.rank > b.rank => {
            a.after = join(a.after.take(), Some(b));
            a.update()
        }
        (Some(a), Some(mut b)) => {
            b.before = join(Some(a), b.before.take());
            b.update()
        }
    }
}

#[derive(Default)]
pub(super) struct RowTree {
    #[cfg(test)]
    pub resets: usize,
    #[cfg(test)]
    pub edits: Vec<std::time::Duration>,
    #[cfg(test)]
    pub split_visits: usize,
    root: Link,
    step: f64,
    seed: u64,
}

impl RowTree {
    pub fn reset(&mut self, text: &Rope, step: f64) {
        #[cfg(test)]
        {
            self.resets += 1;
        }
        self.step = step;
        self.root = self.estimate(text, 0..text.lines_len());
    }

    pub fn total(&self) -> Metrics {
        sum(&self.root)
    }

    fn leaf(&mut self, run: Metrics, estimated: bool) -> Link {
        if run.lines == 0 {
            return None;
        }
        // SplitMix64 keeps sequential append and reverse scrolling balanced.
        self.seed = self.seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut rank = self.seed;
        rank = (rank ^ (rank >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        rank = (rank ^ (rank >> 27)).wrapping_mul(0x94d049bb133111eb);
        Some(Box::new(Node {
            rank: rank ^ (rank >> 31),
            before: None,
            after: None,
            run,
            total: run,
            estimated,
        }))
    }

    fn estimate(&mut self, text: &Rope, lines: Range<usize>) -> Link {
        let bytes = text.line_start_offset(lines.end) - text.line_start_offset(lines.start);
        self.leaf(
            Metrics {
                lines: lines.len(),
                bytes,
                rows: lines.len(),
                height: self.step * lines.len() as f64,
                width: 0.,
            },
            true,
        )
    }

    fn split(&mut self, tree: Link, base: usize, at: usize, text: &Rope) -> (Link, Link) {
        let Some(mut node) = tree else {
            return (None, None);
        };
        #[cfg(test)]
        {
            self.split_visits += 1;
        }
        let start = base + sum(&node.before).lines;
        let end = start + node.run.lines;
        if at <= start {
            let (left, rest) = self.split(node.before.take(), base, at, text);
            (left, join(rest, node.update()))
        } else if at >= end {
            let (rest, right) = self.split(node.after.take(), end, at, text);
            (join(node.update(), rest), right)
        } else {
            // A split through a multiline measurement invalidates both
            // parts. Only edits and changed concealment can do this.
            (
                join(node.before.take(), self.estimate(text, start..at)),
                join(self.estimate(text, at..end), node.after.take()),
            )
        }
    }

    fn splice(&mut self, text: &Rope, lines: Range<usize>, replacement: Link) {
        let tree = self.root.take();
        let (left, rest) = self.split(tree, 0, lines.start, text);
        let (_, right) = self.split(rest, lines.start, lines.end, text);
        self.root = join(join(left, replacement), right);
    }

    pub fn measure(&mut self, text: &Rope, start: usize, run: Metrics) {
        let replacement = self.leaf(run, false);
        self.splice(text, start..start + run.lines, replacement);
    }

    pub fn forget(&mut self, text: &Rope, lines: Range<usize>) {
        let replacement = self.estimate(text, lines.clone());
        self.splice(text, lines, replacement);
    }

    pub fn edit(&mut self, old: &Rope, replaced: Range<usize>, new: &Rope) -> Range<usize> {
        #[cfg(test)]
        let timer = std::time::Instant::now();
        let start = old.offset_to_point(replaced.start).row;
        let last = old.offset_to_point(replaced.end);
        let inserted_end = new.len() - (old.len() - replaced.end);
        // At a line boundary the entire following line survives if the
        // replacement also ends at a boundary (including whole-line paste).
        let intact = last.column == 0 && new.offset_to_point(inserted_end).column == 0;
        let end = last.row + usize::from(!intact);
        let suffix = old.lines_len() - end;
        let replacement = self.estimate(new, start..new.lines_len() - suffix);
        self.splice(old, start..end, replacement);
        #[cfg(test)]
        self.edits.push(timer.elapsed());
        start..end
    }

    /// Prefix before the group containing a line or a document y. The rope's
    /// LF index resolves byte lengths inside a compressed estimate.
    fn prefix(&self, text: &Rope, by: impl Fn(Metrics) -> f64, per_line: f64) -> Metrics {
        let mut prefix = Metrics::default();
        let mut tree = self.root.as_deref();
        while let Some(node) = tree {
            let start = prefix + sum(&node.before);
            let end = start + node.run;
            if by(start) < 0. {
                tree = node.before.as_deref();
            } else if by(end) >= 0. {
                prefix = end;
                tree = node.after.as_deref();
            } else {
                if !node.estimated {
                    return start;
                }
                let lines = ((by(start) / per_line).floor() as usize).min(node.run.lines - 1);
                return start
                    + Metrics {
                        lines,
                        rows: lines,
                        height: self.step * lines as f64,
                        width: 0.,
                        bytes: text.line_start_offset(start.lines + lines) - start.bytes,
                    };
            }
        }
        prefix
    }

    pub fn line(&self, text: &Rope, line: usize) -> Metrics {
        self.prefix(text, |p| line as f64 - p.lines as f64, 1.)
    }

    pub fn row(&self, text: &Rope, row: usize) -> Metrics {
        self.prefix(text, |p| row as f64 - p.rows as f64, 1.)
    }

    pub fn y(&self, text: &Rope, y: f64) -> Metrics {
        self.prefix(text, |p| y.max(0.) - p.height, self.step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_lines_and_fractional_heights_keep_source_prefixes() {
        let text = Rope::from("aa\n中\nb\nc\n");
        let mut rows = RowTree::default();
        rows.reset(&text, 20.25);
        rows.measure(
            &text,
            1,
            Metrics {
                lines: 3,
                rows: 2,
                bytes: 8,
                height: 56.625,
                width: 250.,
            },
        );
        assert_eq!(rows.line(&text, 3).bytes, 3);
        assert_eq!(rows.y(&text, 76.874).lines, 1);
        assert_eq!(rows.y(&text, 76.875).lines, 4);
        assert_eq!(rows.line(&text, 4).rows, 3);
        assert_eq!(rows.total().bytes, text.len());
        rows.forget(&text, 1..4);
        assert_eq!(rows.total().height, 5. * 20.25);
        assert_eq!(rows.total().width, 0.);
    }

    #[test]
    fn suffix_is_rebased_by_edit_without_discarding_measurements() {
        let old = Rope::from("a\nxy\nz\nend");
        let new = Rope::from("α\nβ\nxy\nz\nend");
        let mut rows = RowTree::default();
        rows.reset(&old, 20.);
        rows.measure(
            &old,
            3,
            Metrics {
                lines: 1,
                rows: 3,
                bytes: 3,
                height: 80.,
                width: 400.,
            },
        );
        rows.edit(&old, 0..1, &new);
        assert_eq!(rows.total().height, 160.);
        assert_eq!(rows.y(&new, 145.).bytes, new.len() - 3);
        rows.edit(&new, 0..5, &old);
        assert_eq!(rows.total().bytes, old.len());
        assert_eq!(rows.line(&old, 3).height, 60.);
        assert_eq!(rows.total().height, 140.);
    }

    #[test]
    fn deep_random_access_measures_only_touched_lines() {
        let text = Rope::from("中\n".repeat(100_000).as_str());
        let mut rows = RowTree::default();
        rows.reset(&text, 21.5);
        let mut heights = vec![21.5; text.lines_len()];
        for i in 0..500 {
            let line = i * 7919 % 100_000;
            let height = (i % 10 + 1) as f64 * 21.5;
            heights[line] = height;
            rows.measure(
                &text,
                line,
                Metrics {
                    lines: 1,
                    rows: i % 10 + 1,
                    bytes: 4,
                    height,
                    width: 10.,
                },
            );
        }
        let mut height = 0.;
        for (line, step) in heights.into_iter().enumerate() {
            if line % 97 == 0 {
                let prefix = rows.y(&text, height + 0.125);
                assert_eq!(prefix.lines, line);
                assert_eq!(prefix.height, height);
                assert_eq!(prefix.bytes, line * 4);
            }
            height += step;
        }
        assert_eq!(rows.total().height, height);
    }
}
