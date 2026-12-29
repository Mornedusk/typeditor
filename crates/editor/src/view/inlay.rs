//! Pure syntax metadata. The incremental parser owns the declaration index;
//! no VM, source mutation or compilation is involved.
use super::*;
use typst_syntax::{
    LinkedNode, SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode, Expr, Unit},
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlayHintsConfig {
    pub enabled: bool,
    pub parameter_names: bool,
    pub inferred_types: bool,
}
impl Default for InlayHintsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            parameter_names: true,
            inferred_types: true,
        }
    }
}

impl EditorView {
    pub fn set_inlay_hints(&mut self, config: InlayHintsConfig, cx: &mut Context<Self>) {
        if self.hint_config != config {
            self.hint_config = config;
            self.analysis.invalidate_hints();
            self.projection.invalidate();
            cx.notify();
        }
    }
    pub fn inlay_hints_config(&self) -> InlayHintsConfig {
        self.hint_config
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hint {
    pub at: usize,
    pub label: SharedString,
}

#[derive(Default)]
pub(super) struct Index(rustc_hash::FxHashMap<String, Vec<Binding>>);
struct Binding {
    end: usize,
    params: Vec<String>,
}

fn signature(binding: ast::LetBinding<'_>) -> Vec<String> {
    let Some(Expr::Closure(f)) = binding.init() else {
        return vec![];
    };
    f.params()
        .children()
        .filter_map(|p| match p {
            ast::Param::Pos(ast::Pattern::Normal(Expr::Ident(i))) => Some(i.as_str().to_owned()),
            ast::Param::Pos(_) => Some(String::new()),
            _ => None,
        })
        .collect()
}

impl Index {
    pub fn record(&mut self, node: &SyntaxNode, base: usize) {
        if !node.diagnosis().errors
            && let Some(binding) = node.cast::<ast::LetBinding>()
        {
            for name in binding.kind().bindings() {
                let entries = self.0.entry(name.as_str().to_owned()).or_default();
                let end = base + node.len();
                let i = entries.partition_point(|b| b.end < end);
                entries.insert(
                    i,
                    Binding {
                        end,
                        params: signature(binding),
                    },
                );
            }
        }
    }
    pub fn rebase(&mut self, old: Range<usize>, shift: impl Fn(usize) -> usize) {
        self.0.retain(|_, list| {
            list.retain_mut(|b| {
                if b.end <= old.start {
                    return true;
                }
                if b.end <= old.end {
                    return false;
                }
                b.end = shift(b.end);
                true
            });
            !list.is_empty()
        });
    }
    fn resolve(&self, name: &str, at: usize) -> Option<&[String]> {
        let list = self.0.get(name)?;
        let pos = list.partition_point(|b| b.end <= at).checked_sub(1)?;
        Some(&list[pos].params)
    }
    pub fn extract(
        &self,
        node: &SyntaxNode,
        base: usize,
        range: &Range<usize>,
        config: InlayHintsConfig,
        out: &mut Vec<Hint>,
    ) {
        if !config.enabled {
            return;
        }
        let mut walk = Walk {
            index: self,
            base,
            range,
            config,
            out,
            locals: Vec::new(),
        };
        walk.visit(&LinkedNode::new(node));
    }
}

fn builtin(name: &str, index: usize, n: usize) -> Option<&'static str> {
    let names: &[&str] = match name {
        "image" => &["path"],
        "figure" | "heading" | "footnote" | "box" | "block" => &["body"],
        "link" => &["dest", "body"],
        "cite" => &["key"],
        "rgb" if n == 1 => &["hex"],
        "rgb" => &["red", "green", "blue", "alpha"],
        "luma" => &["lightness", "alpha"],
        "cmyk" => &["cyan", "magenta", "yellow", "key"],
        "table" | "grid" => return Some("children"),
        "pad" if n == 1 => &["body"],
        "pad" => &["amount", "body"],
        "align" => &["alignment", "body"],
        "place" if n == 1 => &["body"],
        "place" => &["alignment", "body"],
        "rotate" if n == 1 => &["body"],
        "rotate" => &["angle", "body"],
        "scale" if n == 1 => &["body"],
        "scale" => &["factor", "body"],
        _ => return None,
    };
    names.get(index).copied()
}

struct Walk<'a> {
    index: &'a Index,
    base: usize,
    range: &'a Range<usize>,
    config: InlayHintsConfig,
    out: &'a mut Vec<Hint>,
    locals: Vec<(String, Vec<String>)>,
}
impl Walk<'_> {
    fn resolve(&self, name: &str, at: usize) -> Option<&[String]> {
        self.locals
            .iter()
            .rev()
            .find(|(s, _)| s == name)
            .map(|(_, p)| p.as_slice())
            .or_else(|| self.index.resolve(name, at))
    }
    fn ty(&self, expr: Expr<'_>, at: usize) -> Option<&'static str> {
        Some(match expr {
            Expr::Int(_) => "int",
            Expr::Float(_) => "float",
            Expr::Bool(_) => "bool",
            Expr::Str(_) => "str",
            Expr::Array(_) => "array",
            Expr::Dict(_) => "dict",
            Expr::ContentBlock(_) => "content",
            Expr::Closure(_) => "function",
            Expr::Parenthesized(p) => return self.ty(p.expr(), at),
            Expr::Unary(u) if matches!(u.op(), ast::UnOp::Neg | ast::UnOp::Pos) => {
                return self.ty(u.expr(), at).filter(|s| {
                    matches!(
                        *s,
                        "int" | "float" | "length" | "angle" | "ratio" | "fraction"
                    )
                });
            }
            Expr::Numeric(n) => match n.get().1 {
                Unit::Deg | Unit::Rad => "angle",
                Unit::Fr => "fraction",
                Unit::Percent => "ratio",
                _ => "length",
            },
            Expr::FuncCall(f) => {
                let Expr::Ident(i) = f.callee() else {
                    return None;
                };
                if self.resolve(i.as_str(), at).is_some() {
                    return None;
                }
                match i.as_str() {
                    "rgb" | "luma" | "cmyk" | "oklab" | "oklch" | "hsl" | "hsv" => "color",
                    "int" => "int",
                    "float" => "float",
                    "str" => "str",
                    "array" => "array",
                    "dictionary" => "dict",
                    "image" | "figure" | "heading" | "text" | "box" | "block" | "link" | "cite"
                    | "footnote" | "table" | "grid" | "pad" | "align" | "place" | "rotate"
                    | "scale" => "content",
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
    fn emit(&mut self, at: usize, label: String) {
        if self.range.contains(&at) && self.out.len() < 1024 {
            let mut count = 0;
            let label: String = label
                .graphemes(true)
                .take_while(|g| {
                    count += g.chars().count();
                    count <= 50
                })
                .collect();
            self.out.push(Hint {
                at,
                label: label.into(),
            });
        }
    }
    fn visit(&mut self, node: &LinkedNode<'_>) {
        let start = self.base + node.offset();
        if start >= self.range.end
            || self.out.len() >= 1024
            || matches!(node.kind(), K::Equation | K::Math | K::Error)
        {
            return;
        }
        let binding = node.get().cast::<ast::LetBinding>();
        if start + node.len() <= self.range.start && binding.is_none() {
            return;
        }
        // Do not infer inside a malformed expression. Markup itself can
        // contain independent valid siblings on either side of the error.
        if node.diagnosis().errors && matches!(node.kind(), K::LetBinding | K::FuncCall | K::Args) {
            return;
        }
        if !node.diagnosis().errors {
            if self.config.inferred_types
                && let Some(b) = binding
                && let Some(expr) = b.init()
                && let Some(name) = match b.kind() {
                    ast::LetBindingKind::Closure(name)
                    | ast::LetBindingKind::Normal(ast::Pattern::Normal(Expr::Ident(name))) => {
                        Some(name)
                    }
                    _ => None,
                }
                && let Some(ty) = self.ty(expr, start)
                && let Some(id) = node.find(name.span())
            {
                self.emit(self.base + id.range().end, format!(": {ty}"));
            }
            if self.config.parameter_names
                && let Some(call) = node.get().cast::<ast::FuncCall>()
                && let Expr::Ident(name) = call.callee()
            {
                let name = name.as_str();
                let n = call
                    .args()
                    .items()
                    .filter(|a| matches!(a, ast::Arg::Pos(_)))
                    .count();
                let mut i = 0;
                for arg in call.args().items() {
                    let expr = match arg {
                        ast::Arg::Pos(expr) => expr,
                        ast::Arg::Named(_) => continue,
                        ast::Arg::Spread(_) => break,
                    };
                    let label = match self.resolve(name, start) {
                        Some(names) => names.get(i).map(String::as_str),
                        None => builtin(name, i, n),
                    };
                    i += 1;
                    if let Some(label) = label
                        && !label.is_empty()
                        && !matches!(expr,Expr::Ident(id) if id.as_str()==label)
                        && let Some(arg) = node.find(expr.span())
                    {
                        self.emit(self.base + arg.offset(), format!("{label}:"));
                    }
                }
            }
        }
        let mark = self.locals.len();
        if node.kind() == K::Closure
            && let Some(f) = node.get().cast::<ast::Closure>()
        {
            for p in f.params().children() {
                if let ast::Param::Pos(pattern) = p {
                    for id in pattern.bindings() {
                        self.locals.push((id.as_str().to_owned(), vec![]));
                    }
                }
            }
        }
        if start + node.len() > self.range.start {
            for child in node.children() {
                if child.offset() + self.base >= self.range.end {
                    break;
                }
                self.visit(&child);
            }
        }
        self.locals.truncate(mark);
        if let Some(b) = binding {
            for id in b.kind().bindings() {
                self.locals.push((id.as_str().to_owned(), signature(b)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parameter_names_respect_scope_visibility_math_and_named_arguments() {
        let source = Source::detached(
            "#let f(x, line, opt: 0) = x\n#image(\"p.png\",width: 2cm) #f(x, 9, opt: 3) $ #f(1,2) $ #rgb(1,2,3)",
        );
        let mut index = Index::default();
        for n in LinkedNode::new(source.root()).children() {
            index.record(n.get(), n.offset());
        }
        let start = source.text().find("#image").unwrap();
        let mut hints = vec![];
        index.extract(
            source.root(),
            0,
            &(start..source.text().len()),
            Default::default(),
            &mut hints,
        );
        assert_eq!(
            hints.iter().map(|h| h.label.as_ref()).collect::<Vec<_>>(),
            ["path:", "line:", "red:", "green:", "blue:"]
        );
        assert_eq!(hints[1].at, source.text().find("9,").unwrap());
    }
    #[test]
    fn distant_declaration_updates_incrementally_and_errors_are_excluded() {
        let id = Source::detached("").id();
        let mut parser = syntax::Parser::default();
        let middle = "#let unrelated = 1\n".repeat(500);
        for (i, name) in ["original", "changed"].into_iter().enumerate() {
            let text = format!("#let showit({name})=1\n{middle}#showit(5)\n#rgb(1,2,");
            let start = text.find("#showit").unwrap();
            let range = start..text.len();
            let mut changes = text::Unchanged::default();
            if i == 1 {
                changes.merge(12, text.len() - 12 - name.len());
            }
            parser.analyze(
                id,
                Rope::from(text.as_str()),
                syntax::Request {
                    rev: FileRev(i as u64 + 1),
                    visible: vec![range.clone()],
                    cursor: start,
                },
                changes,
            );
            let (root, base) = parser.window(range.clone());
            assert!(base > 1000);
            let mut hints = vec![];
            parser
                .signatures
                .extract(&root, base, &range, Default::default(), &mut hints);
            assert_eq!(hints.len(), 1);
            assert_eq!(hints[0].label.as_ref(), format!("{name}:"));
        }
    }
    #[test]
    fn literal_types_and_independent_options() {
        let s = Source::detached(
            "#let i=1\n#let f=1.2\n#let s=\"ab\"\n#let b=true\n#let x=2cm\n#let t=4deg\n#let r=5%\n#let a=2fr\n#let c=rgb(1,2,3)\n#let v=(1,)\n#let d=(x: 1)\n#let body=[字]\n#let g(z)=z\n#let unknown=foo()",
        );
        let mut hints = vec![];
        for enabled in [false, true] {
            Index::default().extract(
                s.root(),
                0,
                &(0..s.text().len()),
                InlayHintsConfig {
                    enabled,
                    parameter_names: false,
                    inferred_types: true,
                },
                &mut hints,
            );
            if !enabled {
                assert!(hints.is_empty());
            }
        }
        assert_eq!(
            hints.iter().map(|h| h.label.as_ref()).collect::<Vec<_>>(),
            [
                ": int",
                ": float",
                ": str",
                ": bool",
                ": length",
                ": angle",
                ": ratio",
                ": fraction",
                ": color",
                ": array",
                ": dict",
                ": content",
                ": function"
            ]
        );
    }
}
