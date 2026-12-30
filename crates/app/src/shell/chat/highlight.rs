//! Highlight fenced code during the background Markdown scan. The view only
//! looks up the exact block, and unchanged fences share spans across deltas.
use super::*;
use gpui_base::text::CodeBlock;
use std::{ops::Range, sync::OnceLock};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};
use typeditor_theme::contracts::SyntaxColorTokens as Colors;

type Span = (Range<usize>, HighlightStyle);
type Spans = Vec<Span>;
pub(super) type Highlighter = Arc<dyn Fn(&CodeBlock) -> Spans + Send + Sync>;

// Budget the derived data independently of the transcript. A dense sequence
// of punctuation can produce a HighlightStyle for almost every input byte.
pub(super) const MAX_HIGHLIGHT_CACHE_BYTES: usize = 2 * 1024 * 1024;
const MAX_HIGHLIGHT_BLOCK_BYTES: usize = 64 * 1024;
const MAX_TURN_BYTES: usize = MAX_HIGHLIGHT_CACHE_BYTES / 8;
const MAX_SPANS: usize = MAX_TURN_BYTES / size_of::<Span>();
type FenceKey = (SharedString, SharedString);
type FenceMap = HashMap<FenceKey, Arc<[Span]>>;

#[derive(Clone, Default)]
pub(super) struct Fences {
    blocks: Arc<FenceMap>,
    pub(super) bytes: usize,
}

impl Fences {
    pub(super) fn add(&mut self, old: &Self, language: &str, code: &str, colors: Colors) {
        // Reject before copying a key, loading grammars, or tokenizing.
        let key_bytes = language.len() + code.len();
        if key_bytes > MAX_HIGHLIGHT_BLOCK_BYTES || code.is_empty() {
            return;
        }
        // Allow space for the hash table's spare capacity and Arc headers.
        let cost = key_bytes + 2 * size_of::<(FenceKey, Arc<[Span]>)>() + 6 * size_of::<usize>();
        if self.bytes + cost >= MAX_TURN_BYTES {
            return;
        }
        let key = (
            SharedString::from(language.to_owned()),
            SharedString::from(code.to_owned()),
        );
        if self.blocks.contains_key(&key) {
            return;
        }
        let spans = old
            .blocks
            .get(&key)
            .cloned()
            .unwrap_or_else(|| Arc::from(highlight(language, code, colors)));
        let cost = cost + size_of_val(spans.as_ref());
        if !spans.is_empty() && self.bytes + cost <= MAX_TURN_BYTES {
            self.bytes += cost;
            Arc::make_mut(&mut self.blocks).insert(key, spans);
        }
    }

    pub(super) fn callback(&self) -> Option<Highlighter> {
        if self.blocks.is_empty() {
            return None;
        }
        // A retained TextView callback must not keep an evicted plan alive.
        let blocks = Arc::downgrade(&self.blocks);
        Some(Arc::new(move |block| {
            let Some(blocks) = blocks.upgrade() else {
                return Vec::new();
            };
            let code = block.code();
            if code.len() > MAX_HIGHLIGHT_BLOCK_BYTES {
                return Vec::new();
            }
            block
                .lang()
                .and_then(|lang| blocks.get(&(lang, code)))
                .map(|spans| spans.to_vec())
                .unwrap_or_default()
        }))
    }
}

fn push(spans: &mut Spans, range: Range<usize>, color: u32) -> bool {
    if range.is_empty() {
        return true;
    }
    let color = Some(rgb(color).into());
    if let Some((prev, style)) = spans.last_mut()
        && prev.end == range.start
        && style.color == color
    {
        prev.end = range.end;
    } else {
        if spans.len() == MAX_SPANS {
            return false;
        }
        spans.push((
            range,
            HighlightStyle {
                color,
                ..Default::default()
            },
        ));
    }
    true
}

fn scoped_color(stack: &ScopeStack, colors: Colors) -> u32 {
    use typeditor_theme::contracts::SyntaxRole::*;
    static SCOPES: OnceLock<Vec<(Scope, typeditor_theme::contracts::SyntaxRole)>> = OnceLock::new();
    let scopes = SCOPES.get_or_init(|| {
        [
            ("comment", Comment),
            ("string", String),
            ("constant.numeric", Number),
            ("keyword.operator", MathOperator),
            ("keyword", Keyword),
            ("storage.type.function", Keyword),
            ("storage.type", Keyword),
            ("storage.modifier", Keyword),
            ("constant.language", Keyword),
            ("entity.name.function", Function),
            ("support.function", Function),
            ("variable.function", Function),
            ("entity.name.type", Reference),
            ("entity.name.class", Reference),
            ("support.type", Reference),
            ("support.class", Reference),
            ("punctuation", Punctuation),
            ("invalid", Error),
        ]
        .into_iter()
        .map(|(scope, role)| (Scope::new(scope).expect("valid syntax scope"), role))
        .collect()
    });
    stack
        .as_slice()
        .iter()
        .rev()
        .find_map(|s| {
            scopes
                .iter()
                .find(|(prefix, _)| prefix.is_prefix_of(*s))
                .map(|(_, role)| colors.color(*role))
        })
        .unwrap_or(colors.text)
}

fn highlight(language: &str, code: &str, colors: Colors) -> Spans {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    let mut spans = Vec::new();
    if language.len() + code.len() > MAX_HIGHLIGHT_BLOCK_BYTES {
        return spans;
    }
    let language = language.to_ascii_lowercase();
    let token = match language.as_str() {
        "typ" | "typst" => {
            // Syntect's bundled syntax set predates Typst.
            let root = typst_syntax::parse(code);
            let mut nodes = vec![typst_syntax::LinkedNode::new(&root)];
            while let Some(n) = nodes.pop() {
                use typst_syntax::Tag;
                if n.children().len() > 0 {
                    nodes.extend(n.children().rev());
                    continue;
                }
                let color = match typst_syntax::highlight(&n) {
                    Some(Tag::Keyword) => colors.keyword,
                    Some(Tag::Comment) => colors.comment,
                    Some(Tag::Function) => colors.function,
                    Some(Tag::Number) => colors.number,
                    Some(Tag::String) => colors.string,
                    Some(Tag::Operator | Tag::MathOperator) => colors.math_operator,
                    Some(Tag::Punctuation) => colors.punctuation,
                    Some(Tag::Interpolated | Tag::Ref) => colors.reference,
                    Some(Tag::MathDelimiter) => colors.math_delimiter,
                    Some(Tag::Link) => colors.link,
                    Some(Tag::Label) => colors.label,
                    _ => colors.text,
                };
                if !push(&mut spans, n.range(), color) {
                    return Vec::new();
                }
            }
            return spans;
        }
        "bash" | "shell" | "zsh" => "sh",
        "latex" => "tex",
        "c++" => "cpp",
        other => other,
    };
    let set = SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines);
    let Some(syntax) = set.find_syntax_by_token(token) else {
        return spans;
    };
    let mut parser = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut offset = 0;
    for line in code.split_inclusive('\n') {
        let Ok(ops) = parser.parse_line(line, set) else {
            break;
        };
        let mut start = 0;
        for (end, op) in ops {
            if end > start
                && !push(
                    &mut spans,
                    offset + start..offset + end,
                    scoped_color(&stack, colors),
                )
            {
                return Vec::new();
            }
            if stack.apply(&op).is_err() {
                return spans;
            }
            start = end;
        }
        if !push(
            &mut spans,
            offset + start..offset + line.len(),
            scoped_color(&stack, colors),
        ) {
            return Vec::new();
        }
        offset += line.len();
    }
    spans
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn bundled_and_native_fences_produce_distinct_spans() {
    let palette = *Theme::new(ThemeMode::Dark).syntax();
    for (language, source) in [
        ("rust", "fn main() { let n = 42; }"),
        ("typst", "#let x = 42 // comment"),
        ("latex", r"\section{Hello} % note"),
        ("bash", "echo 'Hello' # comment"),
        ("json", r#"{"name": "hello", "id": 42}"#),
        ("c++", "int main() { return 42; }"),
    ] {
        let spans = highlight(language, source, palette);
        assert!(
            spans.windows(2).any(|w| w[0].1.color != w[1].1.color),
            "{language}: {spans:?}"
        );
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn oversized_and_dense_fences_have_bounded_span_storage() {
    let colors = *Theme::new(ThemeMode::Light).syntax();
    let source = "let x = 42;\n".repeat(16_384);
    let mut fences = Fences::default();
    let start = Instant::now();
    fences.add(&Fences::default(), "rust", &source, colors);
    let elapsed = start.elapsed();
    assert_eq!(fences.bytes, 0);
    assert!(fences.callback().is_none());
    assert_eq!(highlight("rust", &source, colors).capacity(), 0);
    eprintln!(
        "{} bytes, {elapsed:?}, retained {} bytes",
        source.len(),
        fences.bytes
    );
    // An adversarial small source can also have too many color changes.
    let dense = "#let x = 42\n".repeat(2_048);
    assert!(dense.len() < MAX_HIGHLIGHT_BLOCK_BYTES);
    assert!(highlight("typst", &dense, colors).is_empty());
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn native_and_syntect_span_contrast_on_code_canvas() {
    fn luminance(c: Rgba) -> f64 {
        let linear = |c: f32| {
            let c = f64::from(c);
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        let bg = luminance(rgb(theme.ui().bg_canvas));
        for (lang, code) in [
            ("python", "def greet():\n    # note\n    return '世界', 42"),
            ("typst", "#let title = \"世界\" // note\n#text(title)"),
        ] {
            let mut fences = Fences::default();
            fences.add(&Fences::default(), lang, code, *theme.syntax());
            let block = CodeBlock::from_code(code, Some(lang));
            let spans = fences.callback().unwrap()(&block);
            assert!(spans.len() > 3);
            for (range, style) in spans {
                let color = style.color.unwrap();
                assert_eq!(color.a, 1.);
                let fg = luminance(color.to_rgb());
                let ratio = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
                assert!(ratio >= 4.5, "{mode:?} {lang} {:?}: {ratio}", &code[range]);
            }
        }
    }
}
