//! A treap of slices of immutable scan results. Splitting a run shares the
//! backing vector. A suffix translation touches just its root, even when
//! there are hundreds of thousands of hits beyond the edit.
use super::{Arc, Range};
use std::hash::{BuildHasher, Hasher, RandomState};

type Link = Option<Box<Run>>;

#[derive(Default)]
pub(in crate::view) struct Index(Link);

struct Run {
    data: Arc<Vec<Range<usize>>>,
    slice: Range<usize>,
    left: Link,
    right: Link,
    priority: u64,
    count: usize,
    offset: isize,
    // Included in offset, still to be applied to both descendants.
    lazy: isize,
}

fn count(tree: &Link) -> usize {
    tree.as_ref().map_or(0, |node| node.count)
}

fn translate(tree: &mut Link, delta: isize) {
    if let Some(node) = tree {
        node.offset += delta;
        node.lazy += delta;
    }
}

fn shifted(r: &Range<usize>, delta: isize) -> Range<usize> {
    r.start.strict_add_signed(delta)..r.end.strict_add_signed(delta)
}

impl Run {
    fn new(data: Arc<Vec<Range<usize>>>, slice: Range<usize>, offset: isize) -> Link {
        (!slice.is_empty()).then(|| {
            Box::new(Self {
                data,
                count: slice.len(),
                slice,
                left: None,
                right: None,
                priority: RandomState::new().build_hasher().finish(),
                offset,
                lazy: 0,
            })
        })
    }

    fn push(&mut self) {
        translate(&mut self.left, self.lazy);
        translate(&mut self.right, self.lazy);
        self.lazy = 0;
    }

    fn update(mut self: Box<Self>) -> Link {
        self.count = count(&self.left) + self.slice.len() + count(&self.right);
        Some(self)
    }
}

fn join(a: Link, b: Link) -> Link {
    match (a, b) {
        (None, tree) | (tree, None) => tree,
        (Some(mut a), Some(b)) if a.priority > b.priority => {
            a.push();
            a.right = join(a.right.take(), Some(b));
            a.update()
        }
        (Some(a), Some(mut b)) => {
            b.push();
            b.left = join(Some(a), b.left.take());
            b.update()
        }
    }
}

fn split(tree: Link, at: usize) -> (Link, Link) {
    // Repeated edits between the same two hits land exactly on a run
    // boundary. Leave translated subtrees intact in that case.
    if at == 0 {
        return (None, tree);
    }
    let Some(mut node) = tree else {
        return (None, None);
    };
    if at == node.count {
        return (Some(node), None);
    }
    node.push();
    let first = count(&node.left);
    let end = first + node.slice.len();
    if at <= first {
        let (left, rest) = split(node.left.take(), at);
        (left, join(rest, node.update()))
    } else if at >= end {
        let (rest, right) = split(node.right.take(), at - end);
        (join(node.update(), rest), right)
    } else {
        let mid = node.slice.start + (at - first);
        let left = Run::new(node.data.clone(), node.slice.start..mid, node.offset);
        let right = Run::new(node.data, mid..node.slice.end, node.offset);
        (join(node.left, left), join(right, node.right))
    }
}

impl From<Vec<Range<usize>>> for Index {
    fn from(data: Vec<Range<usize>>) -> Self {
        // A pending regex scan splices out intersecting hits without
        // inserting any. Do not allocate a backing Arc for that empty run.
        if data.is_empty() {
            return Self::default();
        }
        let len = data.len();
        Self(Run::new(Arc::new(data), 0..len, 0))
    }
}

impl Index {
    pub(super) fn splice(&mut self, range: Range<usize>, fresh: Vec<Range<usize>>, delta: isize) {
        let (left, rest) = split(self.0.take(), range.start);
        let (_, mut right) = split(rest, range.len());
        translate(&mut right, delta);
        self.0 = join(join(left, Self::from(fresh).0), right);
    }

    pub(in crate::view) fn len(&self) -> usize {
        count(&self.0)
    }

    pub(in crate::view) fn get(&self, mut i: usize) -> Option<Range<usize>> {
        let mut tree = self.0.as_deref();
        let mut delta = 0;
        while let Some(node) = tree {
            let first = count(&node.left);
            if i < first {
                tree = node.left.as_deref();
            } else if i >= first + node.slice.len() {
                i -= first + node.slice.len();
                tree = node.right.as_deref();
            } else {
                let r = &node.data[node.slice.start + (i - first)];
                return Some(shifted(r, delta + node.offset));
            }
            delta += node.lazy;
        }
        None
    }

    pub(in crate::view) fn partition_point(&self, before: impl Fn(&Range<usize>) -> bool) -> usize {
        let mut tree = self.0.as_deref();
        let mut delta = 0;
        let mut base = 0;
        while let Some(node) = tree {
            let slice = &node.data[node.slice.clone()];
            let test = |r: &Range<usize>| before(&shifted(r, delta + node.offset));
            if !test(&slice[0]) {
                tree = node.left.as_deref();
            } else if test(&slice[slice.len() - 1]) {
                base += count(&node.left) + slice.len();
                tree = node.right.as_deref();
            } else {
                return base + count(&node.left) + slice.partition_point(test);
            }
            delta += node.lazy;
        }
        base
    }
}
