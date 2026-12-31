//! Shared font outlines for narrow glyphs and proportional bars for wide cells.
//! Discovery and lazy face loading run only on the parser worker.
use super::{
    FontFallbacks, SharedString,
    outline::{self, Cell},
};
use rustc_hash::FxHashMap;
use ttf_parser::GlyphId;
use typeditor_core::vfs::shared_font_store;
use typst::{layout::Abs, text::FontInstance};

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
            .chain(["DejaVu Sans Mono"]);
        let mut faces = Vec::new();
        for name in preferred {
            if let Some(index) = shared_font_store()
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
    let book = shared_font_store().book();
    let mut find = |index| {
        if !book.info(index)?.coverage.contains(ch as u32) {
            return None;
        }
        let font = match loaded.entry(index) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(shared_font_store().font(index)?.instantiate(
                    Default::default(),
                    Abs::pt(f64::from(super::EM) * 72. / 96.),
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

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Mask {
    Outline { glyph: Glyph, mark: bool },
    Wide { thin: bool },
}

#[derive(Default)]
pub(super) struct Glyphs {
    families: Option<Families>,
    faces: Vec<usize>,
    loaded: FxHashMap<usize, FontInstance>,
    ids: FxHashMap<char, Option<Glyph>>,
    masks: FxHashMap<(Mask, Cell), Box<[u8]>>,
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
        // Two masks per physical cell cover even a book of distinct Han
        // characters. Keep the outline cache free for narrow glyphs and marks.
        let key = if cell.columns == 2 && !mark {
            Mask::Wide {
                thin: matches!(ch, '一' | 'ー' | '－'),
            }
        } else {
            if self.ids.len() >= GLYPH_LIMIT {
                self.ids.clear();
            }
            let glyph = (*self
                .ids
                .entry(ch)
                .or_insert_with(|| lookup(&self.faces, &mut self.loaded, ch)))?;
            Mask::Outline { glyph, mark }
        };
        if self.masks.len() >= GLYPH_LIMIT {
            self.masks.clear();
        }
        let mask = self.masks.entry((key, cell)).or_insert_with(|| match key {
            Mask::Wide { thin } => outline::wide_bar(cell, thin),
            Mask::Outline { glyph, mark } => {
                let font = &self.loaded[&glyph.index];
                outline::raster(font.ttf(), glyph.id, cell, mark)
            }
        });
        Some(mask)
    }
}

#[test]
fn distinct_han_characters_share_two_masks_without_loading_faces() {
    let mut glyphs = Glyphs::default();
    glyphs.select(&Families::default());
    let cell = super::Grid::new(Default::default(), 1., 0.).cell(0, 0, 2);
    for ch in ('一'..='龥').take(GLYPH_LIMIT * 2) {
        assert!(glyphs.mask(ch, cell, false).is_some());
    }
    assert!(glyphs.loaded.is_empty());
    assert!(glyphs.ids.is_empty());
    assert_eq!(glyphs.masks.len(), 2);
    assert_eq!(glyphs.masks.values().map(|m| m.len()).sum::<usize>(), 18);
}
