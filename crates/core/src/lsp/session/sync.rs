//! Snapshot synchronization runs on the session thread. Each change uses
//! the coordinates of the snapshot sent immediately before it.
use super::*;
use ropey::LineType::LF_CR;

#[derive(Clone, Copy)]
pub(super) enum SyncKind {
    None,
    Full,
    Incremental,
}

impl SyncKind {
    pub(super) fn parse(sync: &Value) -> Self {
        match sync.get("change").unwrap_or(sync).as_u64() {
            Some(0) => Self::None,
            Some(2) => Self::Incremental,
            // Preserve full snapshots for older servers without a sync kind.
            _ => Self::Full,
        }
    }

    pub(super) fn change(self, old: &Rope, new: &Rope, encoding: Encoding) -> Option<Value> {
        match self {
            Self::None => return None,
            Self::Full => {}
            Self::Incremental => {
                let mut start = common_bytes(old, new, false, old.len().min(new.len()));
                if start == old.len() && start == new.len() {
                    return None;
                }
                // Distinct code points may share leading or trailing bytes.
                while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
                    start -= 1;
                }
                let mut suffix = common_bytes(old, new, true, old.len().min(new.len()) - start);
                while !old.is_char_boundary(old.len() - suffix)
                    || !new.is_char_boundary(new.len() - suffix)
                {
                    suffix -= 1;
                }
                if let Some(change) = delta(old, new, encoding, start, suffix) {
                    return Some(change);
                }
            }
        }
        let mut full = json!({});
        full["text"] = Value::String(new.to_string());
        Some(full)
    }
}

// Compare aligned spans even when the two ropes have different leaf splits.
// Shared leaves cost a pointer comparison. Only the differing span needs a
// byte-by-byte search, and the suffix must never overlap the prefix.
fn common_bytes(old: &Rope, new: &Rope, reverse: bool, limit: usize) -> usize {
    fn chunks(text: &Rope, reverse: bool) -> impl Iterator<Item = &[u8]> {
        let iter = if reverse {
            text.chunks_at(text.len()).0.reversed()
        } else {
            text.chunks()
        };
        iter.map(str::as_bytes).filter(|s| !s.is_empty())
    }
    fn take<'a>(bytes: &mut &'a [u8], n: usize, reverse: bool) -> &'a [u8] {
        if reverse {
            bytes.split_off(bytes.len() - n..)
        } else {
            bytes.split_off(..n)
        }
        .expect("span length bounded by both chunks")
    }
    let mut left = chunks(old, reverse);
    let mut right = chunks(new, reverse);
    let (mut a, mut b): (&[u8], &[u8]) = (&[], &[]);
    let mut matched = 0;
    while matched < limit {
        if a.is_empty() {
            a = left.next().unwrap_or_default();
        }
        if b.is_empty() {
            b = right.next().unwrap_or_default();
        }
        let n = a.len().min(b.len()).min(limit - matched);
        if n == 0 {
            break;
        }
        let x = take(&mut a, n, reverse);
        let y = take(&mut b, n, reverse);
        if !std::ptr::eq(x, y) && x != y {
            let pairs = x.iter().zip(y);
            return matched
                + if reverse {
                    pairs.rev().take_while(|(x, y)| x == y).count()
                } else {
                    pairs.take_while(|(x, y)| x == y).count()
                };
        }
        matched += n;
    }
    matched
}

fn first_ending(text: &Rope) -> Option<&'static str> {
    if text.len_lines(LF_CR) < 2 {
        return None;
    }
    let end = text.line_to_byte_idx(1, LF_CR);
    Some(if text.byte(end - 1) == b'\r' {
        "\r"
    } else if end >= 2 && text.byte(end - 2) == b'\r' {
        "\r\n"
    } else {
        "\n"
    })
}

fn delta(old: &Rope, new: &Rope, encoding: Encoding, start: usize, suffix: usize) -> Option<Value> {
    // Position conversion also rejects boundaries inside a CRLF pair.
    let from = encoding.position(old, start).ok()?;
    if from["line"] == 0
        && let (Some(before), Some(after)) = (first_ending(old), first_ending(new))
        && before != after
    {
        return None;
    }
    let to = encoding.position(old, old.len() - suffix).ok()?;
    let range = json!({"start":from,"end":to});
    let end = new.len() - suffix;
    // Four 20-digit offsets plus the fixed JSON keys fit in 160 bytes.
    // Only small retained spans need an exact comparison including escapes.
    if start + suffix < 160 {
        let saved = [new.slice(..start), new.slice(end..)]
            .iter()
            .map(|s| Value::String(s.to_string()).to_string().len() - 2)
            .sum::<usize>();
        if saved < r#","range":"#.len() + range.to_string().len() {
            return None;
        }
    }
    let mut change = json!({});
    change["range"] = range;
    change["text"] = Value::String(new.slice(start..end).to_string());
    Some(change)
}
