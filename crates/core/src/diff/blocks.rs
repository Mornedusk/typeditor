use std::{borrow::Cow, ops::Range};

use typst_syntax::{LinkedNode, SyntaxKind, SyntaxNode, is_newline};

use SyntaxKind::{
    EnumItem, FuncCall, Hash, Heading, Label, ListItem, Markup, Parbreak, Shebang, Space, TermItem,
    Text,
};

pub(super) struct Block<'a> {
    pub source: &'a str,
    pub offset: usize,
    pub bodies: Option<Vec<Range<usize>>>,
}

pub(super) fn normalize_lines(source: &str) -> Cow<'_, str> {
    if source.contains("\r\n") {
        Cow::Owned(source.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(source)
    }
}

pub(super) fn split<'a>(source: &'a str, root: &SyntaxNode) -> Vec<Block<'a>> {
    let mut blocks = Vec::new();
    let root = LinkedNode::new(root);
    let mut children = root.children().peekable();
    let mut paragraph = None;
    let mut statement = false;
    let mut prose = Vec::new();
    let mut has_label = false;
    let mut preceding_list = None;
    while let Some(node) = children.next() {
        let kind = node.kind();
        let statement_start = kind == Hash && children.peek().is_some_and(|n| n.kind().is_stmt());
        let structured = is_body_container(kind) || kind == Shebang;
        let boundary = structured
            || kind == Parbreak
            || (kind == Space && source[node.range()].contains(is_newline) && statement);
        if boundary {
            if let Some(range) = paragraph.take() {
                blocks.push(paragraph_block(source, range, &mut prose, has_label));
            }
            statement = false;
            has_label = false;
            if structured {
                let offset = node.offset();
                let bodies = is_body_container(kind).then(|| {
                    node.children()
                        .filter(|child| child.kind() == Markup)
                        .flat_map(|body| prose_ranges(&body))
                        .map(|range| range.start - offset..range.end - offset)
                        .collect()
                });
                blocks.push(Block {
                    source: &source[node.range()],
                    offset,
                    bodies,
                });
                preceding_list = matches!(kind, ListItem | EnumItem | TermItem).then_some(kind);
            } else if kind == Parbreak
                && preceding_list.is_some()
                && preceding_list == children.peek().map(|next| next.kind())
            {
                // A paragraph break between sibling items makes the list loose.
                blocks.push(Block {
                    source: &source[node.range()],
                    offset: node.offset(),
                    bodies: None,
                });
            }
        } else {
            if kind != Space {
                preceding_list = None;
                let range = paragraph.get_or_insert_with(|| node.range());
                range.end = node.range().end;
            }
            if paragraph.is_some() {
                push_prose(&mut prose, &node);
            }
            statement |= statement_start;
            has_label |=
                kind == Label || (kind == FuncCall && source[node.range()].starts_with("label("));
        }
    }
    if let Some(range) = paragraph {
        blocks.push(paragraph_block(source, range, &mut prose, has_label));
    }
    blocks
}

fn paragraph_block<'a>(
    source: &'a str,
    range: Range<usize>,
    prose: &mut Vec<Range<usize>>,
    has_label: bool,
) -> Block<'a> {
    let offset = range.start;
    let bodies = (!has_label).then(|| {
        prose
            .iter()
            .filter(|body| body.start < range.end)
            .map(|body| body.start - offset..body.end.min(range.end) - offset)
            .collect()
    });
    prose.clear();
    Block {
        source: &source[range],
        offset,
        bodies,
    }
}

fn prose_ranges(body: &LinkedNode<'_>) -> Vec<Range<usize>> {
    let mut prose = Vec::new();
    for child in body.children() {
        if child.kind() == Label {
            return Vec::new();
        }
        push_prose(&mut prose, &child);
    }
    prose
}

fn push_prose(prose: &mut Vec<Range<usize>>, node: &LinkedNode<'_>) {
    if !matches!(node.kind(), Text | Space) {
        return;
    }
    let range = node.range();
    if let Some(body) = prose.last_mut().filter(|body| body.end == range.start) {
        body.end = range.end;
    } else {
        prose.push(range);
    }
}

pub(super) fn is_body_container(kind: SyntaxKind) -> bool {
    matches!(kind, Heading | ListItem | EnumItem | TermItem)
}

impl Block<'_> {
    pub fn is_plain(&self) -> bool {
        self.bodies.as_deref().is_some_and(|bodies| match bodies {
            [body] => body.len() == self.source.len(),
            _ => false,
        })
    }

    pub fn same_scaffolding(&self, other: &Self) -> bool {
        let (Some(old), Some(new)) = (&self.bodies, &other.bodies) else {
            return false;
        };
        old.len() == new.len() && self.scaffolding(old).eq(other.scaffolding(new))
    }

    fn scaffolding<'a>(&'a self, bodies: &'a [Range<usize>]) -> impl Iterator<Item = Cow<'a, str>> {
        let starts = std::iter::once(0).chain(bodies.iter().map(|body| body.end));
        let ends = bodies
            .iter()
            .map(|body| body.start)
            .chain(std::iter::once(self.source.len()));
        starts
            .zip(ends)
            .map(|(start, end)| normalize_lines(&self.source[start..end]))
    }
}
