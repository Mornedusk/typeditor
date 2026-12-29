//! Resolve names backwards from an equation, then replay the selected
//! declarations forwards. A scope index is extended only up to the farthest
//! requested child and reused across viewport requests for the same Source.
use rustc_hash::{FxHashMap, FxHashSet};
use std::ops::Range;
use typst::{ecow::EcoString, utils::hash128};
use typst_syntax::{
    Source, SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode},
};

const MAX_DEPTH: usize = 48;
const MAX_BYTES: usize = 16 * 1024;
const MAX_DECLARATIONS: usize = 256;
type Names = FxHashSet<EcoString>;

#[derive(Default)]
pub(super) struct Index {
    version: Option<u128>,
    scopes: FxHashMap<(usize, K), Scope>,
}

#[derive(Default)]
struct Scope {
    ends: Vec<usize>,
    declarations: Vec<usize>,
    barrier: Option<usize>,
}

impl Scope {
    fn locate(&mut self, children: &[SyntaxNode], base: usize, byte: usize) -> Option<usize> {
        let mut end = self.ends.last().copied().unwrap_or(base);
        while end <= byte {
            let i = self.ends.len();
            let child = children.get(i)?;
            end += child.len();
            self.ends.push(end);
            if matches!(child.kind(), K::LetBinding | K::ModuleImport) {
                self.declarations.push(i);
            }
            // Only look for effects once this sibling enters the prefix.
            // The child containing the requested formula may itself be a
            // very large content block with most of its body off-screen.
            if self.barrier.is_none() && i > 0 && changes_environment(&children[i - 1], 0) {
                self.barrier = Some(i - 1);
            }
        }
        let i = self.ends.partition_point(|end| *end <= byte);
        if self.barrier.is_some_and(|b| b < i) {
            return None;
        }
        Some(i)
    }

    fn start(&self, base: usize, i: usize) -> usize {
        if i == 0 { base } else { self.ends[i - 1] }
    }
}

// A nested assignment can change an outer binding, even from an earlier
// code block. A show rule, on the other hand, is local to its lexical scope.
fn changes_environment(node: &SyntaxNode, depth: usize) -> bool {
    if depth >= MAX_DEPTH {
        return true;
    }
    match node.kind() {
        K::ShowRule => depth == 0,
        K::Closure | K::Raw => false,
        K::SetRule if depth == 0 => {
            let Some(rule) = node.cast::<ast::SetRule>() else {
                return true;
            };
            if node.diagnosis().errors || rule.condition().is_some() {
                return true;
            }
            let ast::Expr::Ident(target) = rule.target() else {
                return true;
            };
            match target.as_str() {
                // The editor supplies its own text style. A document's
                // literal font list, size or fill need not enter the sample.
                "text" => !rule.args().items().all(|arg| match arg {
                    ast::Arg::Named(pair) => literal_style(pair.expr(), 0),
                    ast::Arg::Pos(expr) => literal_style(expr, 0),
                    ast::Arg::Spread(_) => false,
                }),
                "page" | "document" | "par" | "heading" | "list" | "enum" | "figure" => {
                    node.children().any(|n| changes_environment(n, depth + 1))
                }
                _ => true,
            }
        }
        K::DestructAssignment => true,
        K::Binary if assignment(node) => true,
        K::FuncCall if mutating_call(node) => true,
        _ => node.children().any(|n| changes_environment(n, depth + 1)),
    }
}

fn literal_style(expr: ast::Expr<'_>, depth: usize) -> bool {
    if depth >= MAX_DEPTH {
        return false;
    }
    match expr {
        ast::Expr::Array(array) => array.items().all(
            |item| matches!(item, ast::ArrayItem::Pos(value) if literal_style(value, depth + 1)),
        ),
        ast::Expr::FuncCall(call) => {
            matches!(call.callee(), ast::Expr::Ident(id) if matches!(id.as_str(), "rgb" | "luma" | "cmyk" | "oklab" | "oklch"))
                && call.args().items().all(
                    |arg| matches!(arg, ast::Arg::Pos(value) if literal_style(value, depth + 1)),
                )
        }
        _ => matches!(
            expr.to_untyped().kind(),
            K::Str | K::Numeric | K::Float | K::Int | K::Bool | K::None | K::Auto | K::Ident
        ),
    }
}

fn assignment(node: &SyntaxNode) -> bool {
    use ast::BinOp::*;
    node.cast::<ast::Binary>().is_some_and(|b| {
        matches!(
            b.op(),
            Assign | AddAssign | SubAssign | MulAssign | DivAssign
        )
    })
}

fn mutating_call(node: &SyntaxNode) -> bool {
    matches!(node.cast::<ast::FuncCall>().map(|c| c.callee()), Some(ast::Expr::FieldAccess(a))
        if matches!(a.field().as_str(), "push" | "pop" | "insert" | "remove"))
}

fn references(node: &SyntaxNode, names: &mut Names, depth: usize) -> Option<()> {
    if depth >= MAX_DEPTH || node.diagnosis().errors {
        return None;
    }
    match node.kind() {
        K::Contextual
        | K::ShowRule
        | K::SetRule
        | K::DestructAssignment
        | K::WhileLoop
        | K::ForLoop
        | K::ModuleInclude
        | K::Ref => return None,
        K::Binary if assignment(node) => return None,
        K::FuncCall if mutating_call(node) => return None,
        K::Ident | K::MathIdent => {
            let name = node.leaf_text();
            if matches!(
                name.as_str(),
                "counter"
                    | "state"
                    | "query"
                    | "here"
                    | "locate"
                    | "eval"
                    | "ref"
                    | "cite"
                    | "footnote"
            ) {
                return None;
            }
            names.insert(name.clone());
        }
        K::FieldAccess | K::MathFieldAccess => {
            return references(node.children().next()?, names, depth + 1);
        }
        K::Named => return references(node.children().next_back()?, names, depth + 1),
        K::Closure => {
            let closure = node.cast::<ast::Closure>()?;
            let mut local = Names::default();
            references(closure.body().to_untyped(), &mut local, depth + 1)?;
            for param in closure.params().children() {
                match param {
                    ast::Param::Pos(pattern) => {
                        for id in pattern.bindings() {
                            local.remove(id.get());
                        }
                    }
                    ast::Param::Named(named) => {
                        local.remove(named.name().get());
                        references(named.expr().to_untyped(), names, depth + 1)?;
                    }
                    ast::Param::Spread(_) => return None,
                }
            }
            if let Some(id) = closure.name() {
                local.remove(id.get());
            }
            names.extend(local);
            return Some(());
        }
        _ => (),
    }
    for child in node.children() {
        references(child, names, depth + 1)?;
    }
    Some(())
}

// Returns the initializer/source whose free names must be resolved before
// this statement. Remove every binding, including destructured names.
fn select<'a>(node: &'a SyntaxNode, names: &mut Names) -> Option<Option<&'a SyntaxNode>> {
    if node.diagnosis().errors || node.len() > MAX_BYTES {
        return None;
    }
    if let Some(binding) = node.cast::<ast::LetBinding>() {
        let mut used = false;
        for id in binding.kind().bindings() {
            used |= names.remove(id.get());
        }
        return if used {
            Some(Some(binding.init()?.to_untyped()))
        } else {
            Some(None)
        };
    }
    let import = node.cast::<ast::ModuleImport>()?;
    let mut used = import.new_name().is_some_and(|id| names.remove(id.get()));
    match import.imports() {
        Some(ast::Imports::Items(items)) => {
            for item in items.iter() {
                used |= names.remove(item.bound_name().get());
            }
        }
        Some(ast::Imports::Wildcard) => used = true,
        None if import.new_name().is_none() => used = names.remove(&import.bare_name().ok()?),
        None => (),
    }
    Some(used.then(|| import.source().to_untyped()))
}

pub(super) struct Prelude {
    // Each copied segment retains its original byte range. Nested content
    // blocks preserve shadowing without emitting any surrounding prose.
    scopes: Vec<Vec<Range<usize>>>,
}

impl Prelude {
    pub(super) fn write(&self, text: &str, out: &mut String) -> Option<usize> {
        let mut depth = 0;
        for (i, scope) in self.scopes.iter().rev().enumerate() {
            if i > 0 && !scope.is_empty() {
                out.push_str("#[");
                depth += 1;
            }
            for range in scope.iter().rev() {
                let statement = text.get(range.clone())?;
                if !statement.starts_with('#') {
                    out.push('#');
                }
                out.push_str(statement);
                out.push_str(";\n");
            }
        }
        Some(depth)
    }
}

impl Index {
    pub(super) fn resolve(
        &mut self,
        source: &Source,
        range: &Range<usize>,
        display: bool,
    ) -> Option<Prelude> {
        let version = hash128(source);
        if self.version != Some(version) {
            self.scopes.clear();
            self.version = Some(version);
        }
        let mut path = Vec::new();
        let mut node = source.root();
        let mut base = 0;
        while node.kind() != K::Equation {
            if path.len() >= MAX_DEPTH
                || !matches!(
                    node.kind(),
                    K::Markup
                        | K::Code
                        | K::CodeBlock
                        | K::ContentBlock
                        | K::Strong
                        | K::Emph
                        | K::Heading
                        | K::ListItem
                        | K::EnumItem
                        | K::TermItem
                        | K::LetBinding
                        | K::Parenthesized
                        | K::Args
                        | K::FuncCall
                        | K::Named
                )
            {
                return None;
            }
            let key = (base, node.kind());
            let children = node.children().as_slice();
            let scope = self.scopes.entry(key).or_default();
            let i = scope.locate(children, base, range.start)?;
            path.push((key, children, i));
            base = scope.start(base, i);
            node = children.get(i)?;
            if base + node.len() < range.end {
                return None;
            }
        }
        if base != range.start
            || node.len() != range.len()
            || node.cast::<ast::Equation>()?.block() != display
        {
            return None;
        }
        let mut needed = Names::default();
        references(node, &mut needed, 0)?;
        let mut scopes = Vec::new();
        let mut budget = MAX_BYTES;
        let mut remaining = MAX_DECLARATIONS;
        for (key, children, i) in path.into_iter().rev() {
            if !matches!(key.1, K::Code | K::Markup) {
                continue;
            }
            let scope = self.scopes.get(&key)?;
            let count = scope.declarations.partition_point(|j| *j < i);
            remaining = remaining.checked_sub(count)?;
            let mut selected = Vec::new();
            for &j in scope.declarations[..count].iter().rev() {
                let Some(init) = select(&children[j], &mut needed)? else {
                    continue;
                };
                let mut start = scope.start(key.0, j);
                if j > 0 && children[j - 1].kind() == K::Hash {
                    start -= 1;
                }
                let range = start..scope.ends[j];
                budget = budget.checked_sub(range.len() + 3)?;
                references(init, &mut needed, 0)?;
                selected.push(range);
            }
            scopes.push(selected);
        }
        Some(Prelude { scopes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_thousand_equations_extend_one_prefix_only_as_requested() {
        let mut source = Source::detached("$x$\n".repeat(5000));
        let mut index = Index::default();
        let prefix_len = |index: &Index| index.scopes[&(0, K::Markup)].ends.len();
        for n in 0..32 {
            let start = n * 4;
            assert!(index.resolve(&source, &(start..start + 3), false).is_some());
        }
        assert_eq!(prefix_len(&index), 63);
        let last = source.text().len() - 4;
        assert!(index.resolve(&source, &(last..last + 3), false).is_some());
        let deep_len = prefix_len(&index);
        assert!(index.resolve(&source, &(0..3), false).is_some());
        assert_eq!(prefix_len(&index), deep_len);
        let rule = "#show math.equation: it => it\n";
        source.edit(0..0, rule);
        let offset = rule.len();
        assert!(
            index
                .resolve(&source, &(offset..offset + 3), false)
                .is_none()
        );
        assert!(prefix_len(&index) < 10);
    }
}
