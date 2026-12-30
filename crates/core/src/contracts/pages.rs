#[cfg(test)]
use std::ops::Range;
use std::ops::RangeInclusive;
use std::str::FromStr;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageMeta {
    pub width_pt: f64,
    pub height_pt: f64,
    /// Fast candidate for comparison only. Never sufficient for pixel reuse.
    pub structural_hash: u64,
}

/// Physical pages in document order. All arrays and search results are zero-based.
/// Offsets are in points before zoom, bleed, margins and inter-page gaps.
#[derive(Debug, Clone)]
pub struct PageIndex {
    pub widths: Box<[f64]>,
    pub heights: Box<[f64]>,
    pub heights_prefix: Box<[f64]>,
    pub max_width_pt: f64,
    pub structural_hashes: Box<[u64]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid dimensions or unrepresentable cumulative height at page index {0}")]
pub struct InvalidPage(pub usize);

impl Default for PageIndex {
    fn default() -> Self {
        Self {
            widths: Box::default(),
            heights: Box::default(),
            heights_prefix: Box::new([0.0]),
            max_width_pt: 0.0,
            structural_hashes: Box::default(),
        }
    }
}

impl PageIndex {
    pub fn new(pages: impl AsRef<[PageMeta]>) -> Result<Self, InvalidPage> {
        let pages = pages.as_ref();
        let mut widths = Vec::with_capacity(pages.len());
        let mut heights = Vec::with_capacity(pages.len());
        let mut hashes = Vec::with_capacity(pages.len());
        let mut prefix = Vec::with_capacity(pages.len() + 1);
        let mut max_width_pt = 0.0_f64;
        let mut total = 0.0;
        prefix.push(total);
        for (i, page) in pages.iter().enumerate() {
            let next = total + page.height_pt;
            if !page.width_pt.is_finite()
                || page.width_pt < 0.0
                || page.height_pt < 0.0
                || !next.is_finite()
                || (page.height_pt > 0.0 && next == total)
            {
                return Err(InvalidPage(i));
            }
            total = next;
            max_width_pt = max_width_pt.max(page.width_pt);
            prefix.push(total);
            widths.push(page.width_pt);
            heights.push(page.height_pt);
            hashes.push(page.structural_hash);
        }
        Ok(Self {
            widths: widths.into(),
            heights: heights.into(),
            heights_prefix: prefix.into(),
            max_width_pt,
            structural_hashes: hashes.into(),
        })
    }

    pub fn len(&self) -> usize {
        self.heights.len()
    }
    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    pub fn page(&self, index: usize) -> Option<PageMeta> {
        Some(PageMeta {
            width_pt: *self.widths.get(index)?,
            height_pt: self.heights[index],
            structural_hash: self.structural_hashes[index],
        })
    }
}

#[cfg(test)]
impl PageIndex {
    pub(super) fn total_height_pt(&self) -> f64 {
        self.heights_prefix[self.len()]
    }

    /// Exact boundaries belong to the following non-empty page.
    pub(super) fn page_at_y(&self, y_pt: f64) -> Option<usize> {
        if !(0.0..self.total_height_pt()).contains(&y_pt) {
            return None;
        }
        Some(self.heights_prefix[1..].partition_point(|&bottom| bottom <= y_pt))
    }

    /// Minimal contiguous candidate range intersecting [top, bottom).
    /// Interior zero-height pages may occur in the result.
    pub(super) fn visible_range(&self, top: f64, bottom: f64) -> Range<usize> {
        if top.is_nan() || bottom.is_nan() || bottom <= top {
            return 0..0;
        }
        let top = top.max(0.);
        let bottom = bottom.min(self.total_height_pt());
        let first = self.heights_prefix[1..].partition_point(|&y| y <= top);
        let end = self.heights_prefix[..self.len()].partition_point(|&y| y < bottom);
        first..end.max(first)
    }
}

/// One-based physical page selection shared by commands and export. Bounds
/// must be resolved against the final, leased document even after UI validation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PageRangeSpec {
    #[default]
    All,
    Current(u32),
    Range {
        start: u32,
        end: u32,
    },
}

#[derive(Debug, Error, Clone, Copy, Eq, PartialEq)]
pub enum PageRangeError {
    #[error("expected a page number or a closed page range")]
    InvalidSyntax,
    #[error("physical page numbers start at 1")]
    Zero,
    #[error("range end precedes start")]
    Reversed,
    #[error("page {page} exceeds page count {total}")]
    OutOfBounds { page: u32, total: u32 },
}

impl FromStr for PageRangeSpec {
    type Err = PageRangeError;

    /// Parses ASCII decimal N or N-M. All and current are separate UI choices.
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        fn number(text: &str) -> Result<u32, PageRangeError> {
            let text = text.trim();
            if !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(PageRangeError::InvalidSyntax);
            }
            text.parse().map_err(|_| PageRangeError::InvalidSyntax)
        }
        let (start, end) = match input.split_once('-') {
            Some((a, b)) => (number(a)?, number(b)?),
            None => {
                let n = number(input)?;
                (n, n)
            }
        };
        let range = Self::Range { start, end };
        range.resolve(u32::MAX)?;
        Ok(range)
    }
}

impl PageRangeSpec {
    pub fn parse(input: &str, total: u32) -> Result<Self, PageRangeError> {
        let spec: Self = input.parse()?;
        spec.resolve(total)?;
        Ok(spec)
    }

    pub fn resolve(self, total: u32) -> Result<RangeInclusive<u32>, PageRangeError> {
        let (start, end) = match self {
            Self::All if total == 0 => return Err(PageRangeError::OutOfBounds { page: 1, total }),
            Self::All => (1, total),
            Self::Current(page) => (page, page),
            Self::Range { start, end } => (start, end),
        };
        if start == 0 || end == 0 {
            return Err(PageRangeError::Zero);
        }
        if start > end {
            return Err(PageRangeError::Reversed);
        }
        if end > total {
            return Err(PageRangeError::OutOfBounds { page: end, total });
        }
        Ok(start..=end)
    }
}
