//! Standalone, offline math for callers without an editor document.
use super::{math, vector};
use gpui::{AnyElement, App, IntoElement, Pixels, Point, Styled, Window, canvas, point, px};
use std::sync::{Arc, LazyLock};
use typst::foundations::Repr;
use typst_syntax::{
    FileId, RootedPath, Source, SyntaxKind, SyntaxNode, VirtualPath, VirtualRoot, ast,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MathDialect {
    Typst,
    Latex,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MathSnippetKey {
    pub dialect: MathDialect,
    pub source: String,
    pub display: bool,
    /// Logical pixel size in sixty-fourths.
    pub font_size_q: u32,
    pub fg_rgb: u32,
    /// Device scale encoded with f32::to_bits.
    pub scale_bits: u32,
}

/// Keep one per background worker. The editor compiler owns the weighted
/// 256-entry LRU and requests core maintenance every 32 fresh Typst calls.
#[derive(Default)]
pub struct MathSnippetCompiler {
    compiler: math::Compiler,
}

#[derive(Clone)]
pub struct RenderedMathSnippet {
    list: Arc<vector::VectorMathDisplayList>,
}

// Vendored unmodified from https://github.com/mitex-rs/mitex/tree/main/packages/mitex
// (Apache-2.0, see math_service/LICENSE-APACHE). The Rust converter replaces
// the WASM plugin. Only the isolated, project-free world sees these modules.
const TEX_IMPORT: &str = "#import \"/mitex/render.typ\": mitex\n";
// The single evaluation below uses the same math grammar validated in Rust.
const RENDER: &str = r#"#import "specs/standard.typ": scope
#let mitex-scope = scope
// MiTeX 0.2.4's emitter still writes the pre-0.15 name for partial.
#mitex-scope.insert("diff", math.partial)
// Typst 0.15 requires one Unicode delimiter rather than a two-character string.
#mitex-scope.insert("Vmatrix", math.mat.with(delim: "‖"))
#let mitex(expr) = eval(expr, mode: "math", scope: mitex-scope)
"#;

// Upstream uses eval for the dimensions of raisebox, hspace and vspace.
// Shadow it within this module only: a length is a number and a unit,
// never another program supplied by the chat.
const STANDARD: &str = concat!(
    r#"#let eval(length) = {
  let unit = ("pt": 1pt, "mm": 1mm, "cm": 1cm, "in": 1in, "em": 1em).at(length.slice(-2))
  float(length.slice(0, -2)) * unit
}
"#,
    include_str!("math_service/specs/standard.typ")
);

// MiTeX 0.2.4's built-in parser table predates several AMS environments.
// Generate it once from the same definitions that provide the handlers,
// just as the upstream package build does.
static COMMANDS: LazyLock<Option<mitex::CommandSpec>> = LazyLock::new(|| {
    let value = math::Compiler::embedded_metadata(
        "#import \"/mitex/specs/standard.typ\": package\n#metadata(package.spec)",
    )?;
    let spec: mitex::JsonCommandSpec =
        serde_json::from_value(serde_json::to_value(value).ok()?).ok()?;
    Some(spec.into())
});

pub(super) fn embedded_source(id: FileId) -> Option<Source> {
    static MODULES: LazyLock<[Source; 3]> = LazyLock::new(|| {
        [
            ("mitex/render.typ", RENDER),
            (
                "mitex/prelude.typ",
                include_str!("math_service/prelude.typ"),
            ),
            ("mitex/specs/standard.typ", STANDARD),
        ]
        .map(|(path, text)| {
            let path = VirtualPath::new(path).expect("fixed MiTeX module path");
            Source::new(
                RootedPath::new(VirtualRoot::Project, path).intern(),
                text.into(),
            )
        })
    });
    MODULES.iter().find(|module| module.id() == id).cloned()
}

fn strip_delimiters(input: &str) -> &str {
    let input = input.trim();
    for (left, right) in [("$$", "$$"), ("$", "$"), (r"\(", r"\)"), (r"\[", r"\]")] {
        if let Some(inner) = input.strip_prefix(left).and_then(|s| s.strip_suffix(right)) {
            return inner.trim();
        }
    }
    input
}

// MiTeX recovers incomplete groups. Require complete groups in a streaming
// chat snippet and bound recursion before entering the converter.
fn latex(input: &str) -> Option<String> {
    let spec = COMMANDS.as_ref()?;
    let mut depth = 0usize;
    let mut chars = input.chars();
    let mut environments = Vec::new();
    let mut normalized = String::new();
    let mut start = 0;
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let command = chars
                    .as_str()
                    .split(|ch: char| !ch.is_ascii_alphabetic())
                    .next()?;
                if matches!(
                    command,
                    "def"
                        | "newcommand"
                        | "renewcommand"
                        | "providecommand"
                        | "DeclareRobustCommand"
                        | "newenvironment"
                        | "renewenvironment"
                ) {
                    return None;
                }
                // A control symbol consumes one scalar, including a second
                // backslash or an escaped brace. A word leaves its arguments.
                if command.is_empty() {
                    chars.next()?;
                } else {
                    chars = chars.as_str()[command.len()..].chars();
                    // The converter parses with our spec but emits with its
                    // bundled table. Canonicalize equivalent environments
                    // through the official aliases before both stages.
                    if matches!(command, "begin" | "end") {
                        let rest = chars.as_str().trim_start().strip_prefix('{')?;
                        let (name, tail) = rest.split_once('}')?;
                        if command == "begin" {
                            if environments.len() >= 48 {
                                return None;
                            }
                            environments.push(name);
                        } else if environments.pop() != Some(name) {
                            return None;
                        }
                        if let Some(alias) = spec.get_env(name)?.alias.as_deref()
                            && alias != name
                            && spec.get_env(alias).is_some()
                        {
                            let at = input.len() - rest.len();
                            normalized.push_str(&input[start..at]);
                            normalized.push_str(alias);
                            start = at + name.len();
                        }
                        chars = tail.chars();
                    }
                }
            }
            '#' => return None,
            '{' if depth >= 48 => return None,
            '{' => depth += 1,
            '}' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    if depth != 0 || !environments.is_empty() {
        return None;
    }
    let input = if start == 0 {
        input
    } else {
        normalized.push_str(&input[start..]);
        &normalized
    };
    let output = std::panic::catch_unwind(|| mitex::convert_math(input, Some(spec.clone())))
        .ok()?
        .ok()?;
    let expr = output.trim();
    if expr.is_empty()
        || expr.len() > math::MAX_FORMULA
        || !safe_math(&typst_syntax::parse_math(expr))
    {
        return None;
    }
    Some(format!("#mitex({})", expr.repr()))
}

// Validate each code interpolation, even inside nested text. A name prefix
// alone cannot exclude chained calls, arbitrary arguments or code blocks.
fn safe_math(node: &SyntaxNode) -> bool {
    let children = node.children().as_slice();
    !node.diagnosis().errors
        && children.iter().enumerate().all(|(i, child)| {
            if child.kind() == SyntaxKind::Hash {
                children
                    .get(i + 1)
                    .and_then(SyntaxNode::cast)
                    .is_some_and(safe_call)
            } else {
                safe_math(child)
            }
        })
}

fn safe_call(call: ast::FuncCall<'_>) -> bool {
    let mut args = call.args().items();
    match call.callee() {
        ast::Expr::Ident(id) => {
            matches!(
                id.as_str(),
                "textmath"
                    | "textmd"
                    | "textnormal"
                    | "textbf"
                    | "textit"
                    | "textrm"
                    | "textup"
                    | "textsf"
                    | "texttt"
                    | "strong"
                    | "emph"
            ) && matches!(args.next(), Some(ast::Arg::Pos(ast::Expr::ContentBlock(_))))
                && args.next().is_none()
        }
        ast::Expr::FieldAccess(field) => {
            matches!(field.target(), ast::Expr::Ident(id) if id.as_str() == "math")
                && field.field().as_str() == "equation"
                && matches!(args.next(), Some(ast::Arg::Named(n)) if n.name().as_str() == "block" && matches!(n.expr(), ast::Expr::Bool(_)))
                && matches!(args.next(), Some(ast::Arg::Pos(ast::Expr::Equation(_))))
                && args.next().is_none()
        }
        _ => false,
    }
}

impl MathSnippetCompiler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Compile an expression on the calling worker. Unsupported or incomplete
    /// input stays as source text in the caller. A full cache returns a
    /// caller-owned snippet with the same painting and retirement semantics.
    pub fn compile_snippet(&mut self, key: &MathSnippetKey) -> Option<RenderedMathSnippet> {
        if key.source.len() > math::MAX_FORMULA {
            return None;
        }
        let input = strip_delimiters(&key.source);
        let converted;
        let (prelude, expression) = match key.dialect {
            MathDialect::Typst => ("", input),
            MathDialect::Latex => {
                converted = latex(input)?;
                (TEX_IMPORT, converted.as_str())
            }
        };
        if expression.is_empty()
            || expression.len() > math::MAX_FORMULA
            || (key.dialect == MathDialect::Typst && expression.contains(['$', '#']))
        {
            return None;
        }
        let pad = if key.display { " " } else { "" };
        let source = Source::detached(format!("{prelude}${pad}{expression}{pad}$"));
        let list = self.compiler.compile(math::FormulaRequest {
            source: &source,
            range: prelude.len()..source.text().len(),
            display: key.display,
            provider: None,
            build: Default::default(),
            size: key.font_size_q as f32 / 64.,
            fg: key.fg_rgb,
            scale: f32::from_bits(key.scale_bits),
        })?;
        Some(RenderedMathSnippet { list })
    }
}

/// The root element ID and this private state type identify one budget per
/// GPUI window. GPUI drops the state when snippets leave the render tree.
#[derive(Default)]
struct SnippetFrame {
    uploads: vector::Uploads,
    started: std::rc::Rc<std::cell::Cell<bool>>,
}

impl SnippetFrame {
    fn with<R>(window: &mut Window, f: impl FnOnce(&mut vector::Uploads, &mut Window) -> R) -> R {
        static ROOT: LazyLock<gpui::GlobalElementId> = LazyLock::new(Default::default);
        window.with_element_state(&ROOT, |state: Option<Self>, window| {
            let mut frame = state.unwrap_or_default();
            if !frame.started.replace(true) {
                frame.uploads.begin();
                let started = frame.started.clone();
                window.on_next_frame(move |_, _| started.set(false));
            }
            (f(&mut frame.uploads, window), frame)
        })
    }
}

impl RenderedMathSnippet {
    pub fn width(&self) -> f32 {
        self.list.advance
    }
    pub fn height(&self) -> f32 {
        self.list.ascent + self.list.descent
    }
    /// Distance from the top edge to the text baseline, in logical pixels.
    pub fn baseline(&self) -> f32 {
        self.list.ascent
    }

    /// Paint at the top-left of a reserved inline or display box.
    pub fn paint(&self, origin: Point<Pixels>, window: &mut Window) {
        SnippetFrame::with(window, |uploads, window| {
            self.list
                .paint(origin + point(px(0.), px(self.baseline())), window, uploads);
        });
    }

    /// Release any embedded image textures when the last visible owner retires.
    pub fn retire(&self, mut window: Option<&mut Window>, cx: &mut App) {
        for image in self.list.images() {
            cx.drop_image(image.clone(), window.as_deref_mut());
        }
    }
}

impl IntoElement for &RenderedMathSnippet {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        let snippet = self.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| snippet.paint(bounds.origin, window),
        )
        .w(px(self.width()))
        .h(px(self.height()))
        .flex_none()
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAXWELL: [&str; 3] = [
        r"\begin{aligned}
\nabla \cdot \mathbf{D} &= \rho_{\mathrm{f}}, \\
\nabla \cdot \mathbf{B} &= 0, \\
\nabla \times \mathbf{E} &= -\frac{\partial \mathbf{B}}{\partial t}, \\
\nabla \times \mathbf{H} &= \mathbf{J}_{\mathrm{f}} + \frac{\partial \mathbf{D}}{\partial t}
\end{aligned}",
        r"\begin{aligned}
\nabla \cdot \mathbf{E} &= \frac{\rho}{\varepsilon_0}, \\
\nabla \cdot \mathbf{B} &= 0, \\
\nabla \times \mathbf{E} &= -\frac{\partial \mathbf{B}}{\partial t}, \\
\nabla \times \mathbf{B} &= \mu_0 \mathbf{J} + \mu_0 \varepsilon_0 \frac{\partial \mathbf{E}}{\partial t}
\end{aligned}",
        r"\begin{aligned}
\oiint_{\partial \Omega} \mathbf{D} \cdot \mathrm{d}\mathbf{S} &= \iiint_{\Omega} \rho_{\mathrm{f}}\,\mathrm{d}V, \\
\oiint_{\partial \Omega} \mathbf{B} \cdot \mathrm{d}\mathbf{S} &= 0, \\
\oint_{\partial \Sigma} \mathbf{E} \cdot \mathrm{d}\mathbf{l} &= -\frac{\mathrm{d}}{\mathrm{d}t} \iint_{\Sigma} \mathbf{B} \cdot \mathrm{d}\mathbf{S}, \\
\oint_{\partial \Sigma} \mathbf{H} \cdot \mathrm{d}\mathbf{l} &= \iint_{\Sigma} \left( \mathbf{J}_{\mathrm{f}} + \frac{\partial \mathbf{D}}{\partial t} \right) \cdot \mathrm{d}\mathbf{S}
\end{aligned}",
    ];

    #[test]
    fn offline_display_environments() {
        let mut compiler = MathSnippetCompiler::new();
        for src in MAXWELL.into_iter().chain([
            r"\begin{cases}x&x>0\\0&x\leq0\end{cases}",
            r"\begin{pmatrix}a&b\\c&d\end{pmatrix}",
            r"\begin{bmatrix}a&b\\c&d\end{bmatrix}",
            r"\begin{vmatrix}a&b\\c&d\end{vmatrix}",
            r"\begin{Vmatrix}a&b\\c&d\end{Vmatrix}",
            r"\begin{Bmatrix}a&b\\c&d\end{Bmatrix}",
            r"\begin{smallmatrix}a&b\\c&d\end{smallmatrix}",
            r"\begin{gather}a=b\\c=d\end{gather}",
            r"\begin{split}a&=b\\c&=d\end{split}",
            r"\begin{equation}a=b\end{equation}",
            r"\begin{align}a&=b\\c&=d\end{align}",
            r"\begin{align*}a&=b\\c&=d\end{align*}",
            r"\mathcal{L}",
            r"\mathcal{H}",
            r"\mathbb{R}",
            r"\mathfrak{g}",
            r"\boldsymbol{x}",
            r"\operatorname{Re}",
            r"\binom{n}{k}",
            r"\text{for } x > 0",
            r"\left( \frac{a}{b} \right)",
            r"\{ a\, b\; c\! d\ \}",
            r"\mathrm{d}",
            r"\begin{gather*}a=b\\c=d\end{gather*}",
            r"\nabla",
            r"\partial",
            r"\mathbf{E}",
            r"\nabla \cdot \mathbf{D} &= \rho_{\mathrm{f}},",
            r"\sum_{\substack{i=1\\j=2}} a_i",
            r"\overset{x}{y}",
            r"\underset{x}{y}",
            r"\cancel{x}",
            r"\text{hi $x$ ok}",
            r"\textbf{A}",
            r"a\hspace{2pt}b",
        ]) {
            let request = MathSnippetKey {
                display: true,
                ..key(MathDialect::Latex, src)
            };
            let result = compiler
                .compile_snippet(&request)
                .unwrap_or_else(|| panic!("failed {src}: {:?}", latex(src)));
            assert!(result.width() > 0. && result.height() > 0. && result.baseline() > 0.);
            assert!(result.list.images().count() == 1);
            if MAXWELL.contains(&src) {
                assert!(result.height() > 4. * 16., "expected four distinct rows");
            }
        }
    }

    fn key(dialect: MathDialect, source: &str) -> MathSnippetKey {
        MathSnippetKey {
            dialect,
            source: source.into(),
            display: false,
            font_size_q: 16 * 64,
            fg_rgb: 0xd8dee9,
            scale_bits: 1.5f32.to_bits(),
        }
    }

    #[test]
    fn offline_vector_snippets_have_metrics_and_hit_the_shared_cache() {
        fn send<T: Send>() {}
        send::<MathSnippetCompiler>();
        send::<RenderedMathSnippet>();
        let mut compiler = MathSnippetCompiler::new();
        for (dialect, examples) in [
            (
                MathDialect::Latex,
                &[
                    r"\frac{a+b}{c}",
                    r"\int_0^\infty e^{-x^2}\,dx",
                    r"x^{2n+1}",
                    r"\alpha + \beta",
                    r"z = 44\,\text{mm}",
                    r"\displaystyle \mathbf{v} = \frac{d x}{d t}",
                    r"\begin{pmatrix}a&b\\c&d\end{pmatrix}",
                    r"\sqrt{x^2 + y^2}",
                    r"\sum_{i=1}^n",
                    r"k_\parallel \sqrt{k_\parallel^2 + k_\perp^2} = \omega \mu_0 e n_e / B_0",
                ][..],
            ),
            (
                MathDialect::Typst,
                &[
                    r#"W_2 -> W_3, z approx -44 thin "mm""#,
                    "$x^2$",
                    "$$ x^2 $$",
                ][..],
            ),
        ] {
            for &src in examples {
                for display in [false, true] {
                    let mut key = key(dialect, src);
                    key.display = display;
                    let snippet = compiler
                        .compile_snippet(&key)
                        .unwrap_or_else(|| panic!("{key:?} {:?}", latex(src)));
                    assert!(
                        snippet.width() > 0.
                            && snippet.height() >= snippet.baseline()
                            && snippet.baseline() > 0.
                    );
                    assert!(snippet.list.images().count() == 1);
                    assert_eq!(snippet.list.display, display);
                    let cached = compiler.compile_snippet(&key).unwrap();
                    assert!(Arc::ptr_eq(&snippet.list, &cached.list));
                    let _element = snippet.into_element();
                }
            }
        }
    }

    #[test]
    fn cache_separates_rendering_inputs_and_survives_worker_handoff() {
        let base = key(MathDialect::Latex, r"\frac{1}{2}");
        let snippet = std::thread::spawn(move || {
            let mut compiler = MathSnippetCompiler::new();
            let original = compiler.compile_snippet(&base).unwrap();
            for variant in [
                MathSnippetKey {
                    display: true,
                    ..base.clone()
                },
                MathSnippetKey {
                    source: r"\frac{2}{3}".into(),
                    ..base.clone()
                },
                MathSnippetKey {
                    scale_bits: 2f32.to_bits(),
                    ..base.clone()
                },
                MathSnippetKey {
                    fg_rgb: 0,
                    ..base.clone()
                },
                MathSnippetKey {
                    font_size_q: 20 * 64,
                    ..base.clone()
                },
            ] {
                let other = compiler.compile_snippet(&variant).unwrap();
                assert!(!Arc::ptr_eq(&original.list, &other.list));
            }
            assert!(Arc::ptr_eq(
                &original.list,
                &compiler.compile_snippet(&base).unwrap().list
            ));
            original
        })
        .join()
        .unwrap();

        struct Formula(RenderedMathSnippet);
        impl gpui::Render for Formula {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                self.0.into_element()
            }
        }
        let mut app = gpui::TestAppContext::single();
        let window = app.open_window(gpui::size(px(256.), px(128.)), |_, _| {
            Formula(snippet.clone())
        });
        let mut visual = gpui::VisualTestContext::from_window(*window, &app);
        visual.run_until_parked();
        visual.update(|window, cx| snippet.retire(Some(window), cx));
    }

    #[test]
    fn snippet_paint_defers_cold_uploads_until_the_next_frame() {
        struct Formula(RenderedMathSnippet, std::rc::Rc<std::cell::Cell<bool>>);
        impl gpui::Render for Formula {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let snippet = self.0.clone();
                let full = self.1.clone();
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if full.get() {
                            SnippetFrame::with(window, |budget, _| {
                                budget.admit(16 << 20);
                            });
                        }
                        snippet.paint(bounds.origin, window);
                    },
                )
                .w(px(200.))
                .h(px(100.))
            }
        }
        let snippet = MathSnippetCompiler::new()
            .compile_snippet(&key(MathDialect::Typst, "x"))
            .unwrap();
        let image = snippet.list.images().next().unwrap().clone();
        let full = std::rc::Rc::new(std::cell::Cell::new(true));
        let mut app = gpui::TestAppContext::single();
        let window = app.open_window(gpui::size(px(256.), px(128.)), |_, _| {
            Formula(snippet.clone(), full.clone())
        });
        let mut visual = gpui::VisualTestContext::from_window(*window, &app);
        visual.run_until_parked();
        visual.update(|window, cx| {
            assert!(!window.has_image_atlas_entry(&image));
            full.set(false);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            assert!(window.has_image_atlas_entry(&image));
            snippet.retire(Some(window), cx);
        });
    }

    #[test]
    fn long_chat_keeps_all_snippets_live_beyond_cache_capacity() {
        let mut compiler = MathSnippetCompiler::new();
        let formula = |i| key(MathDialect::Typst, &format!("x + {i}"));
        let mut leases = Vec::with_capacity(300);
        for i in 0..300 {
            let snippet = compiler
                .compile_snippet(&formula(i))
                .unwrap_or_else(|| panic!("valid formula #{} was rejected", i + 1));
            assert!(snippet.width() > 0. && snippet.baseline() > 0.);
            leases.push(snippet);
            let (entries, bytes) = compiler.compiler.cache_usage();
            assert!(entries <= 256 && bytes <= 15 * 1024 * 1024 / 2);
        }
        let full = compiler.compiler.cache_usage();
        assert_eq!(full.0, 256);
        let oldest = Arc::downgrade(&leases[0].list);
        let overflow = Arc::downgrade(&leases[256].list);
        let restyled = MathSnippetKey {
            fg_rgb: 0,
            scale_bits: 2f32.to_bits(),
            ..formula(0)
        };
        let alternate = compiler
            .compile_snippet(&restyled)
            .expect("theme and DPI change");
        assert!(!Arc::ptr_eq(&alternate.list, &leases[0].list));
        assert_eq!(compiler.compiler.cache_usage(), full);
        drop(leases);
        assert!(overflow.upgrade().is_none());
        assert!(oldest.upgrade().is_some());

        let admitted = compiler
            .compile_snippet(&formula(256))
            .expect("released slots");
        assert!(oldest.upgrade().is_none());
        assert!(Arc::ptr_eq(
            &admitted.list,
            &compiler.compile_snippet(&formula(256)).unwrap().list
        ));
        assert!(compiler.compile_snippet(&formula(0)).is_some());
    }

    #[test]
    fn byte_pressure_returns_live_outlines_before_slots_are_exhausted() {
        let mut worker = MathSnippetCompiler::new();
        let mut request = key(MathDialect::Typst, &"x ".repeat(96));
        let mut leases = Vec::new();
        for color in 0..256 {
            request.fg_rgb = color;
            let before = worker.compiler.cache_usage();
            let snippet = worker
                .compile_snippet(&request)
                .expect("valid long expression");
            let (entries, bytes) = worker.compiler.cache_usage();
            assert!(bytes <= 15 * 1024 * 1024 / 2);
            if entries == before.0 {
                assert_eq!(bytes, before.1);
                assert_eq!(Arc::strong_count(&snippet.list), 1);
                assert!(snippet.width() > 0.);
                drop(leases);
                let cached = worker.compile_snippet(&request).expect("released bytes");
                assert_eq!(cached.width(), snippet.width());
                assert!(Arc::ptr_eq(
                    &cached.list,
                    &worker.compile_snippet(&request).unwrap().list
                ));
                return;
            }
            leases.push(snippet);
        }
        panic!("the fixture must reach the byte limit before the entry limit");
    }

    #[test]
    fn chat_math_cannot_escape_to_typst_code_or_file_access() {
        let mut compiler = MathSnippetCompiler::new();
        for command in [
            r#"#import "outside.typ": *"#,
            r#"#include "outside.typ""#,
            r#"#read("outside.txt")"#,
            r#"#eval("1+1")"#,
            "#sys.inputs",
            "#panic()",
            "#textmath[#panic()]",
            "#textmath(panic())",
            "#textmath[x].func()",
            r#"#math.equation(block: false, $x$, read("outside"))"#,
        ] {
            assert!(!safe_math(&typst_syntax::parse_math(command)), "{command}");
            for dialect in [MathDialect::Typst, MathDialect::Latex] {
                assert!(compiler.compile_snippet(&key(dialect, command)).is_none());
            }
        }
        for src in [
            r"\text{#read(file)}",
            r"\includegraphics{outside.png}",
            r"\hspace{panic()}",
            r"\vspace{panic()}",
            r"\raisebox{panic()}{x}",
        ] {
            assert!(
                compiler
                    .compile_snippet(&key(MathDialect::Latex, src))
                    .is_none(),
                "{src}"
            );
        }
    }

    #[test]
    fn malformed_snippets_fall_back_to_source() {
        let mut compiler = MathSnippetCompiler::new();
        for src in [
            r"\frac{a}{",
            r"\alpha}",
            r"\",
            "",
            r"\def\a{\a}\a",
            r"\begin{aligned}x",
            r"\begin{align}x\end{equation}",
        ] {
            assert!(
                compiler
                    .compile_snippet(&key(MathDialect::Latex, src))
                    .is_none()
            );
        }
        for src in ["x^", "$$", "#read(\"file\")", "$x$ $y$"] {
            assert!(
                compiler
                    .compile_snippet(&key(MathDialect::Typst, src))
                    .is_none()
            );
        }
    }
}
