use crate::LatexExportRequest;
use crate::engine::{ExportError, output};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tylax::T2LOptions;

pub(super) fn validate(request: &LatexExportRequest) -> Result<(), ExportError> {
    let mut name = request.options.document_class.bytes();
    if name
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && name.all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Ok(());
    }
    Err(output::error(
        &request.main_path,
        "invalid LaTeX document class name",
    ))
}

pub(super) fn convert(
    request: &LatexExportRequest,
    source: &str,
    title: Option<&str>,
) -> Result<String, ExportError> {
    validate(request)?;
    let options = T2LOptions {
        full_document: request.options.full_document,
        document_class: request.options.document_class.clone(),
        title: title.map(escape_title),
        ..T2LOptions::default()
    };
    let latex = catch_unwind(AssertUnwindSafe(|| {
        tylax::typst_to_latex_with_options(source, &options)
    }))
    .map_err(|_| output::error(&request.main_path, "Typst to LaTeX conversion panicked"))?;

    Ok(finish_latex(latex, options.full_document))
}

fn escape_title(title: &str) -> String {
    let mut escaped = String::with_capacity(title.len());
    for ch in title.chars() {
        match ch {
            '\\' => escaped.push_str(r"\textbackslash{}"),
            '~' => escaped.push_str(r"\textasciitilde{}"),
            '^' => escaped.push_str(r"\textasciicircum{}"),
            '&' | '%' | '$' | '#' | '_' | '{' | '}' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            ch if ch.is_control() => escaped.push(' '),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn finish_latex(latex: String, standalone: bool) -> String {
    let mut edits = Vec::<(Range<usize>, &str)>::new();
    let mut context = LatexContext::default();
    let mut offset = 0;
    for line in latex.split_inclusive('\n') {
        let command = line.trim_start_matches([' ', '\t']);
        if context.group_depth == 0 && context.math_end.is_none() && context.literal_end.is_none() {
            // Tylax can carry the space after the Typst marker into the title.
            if let Some(heading) = [
                r"\section",
                r"\subsection",
                r"\subsubsection",
                r"\paragraph",
                r"\subparagraph",
            ]
            .into_iter()
            .find(|heading| {
                command
                    .strip_prefix(heading)
                    .is_some_and(|argument| argument.starts_with("{ "))
            }) {
                let space = offset + line.len() - command.len() + heading.len() + 1;
                edits.push((space..space + 1, ""));
            } else if standalone && command.trim_end() == r"\bibliographystyle{plain}" {
                let end = offset + line.trim_end().len() - 1;
                edits.push((end..end, "nat"));
            }
        }
        context.scan(line);
        offset += line.len();
    }

    if !standalone || !context.natbib {
        edits.retain(|(_, replacement)| replacement.is_empty());
    }
    // This exact line is part of Tylax's default standalone preamble.
    if standalone && let Some(offset) = latex.find("\n\\usepackage{hyperref}\n") {
        let packages = match (context.natbib, context.listings) {
            (true, true) => "\\usepackage[numbers]{natbib}\n\\usepackage{listings}\n",
            (true, false) => "\\usepackage[numbers]{natbib}\n",
            (false, true) => "\\usepackage{listings}\n",
            (false, false) => "",
        };
        if !packages.is_empty() {
            edits.insert(0, (offset + 1..offset + 1, packages));
        }
    }
    if edits.is_empty() {
        return latex;
    }

    let mut output = String::with_capacity(latex.len());
    let mut copied = 0;
    for (range, replacement) in edits {
        output.push_str(&latex[copied..range.start]);
        output.push_str(replacement);
        copied = range.end;
    }
    output.push_str(&latex[copied..]);
    output
}

#[derive(Default)]
struct LatexContext {
    group_depth: usize,
    math_end: Option<&'static str>,
    literal_end: Option<&'static str>,
    texttt_depth: Option<usize>,
    natbib: bool,
    listings: bool,
}

impl LatexContext {
    fn scan(&mut self, mut line: &str) {
        while !line.is_empty() {
            if let Some(end) = self.literal_end {
                if let Some(rest) = line.trim_start_matches([' ', '\t']).strip_prefix(end) {
                    self.literal_end = None;
                    line = rest;
                    continue;
                }
                return;
            }

            let Some(index) = line.find(['%', '\\', '$', '{', '}']) else {
                return;
            };
            line = &line[index..];
            if line.starts_with('%') {
                return;
            }
            if let Some(end) = self.math_end {
                if let Some(rest) = line.strip_prefix(end) {
                    self.math_end = None;
                    line = rest;
                    continue;
                }
            } else if self.texttt_depth.is_none() {
                if let Some((open, close)) = [
                    (r"\begin{verbatim}", r"\end{verbatim}"),
                    (r"\begin{lstlisting}", r"\end{lstlisting}"),
                ]
                .into_iter()
                .find(|(open, _)| line.starts_with(open))
                {
                    self.listings |= open == r"\begin{lstlisting}";
                    self.literal_end = Some(close);
                    line = &line[open.len()..];
                    continue;
                }
                if let Some((open, close)) = [
                    (r"\begin{align}", r"\end{align}"),
                    (r"\[", r"\]"),
                    (r"\(", r"\)"),
                    ("$$", "$$"),
                    ("$", "$"),
                ]
                .into_iter()
                .find(|(open, _)| line.starts_with(open))
                {
                    self.math_end = Some(close);
                    line = &line[open.len()..];
                    continue;
                }
                if let Some(after_slash) = line.strip_prefix('\\') {
                    let end = after_slash
                        .find(|ch: char| !ch.is_ascii_alphabetic())
                        .unwrap_or(after_slash.len());
                    if end > 0 {
                        let (name, argument) = after_slash.split_at(end);
                        match name {
                            "citet" | "citeauthor" | "citeyear" => self.natbib = true,
                            "texttt" if argument.starts_with('{') => {
                                self.texttt_depth = Some(self.group_depth + 1);
                            }
                            "verb" => {
                                let delimited = argument.strip_prefix('*').unwrap_or(argument);
                                let mut chars = delimited.chars();
                                if let Some(delimiter) = chars.next()
                                    && let Some((_, rest)) = chars.as_str().split_once(delimiter)
                                {
                                    line = rest;
                                    continue;
                                }
                                return;
                            }
                            _ => {}
                        }
                        line = argument;
                        continue;
                    }
                }
            }

            if self.math_end.is_none() {
                if line.starts_with('{') {
                    self.group_depth += 1;
                } else if line.starts_with('}') {
                    if self.texttt_depth == Some(self.group_depth) {
                        self.texttt_depth = None;
                    }
                    self.group_depth = self.group_depth.saturating_sub(1);
                }
            }

            let mut chars = line.chars();
            if chars.next() == Some('\\') {
                // The next character cannot open a group, math expression, or
                // comment when it is part of a control sequence.
                chars.next();
            }
            line = chars.as_str();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_an_academic_document() {
        let request = LatexExportRequest::default();
        let source = r#"
Some introductory prose.
= Introduction
Read #cite(<key>) for background.
== Methods
$ x^2 + y^2 = z^2 $

#figure(image("assets/plot.png"), caption: [Measured values])

#bibliography("refs.bib")
"#;
        let tex = convert(&request, source, Some(r"R&D: 50% of {$x_1$} #1 ~ ^ \")).unwrap();
        assert!(tex.starts_with(r"\documentclass{article}"), "{tex}");
        assert!(tex.contains(r"\title{R\&D: 50\% of \{\$x\_1\$\} \#1 \textasciitilde{} \textasciicircum{} \textbackslash{}}"), "{tex}");
        assert!(tex.contains(r"\maketitle"), "{tex}");
        assert!(tex.contains("Some introductory prose."), "{tex}");
        for snippet in [
            r"\section{Introduction}",
            r"\subsection{Methods}",
            r"\cite{key}",
            r"\[",
            "x^2 + y^2 = z^2",
            r"\]",
            r"\begin{figure}",
            r"\includegraphics{assets/plot.png}",
            r"\caption{Measured values}",
            r"\bibliographystyle{plain}",
            r"\bibliography{refs}",
        ] {
            assert!(tex.contains(snippet), "missing {snippet:?} in {tex}");
        }
        assert!(tex.ends_with(r"\end{document}"), "{tex}");
        assert!(!tex.contains("{natbib}"), "{tex}");
        assert!(!tex.contains("{listings}"), "{tex}");
    }

    #[test]
    fn adds_packages_for_attributed_citations_and_listings_in_standalone_documents() {
        let mut request = LatexExportRequest::default();
        let source = r#"
#cite(<paper>, form: "prose")
#cite(<paper>, form: "author")
#cite(<paper>, form: "year")

```Python
print("hello")
```

#bibliography("refs.bib")
"#;
        let full = convert(&request, source, None).unwrap();
        assert!(
            full.contains(
                "\\usepackage[numbers]{natbib}\n\\usepackage{listings}\n\\usepackage{hyperref}"
            ),
            "{full}"
        );
        assert!(full.contains(r"\bibliographystyle{plainnat}"), "{full}");
        assert!(full.contains(r"\bibliography{refs}"), "{full}");

        request.options.full_document = false;
        let fragment = convert(&request, source, None).unwrap();
        assert!(!fragment.contains(r"\usepackage"), "{fragment}");
        assert!(
            fragment.contains(r"\bibliographystyle{plain}"),
            "{fragment}"
        );
        for snippet in [
            r"\citet{paper}",
            r"\citeauthor{paper}",
            r"\citeyear{paper}",
            r"\begin{lstlisting}",
        ] {
            assert!(full.contains(snippet), "{full}");
            assert!(fragment.contains(snippet), "{fragment}");
        }
    }

    #[test]
    fn ignores_package_commands_in_protected_text() {
        let protected = r"\usepackage{graphicx}
\usepackage{hyperref}
\begin{document}
% \citet{comment} \begin{lstlisting}
\verb|\citeyear{inline} \begin{lstlisting} %}|
\texttt{\citeauthor{inline} \begin{lstlisting}}
$\citet{math} \begin{lstlisting}$
\begin{verbatim}
\begin{lstlisting}
\citet{block}
\bibliographystyle{plain}
\end{verbatim}
\bibliographystyle{plain}
\end{document}";
        assert_eq!(finish_latex(protected.into(), true), protected);

        let source = protected.replace(
            "\\bibliographystyle{plain}\n\\end{document}",
            "\\citet{actual}\n\\bibliographystyle{unsrtnat}\n\\end{document}",
        );
        assert_eq!(
            finish_latex(source.clone(), true),
            source.replace(
                r"\usepackage{hyperref}",
                "\\usepackage[numbers]{natbib}\n\\usepackage{hyperref}"
            )
        );
    }

    #[test]
    fn respects_document_class_and_fragment_mode() {
        let mut request = LatexExportRequest::default();
        request.options.document_class = "IEEEtran".into();
        let source = "Preface.\n= Results\nMore text.";
        let full = convert(&request, source, None).unwrap();
        assert!(full.starts_with(r"\documentclass{IEEEtran}"), "{full}");
        assert!(!full.contains(r"\maketitle"), "{full}");

        request.options.full_document = false;
        let fragment = convert(&request, source, Some("Ignored in fragments")).unwrap();
        assert_eq!(fragment, "Preface. \n\n\\section{Results}\nMore text.");
    }

    #[test]
    fn rejects_unsafe_classes_in_preflight_and_conversion() {
        let mut request = LatexExportRequest {
            main_path: "paper.typ".into(),
            ..LatexExportRequest::default()
        };
        for name in ["article", "IEEEtran", "my-class_2"] {
            request.options.document_class = name.into();
            assert!(validate(&request).is_ok());
        }
        for name in [
            "",
            "article ",
            "article\n",
            "article[12pt]",
            "article}%",
            r"article}\input{other",
            "../book",
            r"folder\book",
            "é",
        ] {
            request.options.document_class = name.into();
            assert!(matches!(
                validate(&request),
                Err(ExportError::Output { path, .. }) if path == request.main_path
            ));
            assert!(convert(&request, "", None).is_err());
        }
    }

    #[test]
    fn only_removes_the_heading_marker_space_in_text() {
        let protected = r"% \section{ comment}
Preamble % \begin{verbatim} $ {
\% \$ \{ \\
\[
\section{ display}
\]
$a %
\section{ inline math}
b$
\begin{align}
\section{ aligned math}
\end{align}
\begin{verbatim}
\section{ raw} % $ {
\end{verbatim}
\begin{lstlisting}[language=Python]
\section{ listing}
\end{lstlisting}
\texttt{
\section{ inline code}
}
\texttt{\textbackslash{}section\{ code\}}
Prose with \section{ late command}
\\section{ escaped command}
\sectional{ another command}
";
        let latex = format!("{protected}\\section{{ First}}\r\n  \\subsection{{ Second}}");
        let expected = format!("{protected}\\section{{First}}\r\n  \\subsection{{Second}}");
        assert_eq!(finish_latex(latex, false), expected);
    }
}
