//! Freeze a composer snapshot once. The wire string and clipboard use the same
//! readable projection, while TextView gets indexed, selectable inline objects.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum ReferenceKind {
    File,
    Directory,
    Selection,
}
impl ReferenceKind {
    pub(in crate::shell) fn icon(self) -> &'static str {
        match self {
            Self::Directory => "folder",
            Self::File => "file-generic",
            Self::Selection => "file-typst",
        }
    }
}

pub(in crate::shell) enum MessageNode {
    Text(String),
    Reference {
        kind: ReferenceKind,
        path: PathBuf,
        label: String,
        line_range: Option<(u32, u32)>,
    },
}

pub(in crate::shell) fn reference_label(path: &str, lines: Option<(u32, u32)>) -> String {
    let suffix = lines.map(|(a, b)| format!(":L{a}-{b}")).unwrap_or_default();
    format!("@{}{suffix}", path.replace('\\', "/"))
}

#[derive(Clone, Default)]
pub(in crate::shell) struct Prompt {
    pub(super) nodes: Arc<[MessageNode]>,
    pub(in crate::shell) plain: SharedString,
    pub(super) markup: SharedString,
}
impl Prompt {
    pub(in crate::shell) fn new(nodes: Vec<MessageNode>) -> Self {
        use std::fmt::Write;
        let mut plain = String::new();
        let mut markup = String::new();
        for (i, node) in nodes.iter().enumerate() {
            match node {
                MessageNode::Text(text) => {
                    plain.push_str(text);
                    for c in text.chars() {
                        if c.is_ascii_punctuation() {
                            markup.push('\\');
                        }
                        markup.push(c);
                    }
                }
                MessageNode::Reference {
                    path, line_range, ..
                } => {
                    let readable = reference_label(&path.to_string_lossy(), *line_range);
                    plain.push_str(&readable);
                    // Only this branch emits unescaped Markdown syntax.
                    let _ = write!(markup, "[@](reference:{i})");
                }
            }
        }
        Self {
            nodes: nodes.into(),
            plain: plain.into(),
            markup: markup.into(),
        }
    }
}

pub(in crate::shell) const INLINE_GAP: f32 = 3.;
pub(in crate::shell) fn inline_wrap() -> Div {
    row().px(px(INLINE_GAP))
}

pub(in crate::shell) fn inline_pill() -> Div {
    row()
        .h(px(18.))
        .line_height(px(18.))
        .text_size(px(11.5))
        .py_0()
        .px(px(5.))
        .gap(px(3.))
        .rounded(px(4.))
}

pub(in crate::shell) fn pill(ui: UiColorTokens, kind: ReferenceKind, label: SharedString) -> Div {
    inline_pill()
        .bg(rgb(ui.accent_selected).opacity(0.65))
        .child(chrome::icon(kind.icon(), 12., ui.text_secondary).flex_shrink_0())
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_ellipsis_middle()
                .child(label),
        )
}

pub(super) struct References {
    pub nodes: Arc<[MessageNode]>,
    pub ui: UiColorTokens,
}
impl MarkdownPlugin for References {
    fn name(&self) -> &str {
        "workspace-reference"
    }
    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Link(link) = node else { return None };
        let index = link.url.strip_prefix("reference:")?.parse::<usize>().ok()?;
        let MessageNode::Reference {
            kind,
            path,
            label,
            line_range,
        } = self.nodes.get(index)?
        else {
            return None;
        };
        let text = reference_label(&path.to_string_lossy(), *line_range);
        Some(
            MarkdownNode::new(
                self.name().to_owned(),
                (*kind, reference_label(label, *line_range), index),
            )
            .text(text.clone())
            .markdown(text),
        )
    }
    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Some((kind, label, index)) = node.data::<(ReferenceKind, String, usize)>() else {
            return div().into_any_element();
        };
        let index = *index;
        let glyph = kind.icon();
        let path = node.as_text().to_owned();
        inline_wrap()
            .debug_selector(move || format!("history-wrap-{index}"))
            .child(
                pill(self.ui, *kind, label.clone().into())
                    .max_w(px(190.))
                    .debug_selector(move || format!("history-{glyph}-{index}"))
                    .id(("history-reference", index))
                    .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx)),
            )
            .into_any_element()
    }
}
