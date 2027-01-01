use std::{iter::Peekable, str::SplitInclusive};

use super::checkpoint::FILE_TEXT_LIMIT;

type PatchLines<'a> = Peekable<SplitInclusive<'a, char>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Unspecified,
    Existing,
    AddedByMode,
    Added,
    Deleted,
}

/// Recover the old text by matching the patch's new side at its declared positions.
/// `Some(None)` requires a validated `--- /dev/null` header and an empty old side.
/// Outer `None` means the baseline is unproven.
pub(super) fn baseline(current: Option<&str>, patch: &str) -> Option<Option<String>> {
    let mut patch = patch.split_inclusive('\n').peekable();
    let kind = file_kind(&mut patch)?;
    let missing = current.is_none();
    let current = current.unwrap_or_default();
    if current.len() as u64 > FILE_TEXT_LIMIT
        || (missing
            && matches!(
                kind,
                FileKind::AddedByMode | FileKind::Added | FileKind::Existing
            ))
        || (!missing && kind == FileKind::Deleted)
    {
        return None;
    }

    let mut current = current.split_inclusive('\n');
    let mut original = String::new();
    let mut old_end = 0usize;
    let mut new_end = 0usize;
    let mut first = true;
    while let Some(line) = patch.next() {
        let (old, new) = hunk_ranges(header(line)?)?;
        let gap = new.start.checked_sub(new_end)?;
        if old.start.checked_sub(old_end)? != gap {
            return None;
        }
        first = false;
        for _ in 0..gap {
            append(&mut original, current.next()?)?;
        }
        reverse_hunk(
            &mut patch,
            &mut current,
            &mut original,
            old.count,
            new.count,
        )?;
        old_end = old.start.checked_add(old.count)?;
        new_end = new.start.checked_add(new.count)?;
    }
    if first {
        return None;
    }
    for line in current {
        append(&mut original, line)?;
    }

    match kind {
        FileKind::Added if original.is_empty() => Some(None),
        FileKind::Added | FileKind::AddedByMode if !original.is_empty() => None,
        _ => Some(Some(original)),
    }
}

fn reverse_hunk<'a>(
    patch: &mut PatchLines<'_>,
    current: &mut impl Iterator<Item = &'a str>,
    original: &mut String,
    mut old: usize,
    mut new: usize,
) -> Option<()> {
    let mut changed = false;
    while old != 0 || new != 0 {
        let line = patch.next()?;
        let (prefix, mut text) = line.split_at_checked(1)?;
        if !matches!(prefix, " " | "-" | "+") || !text.ends_with('\n') {
            return None;
        }
        if patch
            .next_if(|line| header(line) == Some("\\ No newline at end of file"))
            .is_some()
        {
            // The LF frames the patch record. A preceding CR can be file data.
            text = text.strip_suffix('\n')?;
            if text.is_empty() {
                return None;
            }
        }
        if prefix != "-" {
            new = new.checked_sub(1)?;
            if current.next()? != text {
                return None;
            }
        }
        if prefix != "+" {
            old = old.checked_sub(1)?;
            append(original, text)?;
        }
        changed |= prefix != " ";
    }
    changed.then_some(())
}

fn append(original: &mut String, line: &str) -> Option<()> {
    // A record with no LF can only be the final line on this side of the diff.
    if (!original.is_empty() && !original.ends_with('\n'))
        || line.len() as u64 > FILE_TEXT_LIMIT - original.len() as u64
    {
        return None;
    }
    original.push_str(line);
    Some(())
}

fn header(line: &str) -> Option<&str> {
    let line = line.strip_suffix('\n')?;
    Some(line.strip_suffix('\r').unwrap_or(line))
}

struct Range {
    start: usize,
    count: usize,
}

fn hunk_ranges(header: &str) -> Option<(Range, Range)> {
    let (old, rest) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, section) = rest.split_once(" @@")?;
    if !section.is_empty() && !section.starts_with(' ') {
        return None;
    }
    Some((range(old)?, range(new)?))
}

fn range(value: &str) -> Option<Range> {
    let (start, count) = value.split_once(',').unwrap_or((value, "1"));
    let count = decimal(count)?;
    let start = decimal(start)?.checked_sub(usize::from(count != 0))?;
    start.checked_add(count)?;
    Some(Range { start, count })
}

fn decimal(value: &str) -> Option<usize> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn file_kind(patch: &mut PatchLines<'_>) -> Option<FileKind> {
    let mut kind = FileKind::Unspecified;
    let git = match take_header(patch, "diff --git ") {
        Some(names) => Some(git_paths(names)?),
        None => None,
    };
    if git.is_some() {
        if let Some(mode) = take_header(patch, "new file mode ") {
            validate_mode(mode)?;
            kind = FileKind::Added;
        } else if let Some(mode) = take_header(patch, "deleted file mode ") {
            validate_mode(mode)?;
            kind = FileKind::Deleted;
        } else if let Some(mode) = take_header(patch, "old mode ") {
            validate_mode(mode)?;
            validate_mode(take_header(patch, "new mode ")?)?;
            kind = FileKind::Existing;
        }
        if let Some(index) = take_header(patch, "index ") {
            let (oids, mode) = index.split_once(' ').unwrap_or((index, ""));
            let (old, new) = oids.split_once("..")?;
            for oid in [old, new] {
                if oid.is_empty() || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return None;
                }
            }
            if index.contains(' ') {
                validate_mode(mode)?;
            }
        }
    }
    if let Some(old) = take_header(patch, "--- ") {
        let old = file_label(old)?;
        let new = file_label(take_header(patch, "+++ ")?)?;
        let pair = match (old == "/dev/null", new == "/dev/null") {
            (true, true) => return None,
            (true, false) => FileKind::Added,
            (false, true) => FileKind::Deleted,
            (false, false) => FileKind::Existing,
        };
        if kind != FileKind::Unspecified && kind != pair {
            return None;
        }
        if let Some((git_old, git_new)) = git
            && ((pair != FileKind::Added && old != git_old)
                || (pair != FileKind::Deleted && new != git_new))
        {
            return None;
        }
        return Some(pair);
    }
    Some(match kind {
        FileKind::Added => FileKind::AddedByMode,
        _ => kind,
    })
}

fn take_header<'a>(patch: &mut PatchLines<'a>, prefix: &str) -> Option<&'a str> {
    let value = header(patch.peek()?)?.strip_prefix(prefix)?;
    patch.next();
    Some(value)
}

fn validate_mode(mode: &str) -> Option<()> {
    (mode.len() == 6 && mode.bytes().all(|byte| matches!(byte, b'0'..=b'7'))).then_some(())
}

fn file_label(value: &str) -> Option<&str> {
    let path = value.split_once('\t').map_or(value, |(path, _)| path);
    if path.trim().is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    if let Some(quoted) = path.strip_prefix('"') {
        let mut bytes = quoted.strip_suffix('"')?.bytes();
        if bytes.len() == 0 {
            return None;
        }
        while let Some(byte) = bytes.next() {
            match byte {
                b'"' => return None,
                b'\\' => match bytes.next()? {
                    b'"' | b'\\' | b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' => {}
                    b'0'..=b'3'
                        if matches!((bytes.next()?, bytes.next()?), (b'0'..=b'7', b'0'..=b'7')) => {
                    }
                    _ => return None,
                },
                _ => {}
            }
        }
    }
    Some(path)
}

fn git_paths(value: &str) -> Option<(&str, &str)> {
    // Git's a/ and b/ names for the same path have equal byte lengths, including
    // when spaces are unquoted or the path is quoted. Renames need separate evidence.
    let (old, rest) = value.split_at_checked(value.len() / 2)?;
    let new = rest.strip_prefix(' ')?;
    let same_path = old
        .strip_prefix("a/")
        .zip(new.strip_prefix("b/"))
        .or_else(|| {
            old.strip_prefix("\"a/")?
                .strip_suffix('"')
                .zip(new.strip_prefix("\"b/")?.strip_suffix('"'))
        })?;
    if same_path.0.is_empty() || same_path.0 != same_path.1 {
        return None;
    }
    if value.contains('\t') {
        return None;
    }
    Some((file_label(old)?, file_label(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverses_a_git_diff_with_context_and_mixed_file_endings() {
        let patch = concat!(
            "diff --git a/a file.typ b/a file.typ\n",
            "index abc..123 100644\n",
            "--- a/a file.typ\t\n+++ b/a file.typ\t\n",
            "@@ -2,3 +2,3 @@ section\n",
            " unchanged\r\n-甲\r\n+乙\n keep\n",
        );
        assert_eq!(
            baseline(Some("before\r\nunchanged\r\n乙\nkeep\nafter"), patch),
            Some(Some("before\r\nunchanged\r\n甲\r\nkeep\nafter".into())),
        );
        assert_eq!(
            baseline(Some("before\nunchanged\n乙\nkeep\nafter"), patch),
            None
        );
    }

    #[test]
    fn handles_multiple_hunks_and_zero_count_boundaries() {
        let patch = concat!(
            "@@ -0,0 +1,2 @@\n+a\n+b\n",
            "@@ -2 +3,0 @@\n-delete\n",
            "@@ -4,0 +6 @@\n+tail\n",
        );
        assert_eq!(
            baseline(Some("a\nb\nkeep\nthird\nfourth\ntail\n"), patch),
            Some(Some("keep\ndelete\nthird\nfourth\n".into())),
        );
    }

    #[test]
    fn distinguishes_creation_from_an_insertion() {
        let added = "@@ -0,0 +1 @@\n+甲\n";
        assert_eq!(baseline(Some("甲\n"), added), Some(Some(String::new())));
        assert_eq!(baseline(Some("甲\nrest"), added), Some(Some("rest".into())));
        assert_eq!(baseline(None, added), None);
        let pair_only = "--- /dev/null\n+++ new.typ\n@@ -0,0 +1 @@\n+甲\n";
        assert_eq!(baseline(Some("甲\n"), pair_only), Some(None));
        assert_eq!(baseline(Some("乙\n"), pair_only), None);
        assert_eq!(baseline(None, pair_only), None);
        let git = concat!(
            "diff --git a/new.typ b/new.typ\nnew file mode 100644\n",
            "index 0000000..deadbee\n--- /dev/null\n+++ b/new.typ\n",
            "@@ -0,0 +1 @@\n+甲\n",
        );
        assert_eq!(baseline(Some("甲\n"), git), Some(None));
        assert_eq!(baseline(Some("甲\nrest"), git), None);
        let existing = "--- a/empty.typ\n+++ b/empty.typ\n@@ -0,0 +1 @@\n+甲\n";
        assert_eq!(baseline(Some("甲\n"), existing), Some(Some(String::new())));
    }

    #[test]
    fn git_new_file_mode_requires_explicit_file_headers_to_prove_creation() {
        let metadata = "diff --git a/f.typ b/f.typ\nnew file mode 100644\nindex 000..123\n";
        let hunk = "@@ -0,0 +1 @@\n+new\n";
        let metadata_and_hunk = format!("{metadata}{hunk}");
        assert_eq!(baseline(Some(""), metadata), None);
        assert_eq!(
            baseline(Some("new\n"), &metadata_and_hunk),
            Some(Some(String::new()))
        );
        assert_eq!(baseline(Some("new\nrest"), &metadata_and_hunk), None);
        for headers in [
            "--- a/f.typ\n+++ b/f.typ\n",
            "--- /dev/null\n+++ b/other.typ\n",
            "deleted file mode 100644\n--- /dev/null\n+++ b/f.typ\n",
        ] {
            let patch = format!("{metadata}{headers}{hunk}");
            assert_eq!(baseline(Some("new\n"), &patch), None, "{patch:?}");
        }
    }

    #[test]
    fn distinguishes_deletion_from_emptying_an_existing_file() {
        let deleted = "@@ -1,2 +0,0 @@\n-甲\r\n-乙\n\\ No newline at end of file\n";
        assert_eq!(baseline(None, deleted), Some(Some("甲\r\n乙".into())));
        let git = format!(
            "diff --git a/f.typ b/f.typ\ndeleted file mode 100644\n\
             index 123..000\n--- a/f.typ\n+++ /dev/null\n{deleted}"
        );
        assert_eq!(baseline(None, &git), Some(Some("甲\r\n乙".into())));
        assert_eq!(baseline(Some(""), &git), None);
        let existing = format!("--- a/f.typ\n+++ b/f.typ\n{deleted}");
        assert_eq!(baseline(None, &existing), None);
        assert_eq!(baseline(Some(""), &existing), Some(Some("甲\r\n乙".into())));
    }

    #[test]
    fn honors_each_side_of_a_newline_marker() {
        let neither =
            "@@ -1 +1 @@\n-甲\r\n\\ No newline at end of file\n+乙\n\\ No newline at end of file\n";
        assert_eq!(baseline(Some("乙"), neither), Some(Some("甲\r".into())));
        assert_eq!(baseline(Some("乙\n"), neither), None);
        let new_only = "@@ -1 +1 @@\r\n-甲\r\n+乙\n\\ No newline at end of file\r\n";
        assert_eq!(baseline(Some("乙"), new_only), Some(Some("甲\r\n".into())));
        let old_only = "@@ -1 +1 @@\n-甲\n\\ No newline at end of file\n+乙\n";
        assert_eq!(baseline(Some("乙\n"), old_only), Some(Some("甲".into())));
        let context = "@@ -1,2 +1,2 @@\n-old\n+new\n context\n\\ No newline at end of file\n";
        assert_eq!(
            baseline(Some("new\ncontext"), context),
            Some(Some("old\ncontext".into()))
        );
        assert_eq!(baseline(Some("new\ncontext\n"), context), None);
    }

    #[test]
    fn accepts_pair_timestamps_quoted_git_labels_and_hunk_only_records() {
        let hunk = "@@ -1 +1 @@\n-old\n+new\n";
        for prefix in [
            "",
            "--- previous.typ\t2027-01-02\n+++ current.typ\t2027-01-02\n",
            "diff --git a/f.typ b/f.typ\n",
            "diff --git \"a/\\303\\251.typ\" \"b/\\303\\251.typ\"\n--- \"a/\\303\\251.typ\"\n+++ \"b/\\303\\251.typ\"\n",
            "diff --git a/f.typ b/f.typ\nold mode 100644\nnew mode 100755\nindex 1..2\n--- a/f.typ\n+++ b/f.typ\n",
        ] {
            assert_eq!(
                baseline(Some("new\n"), &format!("{prefix}{hunk}")),
                Some(Some("old\n".into()))
            );
        }
    }

    #[test]
    fn rejects_wrong_coordinates_content_and_framing() {
        for patch in [
            "",
            "-old\n+new\n",
            "@@ -1 +1 @@\n-old\n+new",
            "@@ -1 +1 @@\n-old\n",
            "@@ -1 +1 @@\n-old\n+wrong\n",
            "@@ -2 +2 @@\n-old\n+new\n",
            "@@ -2 +1 @@\n-old\n+new\n",
            "@@ -1 +1 @@\n-old\n+new\n@@ -1 +1 @@\n-old\n+new\n",
            "@@ -0 +1 @@\n-old\n+new\n",
            "@@ -1,2 +1 @@\n-old\n+new\n",
            "@@ -1 +1,2 @@\n-old\n+new\n",
            "@@ -0,0 +0,0 @@\n",
            "@@ -1 +1 @@\n new\n",
            "@@ -1 +1 @@garbage\n-old\n+new\n",
            "@@ -1, +1 @@\n-old\n+new\n",
            "@@ -1,1,1 +1 @@\n-old\n+new\n",
            "@@ -1 ++1 @@\n-old\n+new\n",
            "@@ -999999999999999999999999999999 +1 @@\n-old\n+new\n",
            "@@ -1 +1 @@\n-old\n+new\n+extra\n",
            "@@ -1 +1 @@\n-old\n+new\n\n",
            "@@ -1 +1 @@\n甲\n+new\n",
            "@@ -1 +1 @@\n\\ No newline at end of file\n-old\n+new\n",
            "@@ -1 +1 @@\n-old\n+new\n\\ No newline at end of file\n",
        ] {
            assert_eq!(baseline(Some("new\n"), patch), None, "{patch:?}");
        }
        let overflow = format!("@@ -2,{} +1 @@\n-old\n+new\n", usize::MAX);
        assert_eq!(baseline(Some("new\n"), &overflow), None);
        let wrong_context = "@@ -1,2 +1,2 @@\n wrong\n-old\n+new\n";
        assert_eq!(baseline(Some("context\nnew\n"), wrong_context), None);
    }

    #[test]
    fn rejects_unterminated_old_lines_before_later_old_data() {
        let same_hunk = "@@ -1,2 +1 @@\n-old\n\\ No newline at end of file\n-extra\n+new\n";
        let next_hunk =
            "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n@@ -2 +2 @@\n-extra\n+tail\n";
        let tail = "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n";
        let duplicate =
            "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n\\ No newline at end of file\n+new\n";
        let empty = "@@ -1 +1 @@\n-\n\\ No newline at end of file\n+new\n";
        assert_eq!(baseline(Some("new\n"), same_hunk), None);
        assert_eq!(baseline(Some("new\ntail\n"), next_hunk), None);
        assert_eq!(baseline(Some("new\ntail\n"), tail), None);
        assert_eq!(baseline(Some("new\n"), duplicate), None);
        assert_eq!(baseline(Some("new\n"), empty), None);
    }

    #[test]
    fn rejects_inconsistent_headers_and_multi_file_diffs() {
        let hunk = "@@ -1 +1 @@\n-old\n+new\n";
        for prefix in [
            "--- a/f.typ\n",
            "+++ b/f.typ\n",
            "--- \n+++ b/f.typ\n",
            "--- \"unclosed\n+++ b/f.typ\n",
            "--- \"bad\\q\"\n+++ b/f.typ\n",
            "--- /dev/null\n+++ /dev/null\n",
            "--- /dev/null\n+++ b/f.typ\n",
            "diff --git a/f.typ b/g.typ\n",
            "diff --git a/f.typ b/f.typ\n--- a/g.typ\n+++ b/g.typ\n",
            "diff --git a/f.typ b/f.typ\nnew file mode 100644\n--- a/f.typ\n+++ b/f.typ\n",
            "diff --git a/f.typ b/f.typ\nindex 123\n",
        ] {
            assert_eq!(
                baseline(Some("new\n"), &format!("{prefix}{hunk}")),
                None,
                "{prefix:?}"
            );
        }
        for middle in ["--- a/g.typ\n+++ b/g.typ\n", "diff --git a/g.typ b/g.typ\n"] {
            assert_eq!(
                baseline(Some("new\n"), &format!("{hunk}{middle}{hunk}")),
                None
            );
        }
        assert_eq!(baseline(None, "@@ -2 +1,0 @@\n-old\n"), None);
    }

    #[test]
    fn bounds_recovered_and_current_utf8_bytes() {
        let limit = FILE_TEXT_LIMIT as usize;
        let exact = "甲".repeat((limit - 1) / 3) + "\n";
        assert_eq!(exact.len(), limit);
        let deletion = format!("@@ -1 +0,0 @@\n-{exact}");
        assert_eq!(baseline(None, &deletion), Some(Some(exact)));
        let oversized = format!("@@ -1 +0,0 @@\n-{}\n", "x".repeat(limit));
        assert_eq!(baseline(None, &oversized), None);
        let at_limit = "x".repeat(limit - 1) + "\n";
        let addition = format!("@@ -0,0 +1 @@\n+{at_limit}");
        assert_eq!(
            baseline(Some(&at_limit), &addition),
            Some(Some(String::new()))
        );
        assert_eq!(baseline(Some(&at_limit), "@@ -0,0 +1 @@\n+x\n"), None);
        let deletion_at_start = "@@ -1 +0,0 @@\n-before\n";
        assert_eq!(baseline(Some(&at_limit), deletion_at_start), None);
        let oversized_current = at_limit + "\n";
        assert_eq!(baseline(Some(&oversized_current), deletion_at_start), None);
    }
}
