use super::dag;
use crate::contracts::*;
use crate::outline::{EXCERPT_CHARS, OutlineIds, extract_source_outline};
use rayon::prelude::*;
use std::{
    cell::LazyCell,
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
};
use typst::{
    WorldExt,
    diag::{self, SourceDiagnostic},
    foundations::{NativeElement, Selector, Smart, StyleChain},
    math::EquationElem,
    model::{FigureElem, FigureKind, HeadingElem, TableElem},
};
use typst_syntax::{DiagSpan, Lines};

fn hash(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

pub(super) fn pages(
    doc: &PagedDocument,
    pool: &rayon::ThreadPool,
) -> Result<PageIndex, InvalidPage> {
    let pages = doc.pages();
    let metadata = |page: &typst_layout::Page| PageMeta {
        width_pt: page.frame.width().to_pt(),
        height_pt: page.frame.height().to_pt(),
        structural_hash: hash(page),
    };
    // Indexed collection preserves physical order for the serial prefix sum.
    let meta: Vec<_> = if pages.len() >= 16 {
        pool.install(|| pages.par_iter().map(metadata).collect())
    } else {
        pages.iter().map(metadata).collect()
    };
    PageIndex::new(meta)
}

pub(super) fn project_error(message: String) -> DiagnosticItem {
    DiagnosticItem {
        file_path: None,
        severity: Severity::Error,
        line: None,
        col: None,
        byte_range: None,
        message,
        hints: Vec::new(),
    }
}

pub(super) fn location(
    world: &dyn FrozenWorld,
    file_id: FileId,
    byte_offset: usize,
) -> Option<SourceLocation> {
    let path = world.path_for(file_id)?;
    let (line, col) = if let Ok(src) = world.source(file_id) {
        src.lines().byte_to_line_column(byte_offset)?
    } else {
        // External ranges (e.g. invalid bibliography data) need not be Typst.
        let bytes = world.file(file_id).ok()?;
        Lines::new(std::str::from_utf8(&bytes).ok()?).byte_to_line_column(byte_offset)?
    };
    Some(SourceLocation {
        file_id,
        path,
        byte_offset,
        line,
        col,
    })
}

pub(super) fn diagnostic(world: &dyn FrozenWorld, d: &SourceDiagnostic) -> DiagnosticItem {
    let resolve = |span: DiagSpan| location(world, span.id()?, world.range(span)?.start);
    let loc = resolve(d.span);
    DiagnosticItem {
        severity: match d.severity {
            diag::Severity::Error => Severity::Error,
            diag::Severity::Warning => Severity::Warning,
        },
        file_path: d.span.id().and_then(|id| world.path_for(id)),
        line: loc.as_ref().map(|l| l.line),
        col: loc.as_ref().map(|l| l.col),
        byte_range: world.range(d.span),
        message: d.message.to_string(),
        hints: d
            .hints
            .iter()
            .map(|h| DiagnosticHint {
                message: h.v.to_string(),
                location: resolve(h.span),
            })
            .collect(),
    }
}

#[derive(Debug, Clone)]
pub enum SearchHit {
    File(FileId, PathBuf),
    Outline(usize),
    Bibliography { key: String, title: Option<String> },
}

/// Immutable, versioned index. Outline hits reference `outline` by row.
/// File rows form a contiguous prefix, followed by outline and bibliography.
#[derive(Default)]
pub struct SearchIndex {
    pub outline: Arc<[OutlineEntry]>,
    /// Physical points keyed by layout instance, including repeated includes.
    pub outline_positions: Arc<HashMap<u64, PagePosition>>,
    rows: Vec<(String, SearchHit)>,
    file_rows: usize,
    by_source: HashMap<FileId, Vec<usize>>,
    by_page: Vec<(u32, f64, usize)>,
}
impl SearchIndex {
    /// Resume from an absolute row in this immutable index. Restart at zero
    /// when the publication, query or file inclusion policy changes.
    pub fn search_cursor(
        &self,
        query: &str,
        include_files: bool,
        cursor: usize,
        limit: usize,
    ) -> (Vec<SearchHit>, Option<usize>) {
        let start = if include_files {
            cursor
        } else {
            cursor.max(self.file_rows)
        };
        if limit == 0 || start >= self.rows.len() {
            return (Vec::new(), None);
        }
        let (prefix, q) = match query.chars().next() {
            Some(p @ ('/' | '#' | '@')) => (Some(p), &query[1..]),
            _ => (None, query),
        };
        let q = q.trim().to_lowercase();
        let mut hits = Vec::with_capacity(limit.min(self.rows.len() - start).min(100));
        for (relative, (key, row)) in self.rows[start..].iter().enumerate() {
            let kind = match row {
                SearchHit::File(..) => '/',
                SearchHit::Outline(i) if self.outline[*i].kind != OutlineKind::Label => '#',
                _ => '@',
            };
            if prefix.is_some_and(|p| p != kind) {
                continue;
            }
            let mut chars = key.chars();
            if q.chars().all(|c| chars.any(|k| k == c)) {
                hits.push(row.clone());
                if hits.len() == limit {
                    let next = start + relative + 1;
                    return (hits, (next < self.rows.len()).then_some(next));
                }
            }
        }
        (hits, None)
    }

    pub fn heading_at_source(&self, file: FileId, offset: usize) -> Option<&OutlineEntry> {
        let rows = self.by_source.get(&file)?;
        let end = rows.partition_point(|&i| self.outline[i].byte_offset <= offset);
        self.outline.get(*rows[..end].last()?)
    }
    /// Last physical heading at or above a manual reading position.
    pub fn heading_at_page(&self, page: u32, y_pt: f64) -> Option<&OutlineEntry> {
        if page == 0 || !y_pt.is_finite() {
            return None;
        }
        let end = self
            .by_page
            .partition_point(|&(p, y, _)| p < page || (p == page && y <= y_pt));
        self.outline.get(self.by_page[..end].last()?.2)
    }
}

#[derive(Default)]
pub(super) struct SyntaxCache {
    epoch: Option<u64>,
    entries: HashMap<FileId, CachedSource>,
}
struct CachedSource {
    rev: FileRev,
    outline: Vec<OutlineEntry>,
    dependencies: Vec<dag::Literal>,
}
struct SourceOutline<'a> {
    rows: Vec<(String, SearchHit)>,
    labels: HashMap<(FileId, &'a str), usize>,
    syntax: Vec<&'a OutlineEntry>,
}

#[derive(Default)]
struct LayoutOutline {
    outline: Vec<OutlineEntry>,
    outline_positions: HashMap<u64, PagePosition>,
    by_page: Vec<(u32, f64, usize)>,
    placed: HashSet<(FileId, OutlineKind, usize)>,
}

impl SyntaxCache {
    pub(super) fn dependencies(&self, id: FileId) -> &[dag::Literal] {
        self.entries
            .get(&id)
            .map_or(&[], |entry| &entry.dependencies)
    }

    pub(super) fn build(
        &mut self,
        world: &dyn FrozenWorld,
        sources: &SourceMap,
        doc: Option<&PagedDocument>,
    ) -> SearchIndex {
        let SourceOutline {
            mut rows,
            labels,
            syntax,
        } = self.refresh_sources(world, sources);
        let file_rows = rows.len();
        let LayoutOutline {
            mut outline,
            outline_positions,
            mut by_page,
            placed,
        } = doc.map_or_else(LayoutOutline::default, |doc| {
            collect_layout_outline(world, doc, &labels)
        });
        outline.extend(
            syntax
                .into_iter()
                .filter(|e| !placed.contains(&(e.file_id, e.kind, e.byte_offset)))
                .cloned(),
        );
        rows.extend(
            outline
                .iter()
                .enumerate()
                .map(|(i, e)| (e.title.to_lowercase(), SearchHit::Outline(i))),
        );
        if let Some(doc) = doc {
            append_bibliography(&mut rows, doc);
        }
        let by_source = build_heading_indices(&outline, &mut by_page);
        SearchIndex {
            outline: outline.into(),
            outline_positions: Arc::new(outline_positions),
            rows,
            file_rows,
            by_source,
            by_page,
        }
    }

    fn refresh_sources<'a>(
        &'a mut self,
        world: &dyn FrozenWorld,
        sources: &SourceMap,
    ) -> SourceOutline<'a> {
        let epoch = world.build_id().project_epoch;
        if self.epoch.replace(epoch) != Some(epoch) {
            self.entries.clear()
        }
        self.entries.retain(|id, _| sources.contains_key(id));
        let mut files: Vec<_> = sources.iter().collect();
        files.sort_by_key(|(id, v)| (**id != world.main(), &v.path));
        let mut rows = Vec::new();
        let mut labels = HashMap::new();
        let mut syntax = Vec::new();
        for &(&id, v) in &files {
            rows.push((
                v.path.to_string_lossy().to_lowercase(),
                SearchHit::File(id, v.path.clone()),
            ));
            // The read set also includes images, CSV and bibliography data.
            // Avoid parsing those as Typst solely to build a source outline.
            if id != world.main() && id.vpath().extension() != Some("typ") {
                continue;
            }
            if !self
                .entries
                .get(&id)
                .is_some_and(|entry| entry.rev == v.rev)
            {
                self.entries.remove(&id);
                let Ok(source) = world.source(id) else {
                    continue;
                };
                self.entries.insert(
                    id,
                    CachedSource {
                        rev: v.rev,
                        outline: extract_source_outline(&source)
                            .into_iter()
                            .map(|entry| OutlineEntry {
                                id: entry.id,
                                kind: entry.kind,
                                level: u32::from(entry.level),
                                title: entry.title,
                                file_id: id,
                                page: None,
                                byte_offset: entry.byte_offset,
                            })
                            .collect(),
                        dependencies: dag::literals(&source),
                    },
                );
            }
        }
        for (&id, _) in files {
            if let Some(entry) = self.entries.get(&id) {
                for e in &entry.outline {
                    if e.kind == OutlineKind::Label {
                        labels.insert((id, e.title.as_str()), e.byte_offset);
                    }
                    syntax.push(e)
                }
            }
        }
        SourceOutline {
            rows,
            labels,
            syntax,
        }
    }
}

fn collect_layout_outline(
    world: &dyn FrozenWorld,
    doc: &PagedDocument,
    labels: &HashMap<(FileId, &str), usize>,
) -> LayoutOutline {
    let mut result = LayoutOutline::default();
    let LayoutOutline {
        outline,
        outline_positions,
        by_page,
        placed,
    } = &mut result;
    let intro = doc.introspector();
    // Both figures and tables are locatable. Suppress nested table
    // rows by layout location, not span: a reused body may also occur
    // on its own elsewhere. Still emit labels on nested tables.
    let wrapped_tables = LazyCell::new(|| {
        intro
            .elements()
            .query(&Selector::Within {
                selector: Arc::new(Selector::Elem(TableElem::ELEM, None)),
                ancestor: Arc::new(Selector::Elem(FigureElem::ELEM, None)),
            })
            .iter()
            .filter_map(|e| e.location())
            .collect::<HashSet<_>>()
    });
    let mut instances = HashMap::new();
    let mut ids = HashMap::new();
    for elem in intro.elements().all() {
        let span = elem.span();
        let Some(file_id) = span.id() else { continue };
        let item = if elem.is::<TableElem>()
            && elem
                .location()
                .is_some_and(|loc| wrapped_tables.contains(&loc))
        {
            if let Some(range) = world.range(span) {
                placed.insert((file_id, OutlineKind::Table, range.start));
            }
            None
        } else {
            classify_layout_elem(elem)
        };
        if item.is_none() && elem.label().is_none() {
            continue;
        }
        let Some(range) = world.range(span) else {
            continue;
        };
        if elem.is::<FigureElem>() {
            // A dynamic body or an explicit override can change the
            // source-only classification at this same call site.
            placed.insert((file_id, OutlineKind::Figure, range.start));
            placed.insert((file_id, OutlineKind::Table, range.start));
        }
        let position = elem
            .location()
            .and_then(|loc| intro.position(loc))
            .and_then(|p| PagePosition::try_from(p).ok());
        let page = position.map(|p| p.page_1based);
        let mut push = |kind, level, title: String, offset| {
            let n = instances.entry((file_id, offset, kind)).or_insert(0usize);
            let id = ids
                .entry(file_id)
                .or_insert_with(|| OutlineIds::new(file_id))
                .entry(kind, offset, *n);
            *n += 1;
            placed.insert((file_id, kind, offset));
            if let Some(pos) = position {
                outline_positions.insert(id, pos);
                if kind == OutlineKind::Heading {
                    by_page.push((pos.page_1based, pos.y_pt, outline.len()));
                }
            }
            outline.push(OutlineEntry {
                id,
                kind,
                level,
                title,
                page,
                file_id,
                byte_offset: offset,
            });
        };
        if let Some((kind, level, title)) = item {
            let title = if title.is_empty() {
                world
                    .source(file_id)
                    .ok()
                    .and_then(|src| {
                        src.text()
                            .get(range.clone())
                            .map(|s| s.chars().take(EXCERPT_CHARS).collect())
                    })
                    .unwrap_or_default()
            } else {
                title.to_string()
            };
            push(kind, level, title, range.start)
        }
        if let Some(label) = elem.label() {
            let title = label.resolve().to_string();
            let offset = labels
                .get(&(file_id, title.as_str()))
                .copied()
                .unwrap_or(range.start);
            push(OutlineKind::Label, 0, title, offset);
        }
    }
    result
}

fn classify_layout_elem(
    elem: &typst::foundations::Content,
) -> Option<(OutlineKind, u32, typst::diag::EcoString)> {
    if let Some(h) = elem.to_packed::<HeadingElem>() {
        Some((
            OutlineKind::Heading,
            h.resolve_level(StyleChain::default()).get() as u32,
            h.body.plain_text(),
        ))
    } else if let Some(f) = elem.to_packed::<FigureElem>() {
        let kind = match f.kind.get_ref(StyleChain::default()) {
            Smart::Custom(FigureKind::Elem(func)) if *func == TableElem::ELEM => OutlineKind::Table,
            _ => OutlineKind::Figure,
        };
        let body = f
            .caption
            .get_ref(StyleChain::default())
            .as_ref()
            .map_or(&f.body, |c| &c.body);
        Some((kind, 0, body.plain_text()))
    } else if elem.is::<TableElem>() {
        // Avoid flattening every cell of a large standalone table.
        // Unlabelled ones use the bounded source excerpt.
        Some((
            OutlineKind::Table,
            0,
            elem.label()
                .map(|l| l.resolve().as_str().into())
                .unwrap_or_default(),
        ))
    } else {
        elem.to_packed::<EquationElem>()
            .filter(|e| e.block.get(StyleChain::default()))
            .map(|e| (OutlineKind::Equation, 0, e.body.plain_text()))
    }
}

fn append_bibliography(rows: &mut Vec<(String, SearchHit)>, doc: &PagedDocument) {
    let (keys, split) = typst_ide::analyze_labels(doc);
    for (label, description) in keys.into_iter().skip(split) {
        let key = label.resolve().to_string();
        let title = description.map(|d| d.to_string());
        let text = format!("{} {}", key, title.as_deref().unwrap_or_default()).to_lowercase();
        rows.push((text, SearchHit::Bibliography { key, title }));
    }
}

fn build_heading_indices(
    outline: &[OutlineEntry],
    by_page: &mut [(u32, f64, usize)],
) -> HashMap<FileId, Vec<usize>> {
    let mut by_source: HashMap<_, Vec<_>> = HashMap::new();
    for (row, item) in outline.iter().enumerate() {
        if item.kind == OutlineKind::Heading {
            by_source.entry(item.file_id).or_default().push(row)
        }
    }
    for rows in by_source.values_mut() {
        rows.sort_by_key(|&i| outline[i].byte_offset)
    }
    by_page.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    by_source
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_cursor_resumes_on_absolute_rows_and_masks_the_file_prefix() {
        let file = typst_syntax::Source::detached("").id();
        let mut index = SearchIndex {
            file_rows: 3,
            ..Default::default()
        };
        for i in 0..index.file_rows {
            index.rows.push((
                "match".into(),
                SearchHit::File(file, format!("{i}.typ").into()),
            ));
        }
        for n in 0..1031 {
            let name = if n % 3 == 0 { "Matching" } else { "unrelated" };
            index.rows.push((
                name.to_lowercase(),
                SearchHit::Bibliography {
                    key: n.to_string(),
                    title: None,
                },
            ));
        }
        assert!(index.search_cursor("/match", false, 0, 5).0.is_empty());
        assert_eq!(index.search_cursor("/match", true, 0, 5).0.len(), 3);
        assert_eq!(index.search_cursor("mtch", false, 0, 1).1, Some(4));
        let mut cursor = 0;
        let mut rows = Vec::new();
        loop {
            let (batch, next) = index.search_cursor("mtch", false, cursor, 17);
            assert!(batch.len() <= 17);
            for hit in batch {
                let SearchHit::Bibliography { key, .. } = hit else {
                    panic!("unexpected file hit")
                };
                rows.push(key);
            }
            let Some(next) = next else { break };
            assert!(next > cursor);
            cursor = next;
        }
        assert_eq!(
            rows,
            (0..1031)
                .step_by(3)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
        );
        assert!(index.search_cursor("", true, usize::MAX, 17).1.is_none());
        assert!(index.search_cursor("", true, 0, 0).0.is_empty());
    }
}
