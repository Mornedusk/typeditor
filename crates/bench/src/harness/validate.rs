use super::{Result, Variant, Workload};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use typeditor_core::contracts::PreviewSnapshot;
use typst::{
    comemo::Track,
    foundations::Output,
    layout::{Frame, FrameItem},
    model::{BibliographyElem, HeadingElem},
};

#[derive(Serialize)]
pub(super) struct Validation {
    pub pages: usize,
    anchors: usize,
    headings: usize,
    labels: usize,
    bibliography_entries: usize,
    landscape_pages: usize,
    fonts: BTreeMap<String, String>,
    warnings: usize,
}

fn fonts(frame: &Frame, used: &mut BTreeMap<String, String>) {
    for (_, item) in frame.items() {
        match item {
            FrameItem::Group(group) => fonts(&group.frame, used),
            FrameItem::Text(text) => {
                let font = text.font.font();
                let name = format!(
                    "{} {:?} #{}",
                    font.info().family,
                    font.info().variant,
                    font.index()
                );
                used.entry(name)
                    .or_insert_with(|| blake3::hash(font.data().as_slice()).to_hex().to_string());
            }
            _ => {}
        }
    }
}

pub(super) fn check(snapshot: &PreviewSnapshot, workload: Workload) -> Result<Validation> {
    let doc = &*snapshot.doc;
    let pages = doc.pages().len();
    let fixed = workload.variant != Variant::Flow;
    let requested = workload.pages as usize;
    if snapshot.pages.len() != pages || (fixed && pages != requested) {
        return Err(format!(
            "requested {requested} pages, compiled {pages}, indexed {}",
            snapshot.pages.len()
        )
        .into());
    }
    let mut used = BTreeMap::new();
    let mut landscape_pages = 0;
    for (i, page) in doc.pages().iter().enumerate() {
        let landscape = page.frame.width() > page.frame.height();
        if fixed && landscape != (i + 1).is_multiple_of(30) {
            return Err(format!("wrong paper orientation on page {}", i + 1).into());
        }
        landscape_pages += usize::from(landscape);
        fonts(&page.frame, &mut used);
    }
    let intro = doc.introspector();
    let mut labels = HashSet::new();
    let mut anchors = 0;
    let mut headings = 0;
    for elem in intro.elements().all() {
        if elem.to_packed::<HeadingElem>().is_none() {
            continue;
        }
        headings += 1;
        let label = elem
            .label()
            .ok_or("missing heading label")?
            .resolve()
            .to_string();
        let pos = elem
            .location()
            .and_then(|loc| intro.position(loc))
            .ok_or("heading missing position")?;
        if label.starts_with("page-") {
            anchors += 1;
            if label != format!("page-{anchors}") || (fixed && pos.page.get() != anchors) {
                return Err(format!(
                    "expected anchor {anchors}, found {label} on page {}",
                    pos.page
                )
                .into());
            }
        }
        if !labels.insert(label) {
            return Err("duplicate heading label".into());
        }
    }
    if anchors != requested || headings != requested * if workload.workflow() { 4 } else { 1 } {
        return Err(format!(
            "observed {headings} headings and {anchors} anchors for {requested} pages"
        )
        .into());
    }
    let bibliography_entries = BibliographyElem::keys(Output::introspector(doc).track()).len();
    if bibliography_entries != workload.bibliography() as usize {
        return Err(format!("unexpected bibliography count: {bibliography_entries}").into());
    }
    Ok(Validation {
        pages,
        anchors,
        headings,
        labels: labels.len(),
        bibliography_entries,
        landscape_pages,
        fonts: used,
        warnings: snapshot.diagnostics.len(),
    })
}
