use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    ops::Range,
    path::PathBuf,
    sync::atomic::AtomicBool,
};
use typst::syntax::{
    self, SyntaxKind, SyntaxNode,
    ast::{self, AstNode},
};

use crate::{
    LatexExportRequest,
    engine::{ExportError, checkpoint, output},
};

pub(super) struct Source {
    pub bibliographies: Vec<String>,
    pub images: Vec<String>,
    pub cited_keys: HashSet<String>,
    pub title: Option<String>,
    edits: Vec<Edit>,
}

struct Edit {
    range: Range<usize>,
    replacement: Replacement,
}

enum Replacement {
    Bibliography,
    Image(usize),
    Citation {
        key: Range<usize>,
        part: CitationPart,
    },
}

enum CitationPart {
    Whole,
    Open,
    Close,
}

struct Children<'a> {
    parent: &'a SyntaxNode,
    nodes: std::slice::Iter<'a, SyntaxNode>,
    offset: usize,
    closing_edit: Option<Edit>,
}

impl<'a> Children<'a> {
    fn new(parent: &'a SyntaxNode, offset: usize, closing_edit: Option<Edit>) -> Self {
        Self {
            parent,
            nodes: parent.children(),
            offset,
            closing_edit,
        }
    }
}

pub(super) fn analyze(
    request: &LatexExportRequest,
    cancelled: &AtomicBool,
) -> Result<Source, ExportError> {
    checkpoint(cancelled)?;
    let input = &request.main_source;
    let root = syntax::parse(input);
    checkpoint(cancelled)?;
    if root.diagnosis().errors {
        let (errors, _) = root.errors_and_warnings();
        let reason = errors.first().map_or_else(
            || "invalid Typst syntax".into(),
            |error| format!("invalid Typst syntax: {}", error.message),
        );
        return Err(output::error(&request.main_path, reason));
    }

    let explicit_keys = !request.cited_keys.is_empty();
    let mut source = Source {
        bibliographies: Vec::new(),
        images: Vec::new(),
        cited_keys: request.cited_keys.iter().cloned().collect(),
        title: None,
        edits: Vec::new(),
    };
    let mut labels = HashSet::new();
    let mut has_bibliography = false;
    let mut stack = vec![Children::new(&root, 0, None)];
    while let Some(children) = stack.last_mut() {
        checkpoint(cancelled)?;
        let Some(node) = children.nodes.next() else {
            source.edits.extend(children.closing_edit.take());
            stack.pop();
            continue;
        };
        let start = children.offset;
        let end = start + node.len();
        children.offset = end;
        let mut closing_edit = None;
        match node.cast::<ast::Expr>() {
            Some(ast::Expr::Raw(_) | ast::Expr::Equation(_)) => continue,
            Some(ast::Expr::Label(label)) if children.parent.kind() == SyntaxKind::Markup => {
                labels.insert(Cow::Borrowed(label.get()));
            }
            Some(ast::Expr::SetRule(rule)) if std::ptr::eq(children.parent, &root) => {
                if matches!(rule.target(), ast::Expr::Ident(name) if name.as_str() == "document")
                    && rule.condition().is_none()
                    && let Some(title) = rule.args().items().rev().find_map(|arg| match arg {
                        ast::Arg::Named(named) if named.name().as_str() == "title" => {
                            Some(named.expr())
                        }
                        _ => None,
                    })
                {
                    source.title = literal_title(title);
                }
            }
            Some(ast::Expr::Ref(reference)) => {
                let key = start + 1..start + 1 + reference.target().len();
                let part = if reference.supplement().is_some() {
                    closing_edit = Some(Edit {
                        range: end..end,
                        replacement: Replacement::Citation {
                            key: key.clone(),
                            part: CitationPart::Close,
                        },
                    });
                    CitationPart::Open
                } else {
                    CitationPart::Whole
                };
                source.edits.push(Edit {
                    range: start..key.end,
                    replacement: Replacement::Citation { key, part },
                });
            }
            Some(ast::Expr::FuncCall(call)) if let ast::Expr::Ident(name) = call.callee() => {
                let args = call.args();
                let positional = first_positional(args);
                match name.as_str() {
                    "bibliography" => {
                        has_bibliography = true;
                        if let Some(paths) = bibliography_paths(positional, cancelled)? {
                            source.bibliographies.extend(paths);
                            source.edits.push(Edit {
                                range: start..end,
                                replacement: Replacement::Bibliography,
                            });
                        } else if request.options.bundle_slim_bib {
                            return Err(output::error(
                                &request.main_path,
                                "bibliography sources must be literal strings or an array of literal strings to bundle them",
                            ));
                        }
                    }
                    "image" => {
                        if let Some(ast::Expr::Str(path)) = positional {
                            let args_start = child_offset(node, args.to_untyped(), start);
                            let path_start =
                                child_offset(args.to_untyped(), path.to_untyped(), args_start);
                            source.edits.push(Edit {
                                range: path_start..path_start + path.to_untyped().len(),
                                replacement: Replacement::Image(source.images.len()),
                            });
                            source.images.push(path.get().into());
                        } else if request.options.bundle_assets {
                            return Err(output::error(
                                &request.main_path,
                                "image source must be a literal string to bundle it",
                            ));
                        }
                    }
                    "cite" if !explicit_keys => {
                        if let Some(ast::Expr::Label(key)) = positional {
                            source.cited_keys.insert(key.get().into());
                        }
                    }
                    "label" if children.parent.kind() == SyntaxKind::Markup => {
                        if let Some(ast::Expr::Str(label)) = positional {
                            labels.insert(Cow::Owned(String::from(label.get())));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if node.children().len() != 0 {
            stack.push(Children::new(node, start, closing_edit));
        }
    }

    source.edits.retain(|edit| {
        let Replacement::Citation { key, part } = &edit.replacement else {
            return true;
        };
        let key = &input[key.clone()];
        if labels.contains(key) {
            return false;
        }
        if explicit_keys {
            return source.cited_keys.contains(key);
        }
        if !matches!(part, CitationPart::Close) {
            source.cited_keys.insert(key.into());
        }
        has_bibliography
    });
    checkpoint(cancelled)?;
    Ok(source)
}

fn first_positional(args: ast::Args<'_>) -> Option<ast::Expr<'_>> {
    for arg in args.items() {
        match arg {
            ast::Arg::Pos(expr) => return Some(expr),
            ast::Arg::Spread(_) => return None,
            ast::Arg::Named(_) => {}
        }
    }
    None
}

fn bibliography_paths(
    expr: Option<ast::Expr<'_>>,
    cancelled: &AtomicBool,
) -> Result<Option<Vec<String>>, ExportError> {
    let mut paths = Vec::new();
    match expr {
        Some(ast::Expr::Str(path)) => paths.push(path.get().into()),
        Some(ast::Expr::Array(array)) => {
            for item in array.items() {
                checkpoint(cancelled)?;
                let ast::ArrayItem::Pos(ast::Expr::Str(path)) = item else {
                    return Ok(None);
                };
                paths.push(path.get().into());
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(paths))
}

fn literal_title(expr: ast::Expr<'_>) -> Option<String> {
    match expr {
        ast::Expr::Str(title) => Some(title.get().into()),
        ast::Expr::ContentBlock(content) => {
            let mut title = String::new();
            for expr in content.body().exprs() {
                match expr {
                    ast::Expr::Text(text) => title.push_str(text.get()),
                    ast::Expr::Space(_) => title.push(' '),
                    ast::Expr::Escape(escape) => title.push(escape.get()),
                    ast::Expr::Shorthand(short) => title.push(short.get()),
                    _ => return None,
                }
            }
            Some(title.trim().into())
        }
        _ => None,
    }
}

fn child_offset(parent: &SyntaxNode, child: &SyntaxNode, start: usize) -> usize {
    start
        + parent
            .children()
            .take_while(|node| !std::ptr::eq(*node, child))
            .map(SyntaxNode::len)
            .sum::<usize>()
}

impl Source {
    pub(super) fn rewrite<'a>(
        &self,
        input: &'a str,
        bib_name: Option<&str>,
        images: &BTreeMap<String, PathBuf>,
    ) -> Cow<'a, str> {
        let mut output = None;
        let mut cursor = 0;
        let mut wrote_bibliography = false;
        for Edit { range, replacement } in &self.edits {
            if range.start < cursor {
                continue;
            }
            let replacement = match replacement {
                Replacement::Bibliography => {
                    let Some(name) = bib_name else { continue };
                    if wrote_bibliography {
                        Cow::Borrowed("[]")
                    } else {
                        wrote_bibliography = true;
                        Cow::Owned(format!("bibliography({})", quote(&format!("{name}.bib"))))
                    }
                }
                Replacement::Image(index) => {
                    let Some(path) = images.get(&self.images[*index]) else {
                        continue;
                    };
                    let path = path.to_string_lossy();
                    let path = path.replace(std::path::MAIN_SEPARATOR, "/");
                    Cow::Owned(quote(&path))
                }
                Replacement::Citation { key, part } => match part {
                    CitationPart::Whole => Cow::Owned(format!(
                        "#cite(<{}>){suffix}",
                        &input[key.clone()],
                        suffix = citation_terminator(&input[range.end..])
                    )),
                    CitationPart::Open => {
                        Cow::Owned(format!("#cite(<{}>, supplement: ", &input[key.clone()]))
                    }
                    CitationPart::Close if !citation_terminator(&input[range.end..]).is_empty() => {
                        Cow::Borrowed(");")
                    }
                    CitationPart::Close => Cow::Borrowed(")"),
                },
            };
            let output = output.get_or_insert_with(|| String::with_capacity(input.len()));
            output.push_str(&input[cursor..range.start]);
            output.push_str(&replacement);
            cursor = range.end;
        }
        match output {
            Some(mut output) => {
                output.push_str(&input[cursor..]);
                Cow::Owned(output)
            }
            None => Cow::Borrowed(input),
        }
    }
}

fn citation_terminator(following: &str) -> &'static str {
    // Markup following the original reference must not extend the new code expression.
    if following.starts_with(['(', '[', ';'])
        || following
            .strip_prefix('.')
            .and_then(|tail| tail.chars().next())
            .is_some_and(syntax::is_id_start)
    {
        ";"
    } else {
        ""
    }
}

fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for ch in text.chars() {
        match ch {
            '"' | '\\' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(input: &str) -> LatexExportRequest {
        LatexExportRequest {
            main_source: input.into(),
            main_path: "paper.typ".into(),
            ..Default::default()
        }
    }

    #[test]
    fn distinguishes_citations_from_markup_labels_and_examples() {
        let request = request(
            r##"
// #image(dynamic) @comment
/* #bibliography(dynamic) */
`#cite(<raw>) #image(dynamic)`
#let example = "#image(dynamic) @string"
$#cite(<math>)$
= Introduction <intro>
= Another section #label("other")
@intro @other @paper[see p. 2] #cite(<paper>) #cite(<explicit>)
#bibliography("refs.bib")
"##,
        );
        let source = analyze(&request, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            source.cited_keys,
            HashSet::from(["paper".into(), "explicit".into()])
        );
        assert!(source.images.is_empty());
        let rewritten = source.rewrite(&request.main_source, None, &BTreeMap::new());
        assert_eq!(
            rewritten,
            request
                .main_source
                .replace("@paper[see p. 2]", "#cite(<paper>, supplement: [see p. 2])")
        );
        assert!(!syntax::parse(&rewritten).diagnosis().errors);
    }

    #[test]
    fn rewrites_literal_ranges_after_unicode_and_collapses_bibliographies() {
        let mut request = request(
            r#"
#set document(title: [Résumé \# 世界])
中文 #figure(image(/* keep */ "é chart.svg"), caption: [é chart.svg])
#{ image("inside.png") }
#bibliography(("α.bib", "β.bib"))
#bibliography("last.bib");
"#,
        );
        request.options.bundle_assets = true;
        request.options.bundle_slim_bib = true;
        let source = analyze(&request, &AtomicBool::new(false)).unwrap();
        assert_eq!(source.title.as_deref(), Some("Résumé # 世界"));
        assert_eq!(source.images, ["é chart.svg", "inside.png"]);
        assert_eq!(source.bibliographies, ["α.bib", "β.bib", "last.bib"]);
        let images = BTreeMap::from([(
            "é chart.svg".into(),
            PathBuf::from("art").join("é chart.svg"),
        )]);
        let rewritten = source.rewrite(&request.main_source, Some("paper-slim"), &images);
        assert_eq!(
            rewritten,
            r#"
#set document(title: [Résumé \# 世界])
中文 #figure(image(/* keep */ "art/é chart.svg"), caption: [é chart.svg])
#{ image("inside.png") }
#bibliography("paper-slim.bib")
#[];
"#
        );
        assert!(!syntax::parse(&rewritten).diagnosis().errors);
    }

    #[test]
    fn honors_explicit_keys_and_retains_nested_supplements() {
        let mut request = request(
            "@skip @keep[see @keep[p. 1]]; @keep(appendix) <anchor> @anchor #cite(<ignored>)",
        );
        request.cited_keys = ["keep".into(), "anchor".into()].into();
        let source = analyze(&request, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            source.cited_keys,
            HashSet::from(["keep".into(), "anchor".into()])
        );
        assert_eq!(
            source.rewrite(&request.main_source, None, &BTreeMap::new()),
            "@skip #cite(<keep>, supplement: [see #cite(<keep>, supplement: [p. 1])]);; #cite(<keep>);(appendix) <anchor> @anchor #cite(<ignored>)"
        );
    }

    #[test]
    fn rejects_unresolved_sources_only_for_the_requested_bundle() {
        for (input, bibliography) in [
            (r#"#bibliography(("found.bib", missing))"#, true),
            (r#"#bibliography(("found.bib", ..more))"#, true),
            (r#"#figure(image(folder + "/chart.svg"))"#, false),
            (r#"#image(..options, "found.svg")"#, false),
        ] {
            let mut request = request(input);
            let cancelled = AtomicBool::new(false);
            let source = analyze(&request, &cancelled).unwrap();
            assert!(source.bibliographies.is_empty());
            assert!(source.images.is_empty());
            assert!(matches!(
                source.rewrite(input, None, &BTreeMap::new()),
                Cow::Borrowed(_)
            ));
            request.options.bundle_slim_bib = bibliography;
            request.options.bundle_assets = !bibliography;
            assert!(analyze(&request, &cancelled).is_err());
        }
    }

    #[test]
    fn rejects_malformed_source_and_propagates_cancellation() {
        let malformed = request("#image(\"unclosed\"");
        assert!(analyze(&malformed, &AtomicBool::new(false)).is_err());
        assert!(matches!(
            analyze(&malformed, &AtomicBool::new(true)),
            Err(ExportError::Cancelled)
        ));
        let titled = request(r#"#set document(title: "Literal title")"#);
        let source = analyze(&titled, &AtomicBool::new(false)).unwrap();
        assert_eq!(source.title.as_deref(), Some("Literal title"));
    }
}
