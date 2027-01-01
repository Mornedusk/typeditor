//! Background-only Typst analysis. A prefix index avoids walking all the
//! preceding top-level siblings when scrolling deep into a chapter.
use super::*;
use gpui_component::input::FoldRange;
use typst_syntax::{LinkedNode, Side, SyntaxKind as K, SyntaxNode, Tag, highlight};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Request {
    pub rev: FileRev,
    pub visible: Vec<Range<usize>>,
    pub cursor: usize,
}

pub(super) struct Analysis {
    /// Lines whose syntax may have changed beyond the textual edit, e.g.
    /// downstream lines after opening a multiline comment.
    pub reparsed: Option<Range<usize>>,
    pub request: Request,
    pub spans: Vec<SyntaxSpan>,
    /// Exposed portions of malformed top-level expressions. Recovery may
    /// reinterpret all subsequent arguments or even whole paragraphs.
    pub incomplete: Vec<Range<usize>>,
    pub mode: SyntaxMode,
    pub pair: Option<[Range<usize>; 2]>,
}

#[derive(Default)]
pub(super) struct Parser {
    source: Option<Source>,
    rev: Option<FileRev>,
    starts: Vec<usize>,
    regions: Vec<Region>,
}

struct Region {
    start: usize,
    end: usize,
    // Zero for a code/content block, positive for a heading.
    level: usize,
}

impl Parser {
    pub fn seeded(source: Option<Source>) -> Self {
        Self {
            source,
            ..Default::default()
        }
    }

    pub fn analyze(
        &mut self,
        id: FileId,
        text: Rope,
        request: Request,
        changes: text::Unchanged,
    ) -> (Analysis, Option<Vec<FoldRange>>) {
        let mut reparsed = None;
        let changed = changes.is_dirty() || self.rev.is_none() || self.source.is_none();
        if self.rev.is_none() || self.source.is_none() {
            self.starts.clear();
            self.regions.clear();
            // A tab can receive commands while hidden, before its first
            // request for visible styles arrives.
            if changes.is_dirty()
                && let Some(seed) = &mut self.source
            {
                let (old, new) = changes.ranges(seed.text().len(), text.len());
                seed.edit(old, &text.slice(new).to_string());
            }
            let source = self
                .source
                .get_or_insert_with(|| Source::new(id, text.to_string()));
            self.starts.push(0);
            let mut offset = 0;
            for node in source.root().children() {
                collect_regions(node, offset, &mut self.regions);
                offset += node.len();
                self.starts.push(offset);
            }
        } else if changed {
            reparsed = self.reparse(&text, changes);
        }
        self.rev = Some(request.rev);
        let mut spans = Vec::new();
        let mut incomplete = Vec::new();
        for range in &request.visible {
            if !range.is_empty() {
                let (root, base) = self.window(range.clone());
                let linked = LinkedNode::new(&root);
                if root.diagnosis().errors {
                    for node in linked.children().filter(|n| n.diagnosis().errors) {
                        let start = base + node.offset();
                        let part = start.max(range.start)..(start + node.len()).min(range.end);
                        if !part.is_empty() {
                            incomplete.push(part);
                        }
                    }
                }
                collect(&linked, base, range, SyntaxRole::Text, &mut spans);
            }
        }
        let cursor = request.cursor.min(text.len());
        let (root, base) = self.window(cursor..cursor);
        let linked = LinkedNode::new(&root);
        let before = linked.leaf_at(cursor - base, Side::Before);
        let after = linked.leaf_at(cursor - base, Side::After);
        let mode = match before.as_ref().and_then(LinkedNode::mode_after) {
            Some(typst_syntax::SyntaxMode::Math) => SyntaxMode::Math,
            Some(typst_syntax::SyntaxMode::Code) => SyntaxMode::Code,
            _ => SyntaxMode::Markup,
        };
        let pair = after
            .iter()
            .chain(before.iter())
            .find_map(|n| pair_at(n, base, cursor));
        (
            Analysis {
                reparsed,
                request,
                spans,
                incomplete,
                mode,
                pair,
            },
            changed.then(|| self.fold_ranges(&text)),
        )
    }

    pub(super) fn source(&self) -> Option<Source> {
        self.source.clone()
    }
    fn reparse(&mut self, text: &Rope, changes: text::Unchanged) -> Option<Range<usize>> {
        let source = self.source.as_mut()?;
        let old_len = source.text().len();
        let (old, new) = changes.ranges(old_len, text.len());
        let parsed = source.edit(old, &text.slice(new).to_string());
        // Expand a nested reparse to whole top-level siblings. Only these
        // subtrees can contribute new fold candidates. Unchanged suffixes
        // shift by the byte delta, including when line endings change.
        let first = self
            .starts
            .partition_point(|&b| b <= parsed.start)
            .saturating_sub(1);
        let old_end = old_len - (text.len() - parsed.end);
        let last = self.starts.partition_point(|&b| b < old_end);
        let start = self.starts[first];
        let end = self.starts[last];
        let nodes = source.root().children().as_slice();
        let tail_len = self.starts.len() - 1 - last;
        let mut offset = start;
        let mut regions = Vec::new();
        let mut bounds = Vec::new();
        for node in &nodes[first..nodes.len() - tail_len] {
            collect_regions(node, offset, &mut regions);
            offset += node.len();
            bounds.push(offset);
        }
        let shift = |b: usize| text.len() - (old_len - b);
        for b in &mut self.starts[last + 1..] {
            *b = shift(*b);
        }
        self.starts.splice(first + 1..last + 1, bounds);
        let a = self.regions.partition_point(|r| r.start < start);
        let b = self.regions.partition_point(|r| r.start < end);
        for r in &mut self.regions[b..] {
            r.start = shift(r.start);
            r.end = shift(r.end);
        }
        self.regions.splice(a..b, regions);
        debug_assert_eq!(self.starts.len(), nodes.len() + 1);
        debug_assert_eq!(self.starts.last(), Some(&text.len()));
        let first = text.offset_to_point(parsed.start).row;
        let last = text
            .offset_to_point(text.floor_char_boundary(parsed.end.saturating_sub(1)))
            .row;
        Some(first..last + 1)
    }

    pub(super) fn mini_spans(
        &self,
        text: &Rope,
        lines: Range<usize>,
        columns: usize,
    ) -> Vec<SyntaxSpan> {
        // Highlight contiguous batches, skipping tails of unusually long
        // logical lines. A long line must not hide the following rows' colors.
        let mut start = text.line_start_offset(lines.start);
        let mut spans = Vec::new();
        for line in lines.clone() {
            let end = if line + 1 < text.lines_len() {
                text.line_start_offset(line + 1)
            } else {
                text.len()
            };
            if end - start < 65536 && line + 1 < lines.end {
                continue;
            }
            let limit = text.line_start_offset(line).saturating_add(4 * columns * 4);
            let bytes = start..text.floor_char_boundary(end.min(limit));
            if !bytes.is_empty() {
                let (root, base) = self.window(bytes.clone());
                collect(
                    &LinkedNode::new(&root),
                    base,
                    &bytes,
                    SyntaxRole::Text,
                    &mut spans,
                );
            }
            start = end;
        }
        spans
    }

    pub(super) fn window(&self, range: Range<usize>) -> (SyntaxNode, usize) {
        // LinkedChildren has linear seek. Project the real parsed subtrees
        // under their original Markup kind with neighbouring siblings for
        // hashes and calls. Never re-lex a cropped slice of source text.
        let Some(source) = self.source.as_ref().filter(|_| !self.starts.is_empty()) else {
            return (SyntaxNode::inner(K::Markup, Vec::new()), 0);
        };
        let nodes = source.root().children().as_slice();
        let first = self
            .starts
            .partition_point(|&b| b < range.start)
            .saturating_sub(3);
        let end = (self.starts.partition_point(|&b| b <= range.end) + 2).min(nodes.len());
        (
            SyntaxNode::inner(K::Markup, nodes[first..end].to_vec()),
            self.starts[first],
        )
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        let mut folds = Vec::new();
        let mut stack: Vec<(usize, usize)> = Vec::new();
        let line = |byte| text.offset_to_point(byte).row;
        let mut add = |start: usize, end: usize| {
            if end > start + 1 {
                folds.push(FoldRange::new(start, end));
            }
        };
        for r in &self.regions {
            let start = line(r.start);
            if r.level == 0 {
                add(start, line(r.end));
                continue;
            }
            while let Some((head, _)) = stack.pop_if(|(_, level)| *level >= r.level) {
                add(head, start);
            }
            stack.push((start, r.level));
        }
        for (start, _) in stack {
            add(start, text.lines_len());
        }
        folds.sort_unstable_by_key(|r| (r.start_line, std::cmp::Reverse(r.end_line)));
        folds.dedup_by_key(|r| r.start_line);
        folds
    }
}

fn collect_regions(node: &SyntaxNode, start: usize, regions: &mut Vec<Region>) {
    if matches!(node.kind(), K::CodeBlock | K::ContentBlock | K::Heading) {
        let level = if node.kind() == K::Heading {
            node.children().next().map_or(1, |n| n.len().max(1))
        } else {
            0
        };
        regions.push(Region {
            start,
            end: start + node.len(),
            level,
        });
    }
    let mut offset = start;
    for child in node.children() {
        collect_regions(child, offset, regions);
        offset += child.len();
    }
}

fn pair_at(node: &LinkedNode<'_>, base: usize, cursor: usize) -> Option<[Range<usize>; 2]> {
    if !matches!(
        node.kind(),
        K::Dollar
            | K::LeftBrace
            | K::RightBrace
            | K::LeftBracket
            | K::RightBracket
            | K::LeftParen
            | K::RightParen
            | K::MathText
    ) {
        return None;
    }
    let parent = node.parent()?;
    // A call can have trailing content arguments, as in text(...)[...].
    // The closing parenthesis is then an interior child of Args.
    let first = parent.leftmost_leaf()?;
    let last = if first.kind() == K::LeftParen {
        parent.children().find(|n| n.kind() == K::RightParen)?
    } else {
        parent.rightmost_leaf()?
    };
    if first.offset() == last.offset()
        || !matches!(
            (first.leaf_text().as_str(), last.leaf_text().as_str()),
            ("$", "$") | ("{", "}") | ("[", "]") | ("(", ")")
        )
    {
        return None;
    }
    let pair = [first, last].map(|n| base + n.offset()..base + n.offset() + n.len());
    pair.iter()
        .any(|r| r.start == cursor || r.end == cursor)
        .then_some(pair)
}

fn collect(
    node: &LinkedNode<'_>,
    base: usize,
    visible: &Range<usize>,
    inherited: SyntaxRole,
    spans: &mut Vec<SyntaxSpan>,
) {
    let start = base + node.offset();
    let clipped = start.max(visible.start)..(start + node.len()).min(visible.end);
    if clipped.is_empty() {
        return;
    }
    let role = role(node, inherited);
    if node.children().len() == 0 {
        if let Some(last) = spans.last_mut()
            && last.range_utf8.end == clipped.start
            && last.role == role
        {
            last.range_utf8.end = clipped.end;
        } else {
            spans.push(SyntaxSpan {
                range_utf8: clipped,
                role,
            });
        }
        return;
    }
    for child in node.children() {
        if base + child.offset() >= visible.end {
            break;
        }
        if base + child.offset() + child.len() > visible.start {
            collect(&child, base, visible, role, spans);
        }
    }
}

fn role(n: &LinkedNode<'_>, inherited: SyntaxRole) -> SyntaxRole {
    use SyntaxRole as R;
    match n.kind() {
        K::MathText => {
            let value = n.leaf_text();
            if value.chars().all(|c| c.is_numeric()) {
                return R::Number;
            }
            if value.chars().all(|c| c.is_alphabetic()) {
                return R::MathVariable;
            }
            return R::MathOperator;
        }
        K::MathIdent => return R::MathSymbol,
        K::MathShorthand => return R::MathOperator,
        K::ContentBlock | K::CodeBlock | K::Equation => return R::Text,
        _ => {}
    }
    match highlight(n) {
        Some(Tag::Comment) => R::Comment,
        Some(Tag::Strong) => R::Strong,
        Some(Tag::Emph) => R::Emphasis,
        Some(Tag::Link) => R::Link,
        Some(Tag::Raw) => R::Raw,
        Some(Tag::Label) => R::Label,
        Some(Tag::Ref) => R::Reference,
        Some(Tag::Heading) => R::Heading,
        Some(Tag::MathDelimiter) => R::MathDelimiter,
        Some(Tag::MathOperator | Tag::MathGroupingParens) => R::MathOperator,
        Some(Tag::Keyword) => R::Keyword,
        Some(Tag::Number) => R::Number,
        Some(Tag::String) => R::String,
        Some(Tag::Function) => R::Function,
        Some(Tag::Error) => R::Error,
        Some(Tag::Punctuation | Tag::Operator | Tag::Escape | Tag::ListMarker) => R::Punctuation,
        _ => inherited,
    }
}

pub(super) fn signature_spans(label: &str) -> Vec<SyntaxSpan> {
    let mut spans = Vec::new();
    let root = typst_syntax::parse_code(label);
    collect(
        &LinkedNode::new(&root),
        0,
        &(0..label.len()),
        SyntaxRole::Text,
        &mut spans,
    );
    spans
}
