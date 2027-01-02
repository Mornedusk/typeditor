//! Grouped reference results and navigation.
use crate::shell::*;
use std::collections::HashSet;
use typeditor_theme::ui::{BadgeTone, ControlSize, UiBadge, UiDisclosure};

#[derive(Default)]
pub(in crate::shell) struct References {
    symbol: String,
    build: Option<BuildId>,
    locations: Vec<LspLocation>,
    groups: Vec<std::ops::Range<usize>>,
    rows: Vec<Reference>,
    collapsed: HashSet<usize>,
    selected: Option<usize>,
    gutter: f32,
}
#[derive(Clone, Copy)]
enum Reference {
    Group(usize),
    Hit(usize),
}
impl References {
    pub(super) fn new(symbol: String, mut locations: Vec<LspLocation>, build: BuildId) -> Self {
        let mut paths = HashMap::new();
        for loc in &mut locations {
            if loc.path.is_absolute() {
                let path = paths.entry(loc.path.clone()).or_insert_with(|| {
                    project::canonical_or_clean(&loc.path).unwrap_or_else(|_| loc.path.clone())
                });
                loc.path.clone_from(path);
            }
        }
        locations.sort_by(|a, b| (&a.path, a.range_utf8.start).cmp(&(&b.path, b.range_utf8.start)));
        let mut refs = Self {
            symbol,
            build: Some(build),
            locations,
            ..Self::default()
        };
        let mut start = 0;
        for group in refs.locations.chunk_by(|a, b| a.path == b.path) {
            refs.groups.push(start..start + group.len());
            start += group.len();
        }
        refs.gutter = refs
            .locations
            .iter()
            .map(|l| format!("{}:{}", l.line_1based, l.col_1based).len())
            .max()
            .unwrap_or(0) as f32
            * 8.;
        refs.rebuild();
        refs
    }
    fn rebuild(&mut self) {
        self.rows.clear();
        for (i, group) in self.groups.iter().enumerate() {
            self.rows.push(Reference::Group(i));
            if !self.collapsed.contains(&i) {
                self.rows.extend(group.clone().map(Reference::Hit))
            }
        }
    }
    pub(in crate::shell) fn len(&self) -> usize {
        self.rows.len()
    }
}
impl Workbench {
    pub(in crate::shell) fn references_summary(&self) -> Div {
        let refs = &self.session.drawer.references;
        let n = refs.locations.len();
        let m = refs.groups.len();
        let summary = self
            .tr
            .text(K::ReferencesSummary)
            .replace("{count}", &n.to_string())
            .replace("{files}", &m.to_string());
        row()
            .debug_selector(|| "references-summary".into())
            .px(px(12.))
            .gap(px(8.))
            .text_size(px(12.))
            .h(px(28.))
            .flex_shrink_0()
            .child(chrome::icon("references", 16., self.ui().text_secondary))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(refs.symbol.clone()),
            )
            .child(
                div()
                    .text_color(rgb(self.ui().text_secondary))
                    .child(summary),
            )
    }
    fn visit_reference(&mut self, index: usize, w: &mut Window, cx: &mut Cx) {
        let refs = &mut self.session.drawer.references;
        if self.session.project.as_ref().map(|p| p.vfs.build_id()) != refs.build {
            self.lsp_notice(self.t(K::ReferencesStale), cx);
            return;
        }
        refs.selected = Some(index);
        if let Some(loc) = refs.locations.get(index).cloned() {
            self.notify_drawer(cx);
            self.navigate_lsp(&loc, w, cx)
        }
    }
    pub(in crate::shell) fn reference_row(
        &self,
        i: usize,
        base: Stateful<Div>,
        cx: &mut Cx,
    ) -> Option<AnyElement> {
        let refs = &self.session.drawer.references;
        let ui = self.ui();
        let mode = self.theme.mode();
        Some(
            match *refs.rows.get(i)? {
                Reference::Group(index) => {
                    let group = refs.groups.get(index)?;
                    let path = &refs.locations.get(group.start)?.path;
                    let path = path
                        .strip_prefix(self.session.project.as_ref()?.root())
                        .unwrap_or(path)
                        .display()
                        .to_string();
                    let expanded = !refs.collapsed.contains(&index);
                    let glyph = if expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    };
                    UiDisclosure::new(
                        ("drawer-row", i),
                        mode,
                        ui.bg_sidebar,
                        path.clone(),
                        expanded,
                    )
                    .size(ControlSize::Sm)
                    .frame()
                    .mx(px(ROW_INSET))
                    .px(px(ROW_INSET))
                    .gap(px(4.))
                    .justify_start()
                    .child(chrome::icon(glyph, 12., ui.text_secondary))
                    .child(chrome::icon("document", 16., ui.text_secondary))
                    .child(div().flex_1().min_w_0().truncate().child(path))
                    .child(
                        UiBadge::new(
                            mode,
                            ui.bg_sidebar,
                            BadgeTone::Neutral,
                            group.len().to_string(),
                        )
                        .tnum()
                        .build()
                        .mr(px(10.))
                        .h(px(18.))
                        .px(px(5.)),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let refs = &mut s.session.drawer.references;
                        if !refs.collapsed.remove(&index) {
                            refs.collapsed.insert(index);
                        }
                        refs.rebuild();
                        s.notify_drawer(cx)
                    }))
                }
                Reference::Hit(index) => {
                    let loc = refs.locations.get(index)?;
                    let pos = format!("{}:{}", loc.line_1based, loc.col_1based);
                    let text = loc.preview_line.as_deref().unwrap_or_default();
                    let col = loc.col_1based.saturating_sub(1);
                    let start = text.char_indices().nth(col).map_or(text.len(), |(n, _)| n);
                    let prefix = &text[..start];
                    let prefix = prefix
                        .chars()
                        .skip(col.saturating_sub(18))
                        .collect::<String>();
                    let suffix = &text[start..];
                    let (hit, tail) = suffix
                        .split_at_checked(loc.range_utf8.len())
                        .unwrap_or((&refs.symbol, ""));
                    let click = cx.listener(move |s, _, w, cx| s.visit_reference(index, w, cx));
                    keyboard_focus(base, mode)
                        .cursor_pointer()
                        .tab_index(0)
                        .role(Role::Button)
                        .debug_selector(move || format!("reference-hit-{index}"))
                        .pl(px(14.))
                        .gap(px(8.))
                        .font_family("monospace")
                        .aria_label(format!("{pos} {text}"))
                        .when(refs.selected == Some(index), |b| {
                            b.bg(rgb(self.theme.active_surface(ui.bg_sidebar)))
                        })
                        .child(
                            div()
                                .w(px(refs.gutter))
                                .text_right()
                                .text_color(rgb(ui.text_muted))
                                .child(pos),
                        )
                        .child(
                            row()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(prefix)
                                .child(
                                    div()
                                        .underline()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(self.theme.mode().surfaces().blue))
                                        .child(hit.to_owned()),
                                )
                                .child(tail.to_owned()),
                        )
                        .on_key_down(cx.listener(move |s, e: &KeyDownEvent, w, cx| {
                            if e.keystroke.key == "enter" {
                                s.visit_reference(index, w, cx);
                                cx.stop_propagation()
                            }
                        }))
                        .on_click(click)
                }
            }
            .into_any_element(),
        )
    }
}
