//! Font discovery, face selection and outline coverage live exclusively on
//! the parser worker. A font index identifies a face in the immutable store.
use super::{
    FontFallbacks, SharedString,
    outline::{self, Cell},
};
use rustc_hash::FxHashMap;
use std::sync::LazyLock;
use ttf_parser::GlyphId;
use typst::{layout::Abs, text::FontInstance};
use typst_kit::fonts::{self, FontStore};

static STORE: LazyLock<FontStore> = LazyLock::new(|| {
    let mut store = FontStore::new();
    store.extend(fonts::system());
    store.extend(fonts::embedded());
    store
});

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Families {
    pub primary: SharedString,
    pub fallback: Option<FontFallbacks>,
}

impl Families {
    fn resolve(&self) -> Vec<usize> {
        let preferred = std::iter::once(self.primary.as_ref())
            .chain(
                self.fallback
                    .iter()
                    .flat_map(|list| list.fallback_list())
                    .map(String::as_str),
            )
            .chain([
                "DejaVu Sans Mono",
                "Microsoft YaHei",
                "PingFang SC",
                "Noto Sans CJK SC",
                "Source Han Sans SC",
            ]);
        let mut faces = Vec::new();
        for name in preferred {
            if let Some(index) = STORE
                .book()
                .select(&name.trim().to_lowercase(), Default::default())
                && !faces.contains(&index)
            {
                faces.push(index);
            }
        }
        faces
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Glyph {
    index: usize,
    id: GlyphId,
}

fn lookup(faces: &[usize], loaded: &mut FxHashMap<usize, FontInstance>, ch: char) -> Option<Glyph> {
    let book = STORE.book();
    let mut find = |index| {
        if !book.info(index)?.coverage.contains(ch as u32) {
            return None;
        }
        let font = match loaded.entry(index) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(STORE.font(index)?.instantiate(
                    Default::default(),
                    // The three logical pixel em at 96 dpi.
                    Abs::pt(3. * 72. / 96.),
                    &Default::default(),
                ))
            }
        };
        let id = font.ttf().glyph_index(ch)?;
        Some(Glyph { index, id })
    };
    faces.iter().copied().find_map(&mut find).or_else(|| {
        let like = faces.first().and_then(|&i| book.info(i));
        let index = book.select_fallback(like, Default::default(), ch.encode_utf8(&mut [0; 4]))?;
        find(index)
    })
}

const GLYPH_LIMIT: usize = 4096;

#[derive(Default)]
pub(super) struct Glyphs {
    families: Option<Families>,
    faces: Vec<usize>,
    loaded: FxHashMap<usize, FontInstance>,
    ids: FxHashMap<char, Option<Glyph>>,
    masks: FxHashMap<(Glyph, Cell, bool), Box<[u8]>>,
}

impl Glyphs {
    pub fn select(&mut self, families: &Families) {
        if self.families.as_ref() != Some(families) {
            self.faces = families.resolve();
            self.families = Some(families.clone());
            self.ids.clear();
        }
    }

    pub fn mask(&mut self, ch: char, cell: Cell, mark: bool) -> Option<&[u8]> {
        if self.ids.len() >= GLYPH_LIMIT {
            self.ids.clear();
        }
        let glyph = (*self
            .ids
            .entry(ch)
            .or_insert_with(|| lookup(&self.faces, &mut self.loaded, ch)))?;
        if self.masks.len() >= GLYPH_LIMIT {
            self.masks.clear();
        }
        let mask = self.masks.entry((glyph, cell, mark)).or_insert_with(|| {
            // lookup already validated this lazily loaded face.
            let font = &self.loaded[&glyph.index];
            outline::raster(font.ttf(), glyph.id, cell, mark)
        });
        Some(mask)
    }
}
