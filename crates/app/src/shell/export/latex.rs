use super::*;
use std::{collections::BTreeMap, path::Component};
use typeditor_export::contracts::{LatexExportOptions, LatexExportRequest};
use typeditor_theme::ui::{UiCheckbox, UiToggle};

const DOCUMENT_CLASSES: [&str; 5] = ["article", "report", "book", "IEEEtran", "acmart"];
pub(super) const LABEL_WIDTH: f32 = 112.;

type CheckboxField = fn(&mut LatexExportOptions) -> &mut bool;

pub(super) fn bibliography_path(root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(root).ok()?;
    if !relative
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bib"))
    {
        return None;
    }
    relative
        .components()
        .map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect()
}

fn source_text(rope: &Rope) -> Arc<str> {
    if let Some(text) = rope.as_str() {
        return Arc::from(text);
    }
    let mut text = String::with_capacity(rope.len());
    text.extend(rope.chunks());
    Arc::from(text)
}

impl Workbench {
    pub(super) fn latex_options(&self, cx: &mut Cx) -> Div {
        let Some(options) = &self.session.export.latex else {
            return col();
        };
        let label = self.t(K::LatexClass);
        let mode = self.theme.mode();
        let host = self.theme.dialog_bg();
        let classes = row()
            .id("latex-classes")
            .role(Role::RadioGroup)
            .aria_label(label.clone())
            .min_w_0()
            .flex_wrap()
            .gap_1()
            .children(DOCUMENT_CLASSES.map(|class| {
                let active = options.document_class == class;
                UiToggle::new(
                    (ElementId::from("latex-class"), class),
                    mode,
                    host,
                    class,
                    active,
                )
                .build()
                .role(Role::RadioButton)
                .on_mouse_down(MouseButton::Left, |_, w, cx| {
                    w.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |s, _, _, cx| {
                    cx.stop_propagation();
                    let e = &mut s.session.export;
                    if !e.busy()
                        && let Some(options) = &mut e.latex
                        && options.document_class != class
                    {
                        options.document_class = class.to_owned();
                        e.invalidate();
                        cx.notify();
                    }
                }))
                .debug_selector(move || format!("latex-class-{class}"))
            }));
        let checks: [(K, CheckboxField, bool, bool); 4] = [
            (
                K::LatexFullDocument,
                |o| &mut o.full_document,
                options.full_document,
                true,
            ),
            (
                K::LatexBundleBib,
                |o| &mut o.bundle_slim_bib,
                options.bundle_slim_bib,
                true,
            ),
            (
                K::LatexStripPrivate,
                |o| &mut o.strip_private_bib_fields,
                options.strip_private_bib_fields,
                options.bundle_slim_bib,
            ),
            (
                K::LatexBundleAssets,
                |o| &mut o.bundle_assets,
                options.bundle_assets,
                true,
            ),
        ];
        col()
            .gap_1()
            .child(
                row()
                    .child(div().w(px(LABEL_WIDTH)).flex_shrink_0().child(label))
                    .child(classes),
            )
            .child(col().pl(px(LABEL_WIDTH)).children(checks.map(
                |(key, field, checked, enabled)| {
                    let checkbox = UiCheckbox::new(
                        ("latex-check", key as usize),
                        mode,
                        host,
                        self.t(key),
                        checked,
                    );
                    let checkbox = if enabled {
                        checkbox
                    } else {
                        checkbox.disabled(self.t(K::DisabledOption))
                    };
                    checkbox
                        .build()
                        .debug_selector(move || format!("latex-check-{key:?}"))
                        .gap(px(7.))
                        .when(enabled, |d| {
                            d.on_click(cx.listener(move |s, _, _, cx| {
                                let e = &mut s.session.export;
                                if !e.busy()
                                    && let Some(options) = &mut e.latex
                                    && (key != K::LatexStripPrivate || options.bundle_slim_bib)
                                {
                                    let value = field(options);
                                    *value = !*value;
                                    e.invalidate();
                                    cx.notify();
                                }
                            }))
                        })
                },
            )))
    }

    pub(super) fn latex_request(
        &self,
        cx: &App,
    ) -> Result<impl FnOnce() -> Result<LatexExportRequest, String> + Send + 'static, K> {
        let p = self.session.project.as_ref().ok_or(K::MissingEntry)?;
        if !project::is_typ(p.main()) {
            return Err(K::MissingEntry);
        }
        let e = &self.session.export;
        let build_id = e.target.ok_or(K::ReconfirmExport)?;
        let options = e.latex.clone().ok_or(K::ReconfirmExport)?;
        let main_id = p.vfs.main();
        let mut main = None;
        let mut bibliographies = Vec::new();
        let mut revisions = Vec::new();
        for tab in &self.session.tabs {
            if tab.id == main_id {
                let view = tab.view.read(cx);
                revisions.push((tab.id, view.revision()));
                main = Some(view.snapshot());
            } else if options.bundle_slim_bib
                && let Some(path) = bibliography_path(p.root(), &tab.path)
            {
                let view = tab.view.read(cx);
                revisions.push((tab.id, view.revision()));
                if view.revision() != tab.saved {
                    bibliographies.push((path, view.snapshot()));
                }
            }
        }
        let vfs = p.vfs.clone();
        let stale = self.t(K::ReconfirmExport);
        let mut request = LatexExportRequest {
            job_id: e.serial,
            build_id,
            source_root: p.root().to_owned(),
            main_path: p.main().to_owned(),
            output_path: e.path.clone(),
            options,
            ..LatexExportRequest::default()
        };
        Ok(move || {
            let source_is_current = |revisions: &[(FileId, FileRev)]| {
                revisions
                    .iter()
                    .all(|&(id, rev)| vfs.revision(id) == Some(rev))
            };
            if !source_is_current(&revisions) {
                return Err(stale);
            }
            request.main_source = if let Some(main) = main {
                source_text(&main)
            } else {
                let (revision, source) = vfs
                    .source(main_id)
                    .map_err(|err| format!("{}: {err}", request.main_path.display()))?;
                revisions.push((main_id, revision));
                Arc::from(source.text())
            };
            // Preflight resolves references and consumes only matching overrides.
            request.bibliography_sources = Arc::new(
                bibliographies
                    .into_iter()
                    .map(|(path, rope)| (path, source_text(&rope)))
                    .collect::<BTreeMap<_, _>>(),
            );
            if !source_is_current(&revisions) {
                return Err(stale);
            }
            Ok(request)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn source_text_preserves_utf8_in_contiguous_and_chunked_buffers() {
        let short = "编者🙂";
        let single = Rope::from(short);
        assert!(single.as_str().is_some());
        assert_eq!(source_text(&single).as_ref(), short);

        let long = short.repeat(2048);
        let multiple = Rope::from(long.as_str());
        assert!(multiple.as_str().is_none());
        assert_eq!(source_text(&multiple).as_ref(), long);
    }

    #[test]
    fn bibliography_overrides_require_normalized_paths_inside_the_project() {
        let root = Path::new("workspace");
        assert_eq!(
            bibliography_path(root, &root.join("references").join(".").join("paper.BIB")),
            Some(PathBuf::from("references").join("paper.BIB"))
        );
        assert_eq!(bibliography_path(root, &root.join("../paper.bib")), None);
        assert_eq!(
            bibliography_path(root, &Path::new("workspace-other").join("paper.bib")),
            None
        );
        assert_eq!(bibliography_path(root, &root.join("paper.typ")), None);
    }
}
