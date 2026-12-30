//! Standalone, offline math for callers without an editor document.
use super::{math, vector};
use gpui::{AnyElement, App, IntoElement, Pixels, Point, Styled, Window, canvas, point, px};
use std::sync::Arc;
use typst_syntax::Source;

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
/// 256-entry LRU and ages comemo every 32 fresh Typst calls.
#[derive(Default)]
pub struct MathSnippetCompiler {
    compiler: math::Compiler,
}

#[derive(Clone)]
pub struct RenderedMathSnippet {
    list: Arc<vector::VectorMathDisplayList>,
}

// The lexical resolver copies only referenced declarations. Keep these
// bindings local to MiTeX, with no project, package or network access.
const TEX_PRELUDE: &str = r#"#let mitexsqrt = math.sqrt
#let textmath = text
#let mitexdisplay = math.display
#let mitexinline = math.inline
#let mitexmathbf = math.bold
#let mitexoverbrace = math.overbrace
#let mitexunderbrace = math.underbrace
#let pmatrix = math.mat.with(delim: "(")
#let bmatrix = math.mat.with(delim: "[")
#let matrix = math.mat.with(delim: none)
"#;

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
    let mut depth = 0usize;
    let mut chars = input.chars();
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
                chars.next()?;
            }
            '{' if depth >= 48 => return None,
            '{' => depth += 1,
            '}' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    std::panic::catch_unwind(|| mitex::convert_math(input, None))
        .ok()?
        .ok()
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
                (TEX_PRELUDE, converted.trim())
            }
        };
        // MiTeX lowers literal text (e.g. units) to #textmath[...];.
        // Allow that binding only, never arbitrary chat interpolations or
        // an early end to the synthetic equation.
        if expression.is_empty()
            || expression.len() > math::MAX_FORMULA
            || expression.contains('$')
            || expression
                .split('#')
                .skip(1)
                .any(|tail| key.dialect != MathDialect::Latex || !tail.starts_with("textmath["))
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
        self.list.paint(
            origin + point(px(0.), px(self.baseline())),
            window,
            &mut vector::Uploads::default(),
        );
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
                    assert!(snippet.list.images().next().is_none());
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
    fn malformed_snippets_fall_back_to_source() {
        let mut compiler = MathSnippetCompiler::new();
        for src in [r"\frac{a}{", r"\alpha}", r"\", "", r"\def\a{\a}\a"] {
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
