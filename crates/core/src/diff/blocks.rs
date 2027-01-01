use std::{borrow::Cow, collections::HashSet, ops::Range, sync::LazyLock};

use typst::foundations::{Module, Value};
use typst_syntax::{LinkedNode, SyntaxKind, SyntaxNode, ast, ast::AstNode, is_newline};

use SyntaxKind::{
    Args, ContentBlock, EnumItem, FuncCall, Hash, Heading, Label, Linebreak, ListItem, Markup,
    Named, Parbreak, Shebang, ShowRule, Space, TermItem, Text,
};

pub(super) struct Block<'a> {
    pub source: &'a str,
    pub offset: usize,
    pub bodies: Option<Vec<Body>>,
}

#[derive(Default)]
pub(super) struct Body {
    pub range: Range<usize>,
    pub equations: Vec<Equation>,
}

pub(super) struct Equation {
    /// Byte range relative to the start of the body.
    pub range: Range<usize>,
    pub block: bool,
}

struct Prose {
    body: Body,
    at_root: bool,
}

static MATH_SCOPE: LazyLock<Module> = LazyLock::new(typst::math::module);

#[derive(Default)]
pub(super) struct MathCalls {
    names: HashSet<String>,
    wildcard: bool,
    math_wildcard: bool,
}

impl MathCalls {
    pub fn new(new: &SyntaxNode) -> Self {
        let mut calls = Self::default();
        calls.collect(new);
        calls
    }

    pub fn needs_lexical_deletions(&self) -> bool {
        self.wildcard
    }

    fn shadow(&mut self, name: &str) {
        if name == "math" || MATH_SCOPE.scope().get(name).is_some() {
            self.names.insert(name.to_owned());
        }
    }

    fn collect(&mut self, node: &SyntaxNode) {
        // Extraction never opens closure bodies, and Typst closures cannot
        // assign to captured variables. The enclosing let still binds its name.
        if node.kind() == SyntaxKind::Closure {
            return;
        }
        if let Some(binding) = node.cast::<ast::LetBinding>() {
            for name in binding.kind().bindings() {
                self.shadow(name.as_str());
            }
        } else if let Some(import) = node.cast::<ast::ModuleImport>() {
            if let Some(name) = import.new_name() {
                self.shadow(name.as_str());
            }
            match import.imports() {
                // The standard math wildcard introduces the same bindings
                // available to math mode already, unless its module is shadowed.
                Some(ast::Imports::Wildcard)
                    if matches!(
                        import.source(), ast::Expr::Ident(name) if name.as_str() == "math"
                    ) =>
                {
                    self.math_wildcard = true
                }
                Some(ast::Imports::Wildcard) => self.wildcard = true,
                Some(ast::Imports::Items(items)) => {
                    for item in items.iter() {
                        self.shadow(item.bound_name().as_str());
                    }
                }
                None if import.new_name().is_none() => {
                    if let Ok(name) = import.bare_name() {
                        self.shadow(&name);
                    }
                }
                _ => {}
            }
        } else if let Some(assignment) = node.cast::<ast::DestructAssignment>() {
            for name in assignment.pattern().bindings() {
                self.shadow(name.as_str());
            }
        } else if let Some(binary) = node.cast::<ast::Binary>()
            && matches!(
                binary.op(),
                ast::BinOp::Assign
                    | ast::BinOp::AddAssign
                    | ast::BinOp::SubAssign
                    | ast::BinOp::MulAssign
                    | ast::BinOp::DivAssign
            )
            && let Some(pattern) = binary.lhs().to_untyped().cast::<ast::Pattern>()
        {
            // An assignment can replace a binding brought in by a wildcard.
            for name in pattern.bindings() {
                self.shadow(name.as_str());
            }
        }
        for child in node.children() {
            self.collect(child);
        }
    }

    pub fn equation(&self, node: &SyntaxNode) -> Option<bool> {
        let equation = node.cast::<ast::Equation>()?;
        self.safe_math(node).then(|| equation.block())
    }

    fn safe_math(&self, node: &SyntaxNode) -> bool {
        // Embedded code and spread arguments are never replayed. Math
        // syntax can also invoke functions directly, without a hash.
        if matches!(
            node.kind(),
            SyntaxKind::Hash | SyntaxKind::Spread | SyntaxKind::Error
        ) {
            return false;
        }
        if let Some(access) = node.cast::<ast::MathAccess>() {
            self.math_value(access).is_some()
        } else {
            node.children().all(|child| self.safe_math(child))
        }
    }

    fn math_value(&self, access: ast::MathAccess<'_>) -> Option<Value> {
        if self.math_wildcard && self.names.contains("math") {
            return None;
        }
        match access {
            ast::MathAccess::MathIdent(name) if !self.names.contains(name.as_str()) => {
                Some(MATH_SCOPE.scope().get(name.as_str())?.read().clone())
            }
            ast::MathAccess::MathFieldAccess(access) => {
                let Value::Symbol(symbol) = self.math_value(access.target())? else {
                    return None;
                };
                match symbol.modified((), access.field().as_str()) {
                    Ok(symbol) => Some(Value::Symbol(symbol)),
                    Err(_) => None,
                }
            }
            _ => None,
        }
    }
}

pub(super) fn normalize_lines(source: &str) -> Cow<'_, str> {
    if source.contains("\r\n") {
        Cow::Owned(source.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(source)
    }
}

pub(super) fn split<'a>(source: &'a str, root: &SyntaxNode, calls: &MathCalls) -> Vec<Block<'a>> {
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
                    collect_prose(&mut prose, &node, true, calls);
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
                collect_prose(&mut prose, &node, true, calls);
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

fn relative_bodies(prose: &mut Vec<Prose>, block: &Range<usize>, has_label: bool) -> Vec<Body> {
    prose
        .drain(..)
        // An outer label must keep its target. Nested arguments stay editable.
        .filter(|prose| !(has_label && prose.at_root) && prose.body.range.start < block.end)
        .map(|prose| {
            let mut body = prose.body;
            body.range =
                body.range.start - block.start..body.range.end.min(block.end) - block.start;
            body
        })
        .collect()
}

fn collect_prose(
    prose: &mut Vec<Prose>,
    node: &LinkedNode<'_>,
    allow_direct: bool,
    calls: &MathCalls,
) {
    let parent = node.parent();
    let equation = calls.equation(node.get());
    if allow_direct
        && parent.is_some_and(|parent| parent.kind() == Markup)
        && (matches!(node.kind(), Text | Space | Linebreak) || equation.is_some())
    {
        let range = node.range();
        let at_root = parent.is_some_and(|parent| parent.parent().is_none());
        let body = if let Some(last) = prose
            .last_mut()
            .filter(|last| last.body.range.end == range.start && last.at_root == at_root)
        {
            last.body.range.end = range.end;
            &mut last.body
        } else {
            &mut prose
                .push_mut(Prose {
                    body: Body {
                        range: range.clone(),
                        equations: Vec::new(),
                    },
                    at_root,
                })
                .body
        };
        if let Some(block) = equation {
            body.equations.push(Equation {
                range: range.start - body.range.start..range.end - body.range.start,
                block,
            });
        }
    } else if opens_body(node) {
        if node.kind() == Markup
            && node.is_empty()
            && parent.is_some_and(|parent| parent.kind() == ContentBlock)
        {
            // Keep a slot between the brackets so [] can match [prose].
            prose.push(Prose {
                body: Body {
                    range: node.range(),
                    equations: Vec::new(),
                },
                at_root: false,
            });
        }
        let allow_direct = node.kind() != Markup || !node.children().any(|child| is_label(&child));
        for child in node.children() {
            collect_prose(prose, &child, allow_direct, calls);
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
            [body] => body.range.len() == self.source.len(),
            _ => false,
        })
    }

    pub fn same_scaffolding(&self, other: &Self) -> bool {
        let (Some(old), Some(new)) = (&self.bodies, &other.bodies) else {
            return false;
        };
        old.len() == new.len() && self.scaffolding(old).eq(other.scaffolding(new))
    }

    fn scaffolding<'a>(&'a self, bodies: &'a [Body]) -> impl Iterator<Item = Cow<'a, str>> {
        let starts = std::iter::once(0).chain(bodies.iter().map(|body| body.range.end));
        let ends = bodies
            .iter()
            .map(|body| body.range.start)
            .chain(std::iter::once(self.source.len()));
        starts
            .zip(ends)
            .map(|(start, end)| normalize_lines(&self.source[start..end]))
    }
}
