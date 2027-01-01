use std::{borrow::Cow, ops::Range};

use typst_syntax::{LinkedNode, SyntaxKind, SyntaxNode, ast, ast::AstNode, is_newline};

use SyntaxKind::{
    Args, ContentBlock, EnumItem, FuncCall, Hash, Heading, Label, Linebreak, ListItem, Markup,
    Named, Parbreak, Shebang, ShowRule, Space, TermItem, Text,
};

pub(super) struct Block<'a> {
    pub source: &'a str,
    pub offset: usize,
    pub bodies: Option<Vec<Range<usize>>>,
}

struct Prose {
    range: Range<usize>,
    at_root: bool,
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
                let range = node.range();
                let bodies = is_body_container(kind).then(|| {
                    collect_prose(&mut prose, &node, true);
                    relative_bodies(&mut prose, &range, false)
                });
                blocks.push(Block {
                    source: &source[range.clone()],
                    offset: range.start,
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
                collect_prose(&mut prose, &node, true);
            }
            statement |= statement_start;
            has_label |= is_label(&node);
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
    prose: &mut Vec<Prose>,
    has_label: bool,
) -> Block<'a> {
    Block {
        source: &source[range.clone()],
        offset: range.start,
        bodies: Some(relative_bodies(prose, &range, has_label)),
    }
}

fn relative_bodies(
    prose: &mut Vec<Prose>,
    block: &Range<usize>,
    has_label: bool,
) -> Vec<Range<usize>> {
    prose
        .drain(..)
        // An outer label must keep its target. Nested arguments stay editable.
        .filter(|body| !(has_label && body.at_root) && body.range.start < block.end)
        .map(|body| body.range.start - block.start..body.range.end.min(block.end) - block.start)
        .collect()
}

fn collect_prose(prose: &mut Vec<Prose>, node: &LinkedNode<'_>, allow_direct: bool) {
    let parent = node.parent();
    if allow_direct
        && parent.is_some_and(|parent| parent.kind() == Markup)
        && matches!(node.kind(), Text | Space | Linebreak)
    {
        let range = node.range();
        let at_root = parent.is_some_and(|parent| parent.parent().is_none());
        if let Some(body) = prose
            .last_mut()
            .filter(|body| body.range.end == range.start && body.at_root == at_root)
        {
            body.range.end = range.end;
        } else {
            prose.push(Prose { range, at_root });
        }
    } else if opens_body(node) {
        if node.kind() == Markup
            && node.is_empty()
            && parent.is_some_and(|parent| parent.kind() == ContentBlock)
        {
            // Keep a slot between the brackets so [] can match [prose].
            prose.push(Prose {
                range: node.range(),
                at_root: false,
            });
        }
        let allow_direct = node.kind() != Markup || !node.children().any(|child| is_label(&child));
        for child in node.children() {
            collect_prose(prose, &child, allow_direct);
        }
    }
}

fn is_label(node: &LinkedNode<'_>) -> bool {
    node.kind() == Label
        || node.cast::<ast::FuncCall>().is_some_and(
            |call| matches!(call.callee(), ast::Expr::Ident(name) if name.as_str() == "label"),
        )
}

/// An allowlist of AST edges shared by extraction and splice verification.
/// Callees, selectors, and other code expressions retain their entire source.
pub(super) fn opens_body(node: &LinkedNode<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match (parent.kind(), node.kind()) {
        (Markup, kind) => {
            is_body_container(kind) || kind == ShowRule || (kind == FuncCall && !is_label(node))
        }
        (kind, Markup) => is_body_container(kind) || kind == ContentBlock,
        (ShowRule, FuncCall) => {
            !is_label(node)
                && parent
                    .cast::<ast::ShowRule>()
                    .is_some_and(|show| std::ptr::eq(show.transform().to_untyped(), node.get()))
        }
        (FuncCall, Args) | (Args, Named | ContentBlock) | (Named, ContentBlock) => true,
        (Args | Named, FuncCall) => !is_label(node),
        _ => false,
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
