use super::*;
use ::image::{
    DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat, ImageReader,
    RgbaImage, codecs::png::PngEncoder,
};
use std::io::{self, Cursor, Read, Write};

pub(super) const MAX_BYTES: usize = 10 * 1024 * 1024;
// A 48 logical-pixel chip remains sharp at up to 3x device scale.
const THUMBNAIL_EDGE: u32 = 48 * 3;
const LIGHTBOX_EDGE: u32 = 1024;
// Limit the full-size decode to 64 MiB of samples and 16 megapixels,
// independently of the compressed payload and its aspect ratio.
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = MAX_PIXELS * 4;
pub(super) const MAX_CLIPBOARD_BYTES: usize = MAX_DECODE_BYTES as usize;

pub(super) enum Source {
    File(PathBuf),
    Clipboard(Vec<u8>),
}

impl Source {
    pub(super) fn read(self) -> Result<Photo, Problem> {
        let (mut bytes, name, clipboard) = match self {
            Self::File(path) => {
                let meta = path.metadata().map_err(|_| Problem::Invalid)?;
                if !meta.is_file() {
                    return Err(Problem::Invalid);
                }
                if meta.len() > MAX_BYTES as u64 {
                    return Err(Problem::Limit);
                }
                let file = std::fs::File::open(&path).map_err(|_| Problem::Invalid)?;
                let mut bytes = Vec::new();
                file.take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| Problem::Invalid)?;
                let name = path.file_name().map(|s| s.to_string_lossy().into_owned());
                (bytes, name, false)
            }
            Self::Clipboard(bytes) => (bytes, None, true),
        };
        let format = ::image::guess_format(&bytes).map_err(|_| Problem::Invalid)?;
        let normalize = clipboard && format != ImageFormat::Png;
        let mime_type = match format {
            ImageFormat::Png => "image/png",
            ImageFormat::Bmp
            | ImageFormat::Tiff
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::WebP
                if normalize =>
            {
                "image/png"
            }
            ImageFormat::Jpeg => "image/jpeg",
            ImageFormat::Gif => "image/gif",
            ImageFormat::WebP => "image/webp",
            _ => return Err(Problem::Invalid),
        };
        if bytes.len()
            > if normalize {
                MAX_CLIPBOARD_BYTES
            } else {
                MAX_BYTES
            }
        {
            return Err(Problem::Limit);
        }
        let mut image = decode(&bytes, format)?;
        if normalize {
            let rgba = image.into_rgba8();
            bytes = png(&rgba)?;
            image = DynamicImage::ImageRgba8(rgba);
        }
        let attachment = ImageAttachment {
            bytes,
            mime_type: mime_type.into(),
            name,
            local_path: None,
        };
        attachment.validate().map_err(|_| Problem::Invalid)?;
        let history = if attachment.bytes.len() > (THUMBNAIL_EDGE.pow(2) * 4) as usize {
            let preview = image
                .thumbnail(
                    LIGHTBOX_EDGE.min(image.width()),
                    LIGHTBOX_EDGE.min(image.height()),
                )
                .into_rgba8();
            let bytes = png(&preview)?;
            (bytes.len() < attachment.bytes.len()).then(|| {
                Arc::new(ImageAttachment {
                    bytes,
                    mime_type: "image/png".into(),
                    name: attachment.name.clone(),
                    local_path: None,
                })
            })
        } else {
            None
        };
        let mut thumbnail = scaled(image, THUMBNAIL_EDGE);
        to_bgra(&mut thumbnail);
        Ok(Photo {
            id: next_id(),
            attachment: Arc::new(attachment),
            thumbnail: Arc::new(thumbnail),
            history,
        })
    }
}

fn decode(bytes: &[u8], format: ImageFormat) -> Result<DynamicImage, Problem> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = ::image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| Problem::Invalid)?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DECODE_BYTES
    {
        return Err(Problem::Limit);
    }
    let orientation = decoder.orientation().map_err(|_| Problem::Invalid)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| Problem::Invalid)?;
    image.apply_orientation(orientation);
    Ok(image)
}

pub(super) fn zoom(attachment: &ImageAttachment) -> Result<RgbaImage, Problem> {
    let format = ::image::guess_format(&attachment.bytes).map_err(|_| Problem::Invalid)?;
    let mut pixels = scaled(decode(&attachment.bytes, format)?, LIGHTBOX_EDGE);
    to_bgra(&mut pixels);
    Ok(pixels)
}

fn scaled(image: DynamicImage, edge: u32) -> RgbaImage {
    if image.width().max(image.height()) > edge {
        image.thumbnail(edge, edge).into_rgba8()
    } else {
        image.into_rgba8()
    }
}

fn to_bgra(data: &mut RgbaImage) {
    // RenderImage consumes BGRA rows.
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

fn png(rgba: &RgbaImage) -> Result<Vec<u8>, Problem> {
    let mut writer = LimitedPng(Vec::new());
    if PngEncoder::new(&mut writer)
        .write_image(rgba, rgba.width(), rgba.height(), ExtendedColorType::Rgba8)
        .is_err()
    {
        return Err(if writer.0.len() == MAX_BYTES {
            Problem::Limit
        } else {
            Problem::Invalid
        });
    }
    Ok(writer.0)
}

struct LimitedPng(Vec<u8>);

impl Write for LimitedPng {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let remaining = MAX_BYTES - self.0.len();
        if remaining == 0 {
            return Err(io::Error::other("PNG exceeds the attachment size limit"));
        }
        self.0.write(&bytes[..bytes.len().min(remaining)])
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
