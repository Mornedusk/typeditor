//! Shared GPUI-free Typst source outline walker.

use crate::contracts::{FileId, OutlineKind};
use std::collections::HashMap;
use typst_syntax::{
    Source, SyntaxKind, VirtualRoot,
    ast::{Arg, AstNode, Equation, Expr, FuncCall, Heading, Label},
};

pub(crate) const EXCERPT_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceOutlineEntry {
    pub id: u64,
    pub kind: OutlineKind,
    pub title: String,
    pub level: u8,
    pub byte_offset: usize,
    pub label: Option<String>,
}

// FNV-1a over explicit fields. FileId's raw intern number depends on load
// order, so use the rooted virtual path, including package identity.
#[derive(Clone, Copy)]
pub(crate) struct OutlineIds(u64);

impl OutlineIds {
    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }

    pub(crate) fn new(file: FileId) -> Self {
        let mut seed = Self(0xcbf29ce484222325);
        if let VirtualRoot::Package(package) = file.root() {
            seed.feed(package.to_string().as_bytes());
        }
        seed.feed(&[0]);
        seed.feed(file.vpath().get_with_slash().as_bytes());
        seed
    }

    pub(crate) fn entry(mut self, kind: OutlineKind, offset: usize, instance: usize) -> u64 {
        self.feed(&[kind as u8]);
        self.feed(&(offset as u64).to_le_bytes());
        self.feed(&(instance as u64).to_le_bytes());
        self.0
    }
}

fn table_body(body: Expr<'_>) -> bool {
    let mut pending = vec![body];
    while let Some(expr) = pending.pop() {
        match expr {
            Expr::FuncCall(call) if matches!(call.callee(), Expr::Ident(name) if name.as_str() == "table") =>
            {
                return true;
            }
            Expr::ContentBlock(block) => pending.extend(block.body().exprs()),
            Expr::Parenthesized(group) => pending.push(group.expr()),
            _ => {}
        }
    }
    false
}

// Limit excerpts even for large tables. Avoid SyntaxNode::full_text, which
// recursively flattens the whole subtree before truncation.
fn excerpt(expr: Expr<'_>) -> String {
    let node = match expr {
        Expr::ContentBlock(block) => block.body().to_untyped(),
        Expr::Str(text) => return text.get().chars().take(EXCERPT_CHARS).collect(),
        _ => expr.to_untyped(),
    };
    let mut stack = vec![node];
    let leaves = std::iter::from_fn(|| {
        while let Some(node) = stack.pop() {
            if node.children().len() == 0 {
                return Some(node.leaf_text().as_str());
            }
            stack.extend(node.children().rev());
        }
        None
    });
    leaves
        .flat_map(str::chars)
        .take(EXCERPT_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn classify_call(call: FuncCall<'_>, in_figure: bool) -> Option<(OutlineKind, u8, String, bool)> {
    use OutlineKind::*;
    let (mut kind, figure) = match call.callee() {
        Expr::Ident(name) => match name.as_str() {
            "heading" => (Heading, false),
            "figure" => (Figure, true),
            "table" if !in_figure => (Table, false),
            _ => return None,
        },
        Expr::FieldAccess(field)
            if field.field().as_str() == "equation"
                && matches!(field.target(), Expr::Ident(id) if id.as_str() == "math") =>
        {
            (Equation, false)
        }
        _ => return None,
    };
    let mut level = u8::from(kind == Heading);
    let mut body = None;
    let mut caption = None;
    let mut explicit = None;
    let mut block = false;
    for arg in call.args().items() {
        match arg {
            Arg::Pos(expr) if body.is_none() => body = Some(expr),
            Arg::Named(pair) => match (pair.name().as_str(), pair.expr()) {
                ("caption", expr) => caption = Some(expr),
                ("level", Expr::Int(n)) if kind == Heading => level = n.get().clamp(1, 255) as u8,
                ("block", Expr::Bool(b)) if kind == Equation => block = b.get(),
                ("kind", Expr::Auto(_)) => {}
                ("kind", expr) if figure => {
                    explicit = Some(matches!(expr, Expr::Ident(id) if id.as_str() == "table"))
                }
                _ => {}
            },
            _ => {}
        }
    }
    if kind == Equation && !block {
        return None;
    }
    if figure && explicit.unwrap_or_else(|| body.is_some_and(table_body)) {
        kind = Table;
    }
    let title = caption.or(body).map(excerpt).unwrap_or_default();
    Some((kind, level, title, figure))
}

/// Source-order entries without evaluation or page layout. A label keeps its
/// own jump target and also annotates an adjacent item on the same line.
pub fn extract_source_outline(source: &Source) -> Vec<SourceOutlineEntry> {
    let ids = OutlineIds::new(source.id());
    let mut entries: Vec<SourceOutlineEntry> = Vec::new();
    let mut endings = HashMap::<usize, usize>::new();
    let mut pending = vec![(source.root(), 0usize, false)];
    while let Some((node, offset, mut in_figure)) = pending.pop() {
        let end = offset + node.len();
        let text = || &source.text()[offset..end];
        let item = match node.kind() {
            SyntaxKind::Heading => node.cast::<Heading>().map(|heading| {
                let level = heading.depth().get().min(255) as u8;
                let title = text()
                    .trim_start_matches('=')
                    .trim()
                    .chars()
                    .take(EXCERPT_CHARS)
                    .collect();
                (OutlineKind::Heading, level, title, false)
            }),
            SyntaxKind::Equation if node.cast::<Equation>().is_some_and(|eq| eq.block()) => Some((
                OutlineKind::Equation,
                0,
                text()
                    .trim_matches('$')
                    .trim()
                    .chars()
                    .take(EXCERPT_CHARS)
                    .collect(),
                false,
            )),
            SyntaxKind::Label => node.cast::<Label>().map(|label| {
                let key = label.get();
                let before = source.text()[..offset].trim_end_matches([' ', '\t']).len();
                if let Some(&row) = endings.get(&before) {
                    entries[row].label = Some(key.to_owned());
                }
                (OutlineKind::Label, 0, key.to_owned(), false)
            }),
            SyntaxKind::FuncCall => node
                .cast::<FuncCall>()
                .and_then(|call| classify_call(call, in_figure)),
            _ => None,
        };
        if let Some((kind, level, title, figure)) = item {
            in_figure |= figure;
            if kind != OutlineKind::Label {
                endings.entry(end).or_insert(entries.len());
            }
            entries.push(SourceOutlineEntry {
                id: ids.entry(kind, offset, 0),
                kind,
                title,
                level,
                byte_offset: offset,
                label: None,
            });
        }
        // Reverse child offsets preserve preorder without recursive parent
        // links or a recursive drop chain on deeply nested syntax.
        let mut at = end;
        for child in node.children().rev() {
            at -= child.len();
            pending.push((child, at, in_figure));
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutlineKind::*;
    use typst_syntax::{RootedPath, VirtualPath};

    #[test]
    fn headings_and_adjacent_labels_preserve_source_targets() {
        let source = Source::detached(
            "= Chapter <intro>\n== Section\n=== Details <deep>\n<alone>\n#heading(level: 4)[More]",
        );
        let rows = extract_source_outline(&source);
        assert_eq!(
            rows.iter()
                .map(|e| (e.kind, e.level, e.title.as_str()))
                .collect::<Vec<_>>(),
            [
                (Heading, 1, "Chapter"),
                (Label, 0, "intro"),
                (Heading, 2, "Section"),
                (Heading, 3, "Details"),
                (Label, 0, "deep"),
                (Label, 0, "alone"),
                (Heading, 4, "More")
            ]
        );
        assert_eq!(rows[0].label.as_deref(), Some("intro"));
        assert_eq!(rows[3].label.as_deref(), Some("deep"));
        assert_eq!(rows[1].byte_offset, source.text().find("<intro>").unwrap());
        assert!(rows[4].label.is_none());
    }

    #[test]
    fn table_wrappers_keep_captions_and_nested_display_math() {
        let source = Source::detached(
            r#"#figure([#table([$ x $])],caption: [Results]) <tab>
#figure(table([A]),kind: image,caption: [Plot])
#table([Unwrapped])
#figure([Custom], kind: table)
Inline $x$.
$
   x = y
   + 2
$ <eq>"#,
        );
        let rows = extract_source_outline(&source);
        assert_eq!(
            rows.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [
                Table, Equation, Label, Figure, Table, Table, Equation, Label
            ]
        );
        assert_eq!(rows[0].title, "Results");
        assert_eq!(rows[0].label.as_deref(), Some("tab"));
        assert_eq!(rows[3].title, "Plot");
        assert_eq!(rows[4].title, "Unwrapped");
        assert_eq!(rows[6].title, "x = y\n   + 2");
        assert_eq!(rows[6].label.as_deref(), Some("eq"));
    }

    #[test]
    fn source_excerpts_stop_at_the_shared_unicode_boundary() {
        let expected = "é".repeat(512);
        let text = format!("{expected}終");
        let source = Source::detached(format!(
            "= {text}\n$ {text} $\n#heading[{text}]\n#heading(\"{text}\")"
        ));
        let rows = extract_source_outline(&source);
        assert_eq!(
            rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
            [Heading, Equation, Heading, Heading]
        );
        for row in rows {
            assert_eq!(row.title, expected);
        }
    }

    #[test]
    fn explicit_equation_calls_default_to_inline() {
        let source = Source::detached(
            "#math.equation[A]\n#math.equation(block: false)[B]\n#math.equation(block: true)[C]",
        );
        let rows = extract_source_outline(&source);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, Equation);
        assert_eq!(rows[0].title, "C");
    }

    #[test]
    fn identities_are_stable_across_reparse_and_separate_files_and_instances() {
        let file = |path: &str| {
            RootedPath::new(VirtualRoot::Project, VirtualPath::new(path).unwrap()).intern()
        };
        let a = file("a.typ");
        let mut src = Source::new(a, "= Old".into());
        let id = extract_source_outline(&src)[0].id;
        src.edit(2..5, "New");
        assert_eq!(extract_source_outline(&src)[0].id, id);
        assert_ne!(OutlineIds::new(file("b.typ")).entry(Heading, 0, 0), id);
        assert_ne!(OutlineIds::new(a).entry(Heading, 0, 1), id);
        assert_ne!(OutlineIds::new(a).entry(Heading, 1, 0), id);
    }
}
