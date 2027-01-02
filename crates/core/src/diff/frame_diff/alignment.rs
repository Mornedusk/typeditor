use std::{collections::HashSet, time::Instant};

use similar::{Algorithm, DiffOp, DiffTag, capture_diff_deadline, capture_diff_slices_deadline};

use super::Token;

pub(super) fn align_fingerprints(old: &[u128], new: &[u128], deadline: Instant) -> Vec<DiffOp> {
    // Anchor equal physical neighbors before removing unmatchable keys. With
    // repeated page hashes, projecting first can slide an entire equal suffix
    // and make a single replacement look like an insertion and a deletion.
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let prefix_match = (prefix != 0).then_some((0, 0, prefix));
    if prefix == old.len().min(new.len()) {
        return ops_from_matches(old.len(), new.len(), prefix_match);
    }

    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if prefix == 0 && suffix == 0 {
        return align_shared_keys(old, new, deadline, myers);
    }

    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let middle = if prefix == old_end || prefix == new_end {
        Vec::new()
    } else {
        align_shared_keys(
            &old[prefix..old_end],
            &new[prefix..new_end],
            deadline,
            myers,
        )
    };
    let middle_matches = middle.into_iter().filter_map(|op| match op {
        DiffOp::Equal {
            old_index,
            new_index,
            len,
        } => Some((old_index + prefix, new_index + prefix, len)),
        _ => None,
    });
    let suffix_match = (suffix != 0).then_some((old_end, new_end, suffix));
    ops_from_matches(
        old.len(),
        new.len(),
        prefix_match
            .into_iter()
            .chain(middle_matches)
            .chain(suffix_match),
    )
}

fn align_shared_keys(
    old: &[u128],
    new: &[u128],
    deadline: Instant,
    search: fn(&[u128], &[u128], Instant) -> Vec<DiffOp>,
) -> Vec<DiffOp> {
    // Exclude keys that cannot match to keep sparse page and token searches small.
    let project = |keys: &[u128], other: &[u128]| -> (Vec<usize>, Vec<u128>) {
        let other: HashSet<_> = other.iter().copied().collect();
        keys.iter()
            .copied()
            .enumerate()
            .filter(|(_, key)| other.contains(key))
            .unzip()
    };
    let (old_indices, old_keys) = project(old, new);
    if old_indices.is_empty() {
        return ops_from_matches(old.len(), new.len(), []);
    }
    let (new_indices, new_keys) = project(new, old);
    let ops = search(&old_keys, &new_keys, deadline);
    if old_indices.len() == old.len() && new_indices.len() == new.len() {
        return ops;
    }
    let matches = ops
        .into_iter()
        .filter(|op| op.tag() == DiffTag::Equal)
        .flat_map(|op| op.old_range().zip(op.new_range()))
        .map(|(i, j)| (old_indices[i], new_indices[j], 1));
    ops_from_matches(old.len(), new.len(), matches)
}

fn align_reflow(old: &[u128], new: &[u128], deadline: Instant) -> Vec<DiffOp> {
    // A full subsequence attains the match bound even at an expired deadline.
    // Equal-length slices already get this linear fast path from Myers.
    let old_is_shorter = old.len() < new.len();
    let (shorter, longer) = if old_is_shorter {
        (old, new)
    } else {
        (new, old)
    };
    if shorter.len() == longer.len() {
        return myers(old, new, deadline);
    }
    let mut longer = longer.iter().enumerate();
    let matches = shorter.iter().enumerate().map_while(move |(i, key)| {
        let (j, _) = longer.find(|(_, candidate)| *candidate == key)?;
        Some(if old_is_shorter { (i, j, 1) } else { (j, i, 1) })
    });
    if matches.clone().count() == shorter.len() {
        ops_from_matches(old.len(), new.len(), matches)
    } else {
        myers(old, new, deadline)
    }
}

pub(super) fn align_tokens(
    old: &[Token],
    new: &[Token],
    old_page_ends: &[usize],
    new_page_ends: &[usize],
    deadline: Instant,
) -> Vec<DiffOp> {
    let old_keys: Vec<_> = old.iter().map(|token| token.key).collect();
    let new_keys: Vec<_> = new.iter().map(|token| token.key).collect();
    if old_keys == new_keys
        || old.is_empty()
        || new.is_empty()
        || old_page_ends.len().max(new_page_ends.len()) <= 1
    {
        return myers(&old_keys, &new_keys, deadline);
    }

    let page_matches = old_page_ends
        .iter()
        .zip(new_page_ends)
        .scan((0, 0), |(i, j), (&old_end, &new_end)| {
            let ranges = (*i..old_end, *j..new_end);
            (*i, *j) = (old_end, new_end);
            Some(ranges)
        })
        .filter(|(old, new)| !old.is_empty() && !new.is_empty())
        .flat_map(|(old, new)| {
            capture_diff_deadline(
                Algorithm::Myers,
                &old_keys[..],
                old,
                &new_keys[..],
                new,
                Some(deadline),
            )
        })
        .filter_map(|op| match op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => Some((old_index, new_index, len)),
            _ => None,
        });
    let paired = ops_from_matches(old.len(), new.len(), page_matches);
    let paired_count = matched_count(&paired);
    if paired_count == old.len().min(new.len()) {
        return paired;
    }

    // With no key left over on both sides, the paired matches exhaust the
    // maximum possible match count. Reflow only needs a wider search when
    // there are keys still available to match across the page boundaries.
    let edits = || paired.iter().filter(|op| op.tag() != DiffTag::Equal);
    let deleted: HashSet<_> = edits().flat_map(|op| &old_keys[op.old_range()]).collect();
    let may_reflow = edits()
        .flat_map(|op| &new_keys[op.new_range()])
        .any(|key| deleted.contains(key));
    if !may_reflow {
        return paired;
    }

    let whole = align_shared_keys(&old_keys, &new_keys, deadline, align_reflow);
    // Prefer the whole-window matches on ties. A lower count means the
    // deadline left the whole-window result coarser than the paired result.
    if matched_count(&whole) >= paired_count {
        whole
    } else {
        paired
    }
}

fn myers(old: &[u128], new: &[u128], deadline: Instant) -> Vec<DiffOp> {
    capture_diff_slices_deadline(Algorithm::Myers, old, new, Some(deadline))
}

fn matched_count(ops: &[DiffOp]) -> usize {
    ops.iter()
        .filter(|op| op.tag() == DiffTag::Equal)
        .map(|op| op.old_range().len())
        .sum()
}

fn ops_from_matches(
    old_len: usize,
    new_len: usize,
    matches: impl IntoIterator<Item = (usize, usize, usize)>,
) -> Vec<DiffOp> {
    let mut ops = Vec::new();
    let (mut old_index, mut new_index) = (0, 0);
    for (i, j, len) in matches.into_iter().chain([(old_len, new_len, 0)]) {
        match (i - old_index, j - new_index) {
            (0, 0) => {}
            (old_len, 0) => ops.push(DiffOp::Delete {
                old_index,
                new_index,
                old_len,
            }),
            (0, new_len) => ops.push(DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            }),
            (old_len, new_len) => ops.push(DiffOp::Replace {
                old_index,
                new_index,
                old_len,
                new_len,
            }),
        }
        if len == 0 {
            break;
        }
        if let Some(DiffOp::Equal { len: previous, .. }) = ops.last_mut() {
            *previous += len;
        } else {
            ops.push(DiffOp::Equal {
                old_index: i,
                new_index: j,
                len,
            });
        }
        (old_index, new_index) = (i + len, j + len);
    }
    ops
}
