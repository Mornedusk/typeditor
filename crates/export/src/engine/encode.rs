use super::{ExportError, ExportFormat, ExportJobRequest, ExportStage, Worker, checkpoint, output};
use crate::contracts::PdfStandard;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{io::Write, num::NonZeroUsize, ops::RangeInclusive, path::Path};
use typst::{
    foundations::{Datetime, Duration},
    layout::PageRanges,
    utils::Scalar,
};
use typst_layout::Page;
use typst_pdf::{PdfOptions, PdfStandards, Timestamp};

// Typst applies this value only to `document(date: auto)`. An explicit date
// (including `none`) must continue to participate in PDF/A validation.
fn creation_time() -> Option<Timestamp> {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    if seconds > 253_402_300_799 {
        // Last second of year 9999.
        return None;
    }
    let epoch = Datetime::from_ymd_hms(1970, 1, 1, 0, 0, 0)?;
    Some(Timestamp::new_utc(
        epoch + Duration::construct(seconds as i64, 0, 0, 0, 0),
    ))
}

fn pdf_error(standard: Option<PdfStandard>, reason: impl std::fmt::Display) -> ExportError {
    ExportError::Pdf(match standard {
        Some(standard) => {
            let name = format!("{standard:?}")
                .replace("A_", "A-")
                .replace("Ua_", "UA-")
                .replace("V_", "")
                .replace('_', ".");
            format!("PDF/{name} compliance failed: {reason}")
        }
        None => format!("PDF encoding failed: {reason}"),
    })
}

pub(super) fn pdf_options(
    count: usize,
    pages: &RangeInclusive<u32>,
    standard: Option<PdfStandard>,
) -> Result<PdfOptions, ExportError> {
    let mut options = PdfOptions {
        timestamp: creation_time(),
        ..Default::default()
    };
    if let Some(selected) = standard {
        options.standards =
            PdfStandards::new(&[selected]).map_err(|err| pdf_error(standard, err.message()))?;
    }
    if *pages.start() != 1 || *pages.end() as usize != count {
        // Typst cannot tag partial exports. Reject standards that require
        // structure tags, keeping every requested validator enabled.
        if matches!(
            standard,
            Some(PdfStandard::A_1a | PdfStandard::A_2a | PdfStandard::A_3a | PdfStandard::Ua_1)
        ) {
            return Err(pdf_error(standard, "tagging requires the entire document"));
        }
        options.tagged = false;
        let start = NonZeroUsize::new(*pages.start() as usize);
        let end = NonZeroUsize::new(*pages.end() as usize);
        options.page_ranges = Some(PageRanges::new(vec![start..=end]));
    }
    Ok(options)
}

// The canvas cap accommodates A3 at 600 DPI. A separate edge cap bounds PNG
// scanline buffers, including for unusually narrow and long custom papers.
// Typst can still allocate additional scratch space for embedded resources.
const MAX_RASTER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_EDGE: u32 = 32_768;

pub(super) fn dimensions(page: &Page, number: u32, dpi: u32) -> Result<(u32, u32), ExportError> {
    let size = page.frame.size();
    // Mirror typst-render's f32 scale, rounding and one-pixel minimum.
    let scale = (f64::from(dpi) / 72.0) as f32;
    let length = |points: f64| {
        let pixels = (scale * points as f32).round();
        if points <= 0.0 || !pixels.is_finite() || pixels > MAX_EDGE as f32 {
            return Err(ExportError::Dimensions(number));
        }
        Ok(pixels.max(1.) as u32)
    };
    let (w, h) = (length(size.x.to_pt())?, length(size.y.to_pt())?);
    if u64::from(w) * u64::from(h) * 4 > MAX_RASTER_BYTES {
        return Err(ExportError::Dimensions(number));
    }
    Ok((w, h))
}

impl Worker {
    pub(super) fn encode(
        &mut self,
        request: &ExportJobRequest,
        pages: &RangeInclusive<u32>,
        number: u32,
        writer: &mut impl Write,
        path: &Path,
    ) -> Result<(), ExportError> {
        let document = &request.snapshot.doc;
        let page = &document.pages()[(number - 1) as usize];
        checkpoint(&self.cancelled)?;
        let data = match request.format {
            ExportFormat::Pdf { pdf_standard } => {
                let options = pdf_options(document.pages().len(), pages, pdf_standard)?;
                typst_pdf::pdf(document, &options).map_err(|diagnostics| {
                    let reasons = diagnostics
                        .iter()
                        .map(|diag| {
                            let mut text = diag.message.to_string();
                            for hint in &diag.hints {
                                text.push_str("\n  ");
                                text.push_str(&hint.v);
                            }
                            text
                        })
                        .collect::<Vec<_>>();
                    pdf_error(pdf_standard, reasons.join("\n"))
                })?
            }
            ExportFormat::Svg => typst_svg::svg(page, &Default::default()).into_bytes(),
            ExportFormat::Png { dpi } => return self.png(page, number, dpi, writer, path),
        };
        self.report(ExportStage::Writing);
        for bytes in data.chunks(256 * 1024) {
            checkpoint(&self.cancelled)?;
            writer
                .write_all(bytes)
                .map_err(|err| output::error(path, err))?;
        }
        Ok(())
    }

    fn png(
        &mut self,
        page: &Page,
        number: u32,
        dpi: u32,
        writer: &mut impl Write,
        path: &Path,
    ) -> Result<(), ExportError> {
        let (width, height) = dimensions(page, number, dpi)?;
        let options = typst_render::RenderOptions {
            pixel_per_pt: Scalar::new(f64::from(dpi) / 72.0),
            render_bleed: false,
        };
        let pixmap = typst_render::render(page, &options);
        checkpoint(&self.cancelled)?;
        if (pixmap.width(), pixmap.height()) != (width, height) {
            return Err(ExportError::Dimensions(number));
        }
        self.report(ExportStage::Writing);
        let mut encoder = png::Encoder::new(writer, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let ppm = (f64::from(dpi) / 0.0254).round() as u32;
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu: ppm,
            yppu: ppm,
            unit: png::Unit::Meter,
        }));
        let fail = |err: png::EncodingError| output::error(path, err);
        let mut png = encoder.write_header().map_err(fail)?;
        let mut stream = png.stream_writer().map_err(fail)?;
        // Consume the pixmap's allocation in place. PNG stores straight RGBA,
        // whereas tiny-skia stores colors premultiplied by alpha.
        for row in pixmap.take().chunks_exact_mut(width as usize * 4) {
            checkpoint(&self.cancelled)?;
            for pixel in row.as_chunks_mut::<4>().0 {
                let alpha = u16::from(pixel[3]);
                if alpha == 0 {
                    pixel.fill(0);
                } else if alpha < 255 {
                    for channel in &mut pixel[..3] {
                        *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                    }
                }
            }
            stream
                .write_all(row)
                .map_err(|err| output::error(path, err))?;
        }
        stream.finish().map_err(fail)?;
        png.finish().map_err(fail)
    }
}
