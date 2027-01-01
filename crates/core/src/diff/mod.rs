//! Exact text patches, independently revertible hunks, and compile-safe Typst redlines.

mod blocks;
mod inline;
mod patch;

#[cfg(feature = "vfs")]
pub(crate) use patch::trim_equal_bytes;
pub use patch::{AppliedDiffHunk, TextPatchEdit, applied_hunks, minimal_text_edits};

#[cfg(all(test, feature = "vfs", feature = "compiler"))]
mod integration;

#[cfg(test)]
mod tests;

use std::{
    fmt::Write as _,
    ops::Range,
    time::{Duration, Instant},
};

use similar::{Algorithm, DiffOp, DiffTag, capture_diff_slices_deadline};
use typst::foundations::Repr;
use typst_syntax::{LinkedNode, SyntaxKind, SyntaxNode, ast, is_newline, parse};

use blocks::{Block, normalize_lines};

/// Typst source for a redline, together with the edits it represents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedlineDiff {
    pub typst_source: String,
    pub stats: DiffStats,
    pub fallback_blocks: usize,
}

/// Non-whitespace word, grapheme, and structural edit counts.
///
/// Each side of a structural comparison counts as one unit. Each affected
/// block counts once, including insertions and deletions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffStats {
    pub added_units: usize,
    pub deleted_units: usize,
    pub changed_blocks: usize,
}

/// Compare Typst documents while retaining the current document's executable
/// structure. Risky changes appear as inert source excerpts at a document
/// boundary, outside transformations that inspect current document content.
pub fn redline(baseline: &str, current: &str) -> RedlineDiff {
    redline_until(baseline, current, diff_deadline(), true)
}

/// Compare using only inert source excerpts. Use this when document code
/// inspects the exact content elements that inline decorations would change.
pub fn redline_excerpt_fallback(baseline: &str, current: &str) -> RedlineDiff {
    redline_until(baseline, current, diff_deadline(), false)
}

fn diff_deadline() -> Instant {
    // Match similar 2.7.0's inline fallback (src/text/mod.rs), with one shared
    // budget across block alignment and all inline token alignments.
    Instant::now() + Duration::from_millis(500)
}

fn redline_until(
    baseline: &str,
    current: &str,
    deadline: Instant,
    allow_inline: bool,
) -> RedlineDiff {
    let mut result = RedlineDiff {
        typst_source: current.to_owned(),
        stats: DiffStats::default(),
        fallback_blocks: 0,
    };
    if baseline == current || normalize_lines(baseline) == normalize_lines(current) {
        return result;
    }

    let old_tree = parse(baseline);
    let new_tree = parse(current);
    let old = blocks::split(baseline, &old_tree);
    let new = blocks::split(current, &new_tree);
    let old_keys: Vec<_> = old
        .iter()
        .map(|block| normalize_lines(block.source))
        .collect();
    let new_keys: Vec<_> = new
        .iter()
        .map(|block| normalize_lines(block.source))
        .collect();
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old_keys, &new_keys, Some(deadline));
    if ops.iter().all(|op| op.tag() == DiffTag::Equal) {
        return result;
    }

    let markers = Markers::new(baseline, current);
    let comparison_first = observes_content(&new_tree);
    let inline = allow_inline && !old_tree.diagnosis().errors && !new_tree.diagnosis().errors;
    let mut edits = Edits::new(&markers, deadline);
    edits.compare(current, &old, &new, &ops, inline);
    if edits.assemble(current, &new_tree, comparison_first, &mut result) || !inline {
        return result;
    }

    // A successful parse alone cannot detect a splice that changes the extent
    // of a heading, adds a shorthand, or captures adjacent markup as code.
    let mut literals = Edits::new(&markers, deadline);
    literals.compare(current, &old, &new, &ops, false);
    literals.assemble(current, &new_tree, comparison_first, &mut result);
    result
}

fn observes_content(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::Contextual
        || node
            .cast::<ast::ShowRule>()
            .is_some_and(|show| !matches!(show.transform(), ast::Expr::SetRule(_)))
        || node.children().any(observes_content)
}

struct Markers {
    stem: String,
}

impl Markers {
    fn new(baseline: &str, current: &str) -> Self {
        let hash = blake3::hash(baseline.as_bytes()).to_hex();
        let mut stem = format!("typeditor-redline-{}", &hash[..16]);
        while current.contains(&stem) {
            stem.push_str("-x");
        }
        Self { stem }
    }

    fn define(&self, output: &mut String) {
        // Statement-only lines leave the first current markup at its original
        // line boundary, including the first heading or list marker.
        let stem = &self.stem;
        output.push_str(&format!(
            "#let {stem}-del(body) = highlight(fill: rgb(\"#fde8e8\"), radius: 2pt, text(fill: rgb(\"#9f2d2d\"), strike(stroke: 0.7pt + rgb(\"#c53b3b\"), body)))\n\
             #let {stem}-add(body) = highlight(fill: rgb(\"#dff5e6\"), radius: 2pt, text(fill: rgb(\"#185c34\"), body))\n"
        ));
    }

    fn added(&self, output: &mut String, literal: &str) {
        self.call(output, "add", literal);
    }

    fn deleted(&self, output: &mut String, literal: &str) {
        self.call(output, "del", literal);
    }

    fn call(&self, output: &mut String, action: &str, literal: &str) {
        if !literal.is_empty() {
            // End the expression explicitly so punctuation or brackets in
            // adjacent current markup cannot extend the call.
            write!(output, "#{}-{action}({});", self.stem, literal.repr())
                .expect("writing to a String cannot fail");
        }
    }
}

struct Edits<'a> {
    markers: &'a Markers,
    deadline: Instant,
    stats: DiffStats,
    fallback_blocks: usize,
    replacements: Vec<(Range<usize>, String)>,
    appendix: String,
}

impl<'a> Edits<'a> {
    fn new(markers: &'a Markers, deadline: Instant) -> Self {
        Self {
            markers,
            deadline,
            stats: DiffStats::default(),
            fallback_blocks: 0,
            replacements: Vec::new(),
            appendix: String::new(),
        }
    }

    fn compare(
        &mut self,
        current: &str,
        old: &[Block<'_>],
        new: &[Block<'_>],
        ops: &[DiffOp],
        inline: bool,
    ) {
        for op in ops.iter().filter(|op| op.tag() != DiffTag::Equal) {
            let following = new.get(op.new_range().end);
            let old = &old[op.old_range()];
            let new = &new[op.new_range()];
            for index in 0..old.len().max(new.len()) {
                let before = old.get(index);
                let after = new.get(index);
                self.stats.changed_blocks += 1;
                if inline && self.replace_prose(before, after) {
                    continue;
                }
                if inline
                    && after.is_none()
                    && let Some(block) = before.filter(|block| block.is_plain())
                    && let units = inline::count(block.source)
                    && units > 0
                {
                    self.stats.deleted_units += units;
                    self.delete_prose(current, following, block.source);
                    continue;
                }
                self.fallback_blocks += 1;
                if let Some(block) = before {
                    self.stats.deleted_units += 1;
                    self.excerpt(block.source, Markers::deleted);
                }
                if let Some(block) = after {
                    self.stats.added_units += 1;
                    self.excerpt(block.source, Markers::added);
                }
            }
        }
    }

    fn delete_prose(&mut self, current: &str, following: Option<&Block<'_>>, source: &str) {
        if let Some(offset) = deletion_offset(current, following) {
            let mut marked = String::new();
            inline::render_deleted(&mut marked, self.markers, source);
            marked.push_str("\n\n");
            self.replacements.push((offset..offset, marked));
        } else {
            inline::render_deleted(&mut self.appendix, self.markers, source);
            self.appendix.push_str("\n\n");
        }
    }

    fn excerpt(&mut self, source: &str, marker: fn(&Markers, &mut String, &str)) {
        if source.trim().is_empty() {
            // A literal line break on its own has no visible glyph to mark.
            marker(
                self.markers,
                &mut self.appendix,
                &source.escape_debug().to_string(),
            );
        } else {
            marker(self.markers, &mut self.appendix, source);
        }
        self.appendix.push_str("\n\n");
    }

    fn replace_prose(&mut self, old: Option<&Block<'_>>, new: Option<&Block<'_>>) -> bool {
        let Some(new) = new else { return false };
        let Some(new_bodies) = &new.bodies else {
            return false;
        };
        let old_bodies = match old {
            Some(old) if old.same_scaffolding(new) => old.bodies.as_deref().unwrap_or_default(),
            None if new.is_plain() => &[],
            _ => return false,
        };
        let mut replacement = String::new();
        let mut stats = DiffStats::default();
        let mut offset = 0;
        for (index, body) in new_bodies.iter().enumerate() {
            replacement.push_str(&new.source[offset..body.start]);
            let old_body = old
                .zip(old_bodies.get(index))
                .map_or("", |(block, range)| &block.source[range.clone()]);
            inline::render(
                &mut replacement,
                self.markers,
                old_body,
                &new.source[body.clone()],
                &mut stats,
                self.deadline,
            );
            offset = body.end;
        }
        replacement.push_str(&new.source[offset..]);
        if replacement == new.source {
            return false;
        }
        self.stats.added_units += stats.added_units;
        self.stats.deleted_units += stats.deleted_units;
        self.replacements
            .push((new.offset..new.offset + new.source.len(), replacement));
        true
    }

    fn assemble(
        self,
        current: &str,
        tree: &SyntaxNode,
        comparison_first: bool,
        result: &mut RedlineDiff,
    ) -> bool {
        result.stats = self.stats;
        result.fallback_blocks = self.fallback_blocks;
        if tree.diagnosis().errors {
            return false;
        }
        let output = self
            .verified_source(current, tree, comparison_first)
            .or_else(|| {
                if !comparison_first && self.replacements.is_empty() && !self.appendix.is_empty() {
                    self.verified_source(current, tree, true)
                } else {
                    None
                }
            });
        if let Some(output) = output {
            result.typst_source = output;
            return true;
        }
        false
    }

    fn verified_source(
        &self,
        current: &str,
        tree: &SyntaxNode,
        comparison_first: bool,
    ) -> Option<String> {
        let mut output = String::new();
        let insertion = helper_offset(current, tree);
        output.push_str(&current[..insertion]);
        if insertion > 0 && !output.ends_with(is_newline) {
            output.push('\n');
        }
        let helper_start = output.len();
        self.markers.define(&mut output);
        if comparison_first {
            // Keep inert excerpts outside the scope of user show transformations.
            output.push_str(&self.appendix);
        }
        let helper_end = output.len();
        let mut offset = insertion;
        for (range, replacement) in &self.replacements {
            output.push_str(&current[offset..range.start]);
            output.push_str(replacement);
            offset = range.end;
        }
        output.push_str(&current[offset..]);
        let appendix_start = output.len();
        if !comparison_first && !self.appendix.is_empty() {
            if !current.is_empty() {
                output.push_str("\n\n");
            }
            output.push_str(self.appendix.trim_end());
        }

        let generated = parse(&output);
        (!generated.diagnosis().errors
            && protected(current, tree, 0..0, current.len(), "")
                == protected(
                    &output,
                    &generated,
                    helper_start..helper_end,
                    appendix_start,
                    &self.markers.stem,
                ))
        .then_some(output)
    }
}

fn deletion_offset(current: &str, following: Option<&Block<'_>>) -> Option<usize> {
    let following = following.filter(|block| block.is_plain())?;
    let preceding = &current[..following.offset];
    // Two current line breaks establish a true paragraph boundary. Treat
    // CRLF as one, and leave indentation with the following paragraph.
    let boundary = preceding.trim_end_matches(|c: char| c.is_whitespace() && !is_newline(c));
    if boundary.is_empty() {
        return Some(0);
    }
    let after_previous_line = boundary
        .strip_suffix("\r\n")
        .or_else(|| boundary.strip_suffix(is_newline))?;
    let previous_line =
        after_previous_line.trim_end_matches(|c: char| c.is_whitespace() && !is_newline(c));
    previous_line
        .ends_with(is_newline)
        .then_some(boundary.len())
}

fn helper_offset(current: &str, tree: &SyntaxNode) -> usize {
    let Some(shebang) = tree
        .children()
        .next()
        .filter(|node| node.kind() == SyntaxKind::Shebang)
    else {
        return 0;
    };
    let start = shebang.len();
    let tail = &current[start..];
    if tail.starts_with("\r\n") {
        return start + 2;
    }
    start
        + tail
            .chars()
            .next()
            .filter(|c| is_newline(*c))
            .map_or(0, char::len_utf8)
}

fn protected<'a>(
    source: &'a str,
    tree: &SyntaxNode,
    helpers: Range<usize>,
    appendix: usize,
    marker_stem: &str,
) -> Vec<(SyntaxKind, &'a str)> {
    let mut tokens = Vec::new();
    let mut stack = vec![LinkedNode::new(tree).children().peekable()];
    while let Some(children) = stack.last_mut() {
        let Some(node) = children.next() else {
            stack.pop();
            tokens.push((SyntaxKind::End, ""));
            continue;
        };
        let kind = node.kind();
        if node.offset() >= appendix || helpers.contains(&node.offset()) {
            continue;
        }
        let parent_kind = node.parent().map(|parent| parent.kind());
        if kind == SyntaxKind::Hash
            && parent_kind == Some(SyntaxKind::Markup)
            && !marker_stem.is_empty()
            && children.peek().is_some_and(|next| {
                next.kind() == SyntaxKind::FuncCall
                    && source[next.range()]
                        .strip_prefix(marker_stem)
                        .is_some_and(|tail| tail.starts_with("-add(") || tail.starts_with("-del("))
            })
        {
            children.next();
            children.next_if(|next| next.kind() == SyntaxKind::Semicolon);
        } else if blocks::opens_body(&node) {
            tokens.push((kind, ""));
            stack.push(node.children().peekable());
        } else if !(matches!(kind, SyntaxKind::Text | SyntaxKind::Space)
            && parent_kind.is_some_and(|parent| {
                parent == SyntaxKind::Markup || blocks::is_body_container(parent)
            })
            || kind == SyntaxKind::Parbreak
                && node
                    .parent()
                    .is_some_and(|parent| parent.parent().is_none()))
        {
            tokens.push((kind, &source[node.range()]));
        }
    }
    tokens
}
