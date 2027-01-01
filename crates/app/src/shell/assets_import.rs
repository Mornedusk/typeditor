mod events;

use super::project::canonical_or_clean;
use gpui::ImageFormat as ClipboardFormat;
use image::{DynamicImage, ImageFormat, ImageReader};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, BufReader, BufWriter, Cursor, ErrorKind, Write},
    path::Path,
};
use time::OffsetDateTime;
use typeditor_core::vfs::canonical_root;
use typeditor_editor::view::{AssetDropSource, is_supported_image_path};
use typst_syntax::VirtualPath;

#[derive(Debug)]
struct Archived {
    snippet: String,
    caret_in_snippet: usize,
    wrote_files: bool,
}

fn archive(root: &Path, document: &Path, source: AssetDropSource) -> io::Result<Archived> {
    let real_root = canonical_root(root)?;
    let real_document = canonical_or_clean(document)?;
    let real_document_path = virtual_path(&real_root, &real_document)?;
    // Typst resolves paths against the active file ID, including in-project aliases.
    let document = VirtualPath::virtualize(root, document)
        .or_else(|_| VirtualPath::virtualize(&real_root, document))
        .unwrap_or(real_document_path);
    let parent = document
        .parent()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "document has no parent"))?;
    let mut wrote_files = false;
    let paths = match source {
        AssetDropSource::Paths(paths) if !paths.is_empty() => paths
            .iter()
            .map(|path| archive_path(&real_root, path, &mut wrote_files))
            .collect::<io::Result<Vec<_>>>()?,
        AssetDropSource::Paths(_) => {
            return Err(io::Error::new(ErrorKind::InvalidInput, "no image paths"));
        }
        AssetDropSource::Image { format, bytes } => {
            let path = archive_clipboard(&real_root, format, &bytes)?;
            wrote_files = true;
            vec![path]
        }
    };
    let mut snippet = String::new();
    let mut caret_in_snippet = 0;
    let mut labels = HashSet::new();
    for path in paths {
        if !snippet.is_empty() {
            snippet.push_str("\n\n");
        }
        snippet.push_str("#figure(\n  image(\"");
        push_escaped_string(&mut snippet, &path.relative_from(&parent));
        snippet.push_str("\"),\n  caption: [");
        if caret_in_snippet == 0 {
            caret_in_snippet = snippet.len();
        }
        snippet.push_str("],\n) <fig:");
        let base = slug(path.file_stem().unwrap_or_default());
        let label = if labels.contains(&base) {
            (2u64..)
                .map(|suffix| format!("{base}-{suffix}"))
                .find(|label| !labels.contains(label))
                .expect("at least one suffix is unused")
        } else {
            base
        };
        snippet.push_str(&label);
        snippet.push('>');
        labels.insert(label);
    }
    Ok(Archived {
        snippet,
        caret_in_snippet,
        wrote_files,
    })
}

fn archive_path(root: &Path, path: &Path, wrote_files: &mut bool) -> io::Result<VirtualPath> {
    if !is_supported_image_path(path) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "unsupported image path",
        ));
    }
    let real = canonical_root(path)?;
    if !real.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "image must be a regular file",
        ));
    }
    if real.starts_with(root) {
        return virtual_path(root, &real);
    }

    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid image filename"))?;
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let input = File::open(real)?;
    let archived = match ImageFormat::from_extension(extension) {
        Some(format @ (ImageFormat::Bmp | ImageFormat::Tiff)) => {
            let decoded = ImageReader::with_format(BufReader::new(input), format)
                .decode()
                .map_err(image_error)?;
            write_asset(root, stem, "png", |file| write_png(&decoded, file))
        }
        _ => {
            let mut input = input;
            write_asset(root, stem, extension, |file| {
                io::copy(&mut input, file).map(|_| ())
            })
        }
    }?;
    *wrote_files = true;
    Ok(archived)
}

fn archive_clipboard(
    root: &Path,
    format: ClipboardFormat,
    bytes: &[u8],
) -> io::Result<VirtualPath> {
    if bytes.is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "clipboard image is empty",
        ));
    }
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let stem = format!(
        "image-{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
    );
    let transcode = match format {
        ClipboardFormat::Bmp => ImageFormat::Bmp,
        ClipboardFormat::Tiff => ImageFormat::Tiff,
        ClipboardFormat::Ico => ImageFormat::Ico,
        ClipboardFormat::Pnm => ImageFormat::Pnm,
        ClipboardFormat::Png
        | ClipboardFormat::Jpeg
        | ClipboardFormat::Webp
        | ClipboardFormat::Gif
        | ClipboardFormat::Svg => {
            return write_asset(root, &stem, format.extension(), |file| {
                file.write_all(bytes)
            });
        }
    };
    let decoded = ImageReader::with_format(Cursor::new(bytes), transcode)
        .decode()
        .map_err(image_error)?;
    write_asset(root, &stem, "png", |file| write_png(&decoded, file))
}

fn write_png(decoded: &DynamicImage, file: &mut File) -> io::Result<()> {
    let mut writer = BufWriter::new(file);
    // PNG cannot encode the floating-point pixels some TIFFs decode to.
    if matches!(
        decoded,
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
    ) {
        DynamicImage::ImageRgba16(decoded.to_rgba16()).write_to(&mut writer, ImageFormat::Png)
    } else {
        decoded.write_to(&mut writer, ImageFormat::Png)
    }
    .map_err(image_error)?;
    writer.flush()
}

fn image_error(error: image::ImageError) -> io::Error {
    match error {
        image::ImageError::IoError(error) => error,
        error => io::Error::new(ErrorKind::InvalidData, error),
    }
}

fn write_asset(
    root: &Path,
    stem: &str,
    extension: &str,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<VirtualPath> {
    let dir = root.join("assets");
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    for number in 1..=u64::MAX {
        let name = if number == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem}-{number}.{extension}")
        };
        let path = dir.join(name);
        let virtual_path = virtual_path(root, &path)?;
        check_asset_dir(&dir)?;
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = check_asset_dir(&dir).and_then(|()| write(&mut file)) {
            if let Err(cleanup_error) = remove_failed_asset(&dir, &path, &file)
                && cleanup_error.kind() != ErrorKind::NotFound
            {
                tracing::warn!(
                    path = %path.display(),
                    error = %cleanup_error,
                    "failed to remove uncommitted asset"
                );
            }
            return Err(error);
        }
        return Ok(virtual_path);
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "no available asset name",
    ))
}

fn check_asset_dir(dir: &Path) -> io::Result<()> {
    let metadata = dir.symlink_metadata()?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "assets must be a real directory",
        ));
    }
    let resolved = canonical_root(dir)?;
    if resolved.parent() != dir.parent()
        || !resolved
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("assets"))
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "assets directory must be inside the project",
        ));
    }
    Ok(())
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn remove_failed_asset(dir: &Path, path: &Path, created: &File) -> io::Result<()> {
    check_asset_dir(dir)?;
    let current = path.symlink_metadata()?;
    if !current.is_file() || is_link(&current) || !same_asset(created, path, &current)? {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "asset entry was replaced",
        ));
    }
    fs::remove_file(path)
}

#[cfg(unix)]
fn same_asset(created: &File, _path: &Path, current: &Metadata) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let created = created.metadata()?;
    Ok((created.dev(), created.ino()) == (current.dev(), current.ino()))
}

#[cfg(windows)]
fn same_asset(created: &File, path: &Path, _current: &Metadata) -> io::Result<bool> {
    use std::os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, RawHandle},
    };

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ID_INFO_CLASS: i32 = 18;

    #[repr(C)]
    #[derive(Default, PartialEq, Eq)]
    struct FileIdInfo {
        volume_serial_number: u64,
        file_id: [u8; 16],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            info: *mut FileIdInfo,
            size: u32,
        ) -> i32;
    }

    fn file_id(file: &File) -> io::Result<FileIdInfo> {
        let mut info = FileIdInfo::default();
        // SAFETY: the handle is live and the initialized buffer matches FileIdInfo.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FILE_ID_INFO_CLASS,
                &mut info,
                size_of::<FileIdInfo>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    Ok(metadata.is_file() && !is_link(&metadata) && file_id(created)? == file_id(&file)?)
}

fn virtual_path(root: &Path, path: &Path) -> io::Result<VirtualPath> {
    let path = VirtualPath::virtualize(root, path)
        .map_err(|error| io::Error::new(ErrorKind::InvalidInput, error))?;
    path.realize(root)
        .map_err(|error| io::Error::new(ErrorKind::InvalidInput, error))?;
    Ok(path)
}

fn push_escaped_string(snippet: &mut String, path: &str) {
    for ch in path.chars() {
        match ch {
            '"' => snippet.push_str("\\\""),
            '\\' => snippet.push_str("\\\\"),
            ch if ch.is_control() => snippet.extend(ch.escape_unicode()),
            ch => snippet.push(ch),
        }
    }
}

fn slug(stem: &str) -> String {
    let result = stem
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if result.is_empty() {
        "image".into()
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::Temp;
    use image::{Rgb, RgbImage};

    fn fixture() -> DynamicImage {
        RgbImage::from_pixel(2, 3, Rgb([20, 40, 60])).into()
    }

    #[test]
    fn external_native_copy_preserves_collisions_and_uses_nested_relative_path() {
        let project = Temp::new();
        let external = Temp::new();
        let document = project.0.join("chapters").join("intro").join("main.typ");
        fs::create_dir_all(document.parent().unwrap()).unwrap();
        let source = external.0.join("Figure.PNG");
        fixture()
            .save_with_format(&source, ImageFormat::Png)
            .unwrap();
        let assets = project.0.join("assets");
        fs::create_dir(&assets).unwrap();
        let existing = assets.join("Figure.PNG");
        fs::write(&existing, b"occupied").unwrap();

        let archived = archive(
            &project.0,
            &document,
            AssetDropSource::Paths(vec![source.clone()]),
        )
        .unwrap();
        assert_eq!(
            archived.snippet,
            "#figure(\n  image(\"../../assets/Figure-2.PNG\"),\n  caption: [],\n) <fig:figure-2>"
        );
        assert!(archived.wrote_files);
        assert_eq!(fs::read(existing).unwrap(), b"occupied");
        assert_eq!(
            fs::read(assets.join("Figure-2.PNG")).unwrap(),
            fs::read(source).unwrap()
        );
    }

    #[test]
    fn project_images_keep_native_paths_and_first_caption_byte_offset() {
        let project = Temp::new();
        let document = project.0.join("main.typ");
        let bmp = project.0.join("图.bmp");
        let tiff = project.0.join("另.tiff");
        fixture().save_with_format(&bmp, ImageFormat::Bmp).unwrap();
        fixture()
            .save_with_format(&tiff, ImageFormat::Tiff)
            .unwrap();

        let archived = archive(
            &project.0,
            &document,
            AssetDropSource::Paths(vec![bmp, tiff]),
        )
        .unwrap();
        assert_eq!(
            archived.snippet,
            "#figure(\n  image(\"图.bmp\"),\n  caption: [],\n) <fig:image>\n\n\
             #figure(\n  image(\"另.tiff\"),\n  caption: [],\n) <fig:image-2>"
        );
        assert_eq!(
            archived.caret_in_snippet,
            archived.snippet.find("[]").unwrap() + 1
        );
        assert!(!archived.wrote_files);
        assert!(!project.0.join("assets").exists());
    }

    #[test]
    fn external_uppercase_bitmap_and_tiff_become_pngs_with_unique_names() {
        let project = Temp::new();
        let external = Temp::new();
        let bmp = external.0.join("scan.BMP");
        let tiff = external.0.join("scan.TIFF");
        fixture().save_with_format(&bmp, ImageFormat::Bmp).unwrap();
        fixture()
            .save_with_format(&tiff, ImageFormat::Tiff)
            .unwrap();

        let archived = archive(
            &project.0,
            &project.0.join("main.typ"),
            AssetDropSource::Paths(vec![bmp, tiff]),
        )
        .unwrap();
        assert!(archived.wrote_files);
        for name in ["scan.png", "scan-2.png"] {
            assert!(
                archived
                    .snippet
                    .contains(&format!("image(\"assets/{name}\")"))
            );
            let saved = fs::read(project.0.join("assets").join(name)).unwrap();
            let decoded = image::load_from_memory_with_format(&saved, ImageFormat::Png).unwrap();
            assert_eq!(decoded.to_rgb8(), fixture().to_rgb8());
        }
    }

    #[test]
    fn clipboard_bitmap_decodes_to_timestamped_png() {
        let project = Temp::new();
        let mut bmp = Cursor::new(Vec::new());
        fixture().write_to(&mut bmp, ImageFormat::Bmp).unwrap();
        let archived = archive(
            &project.0,
            &project.0.join("main.typ"),
            AssetDropSource::Image {
                format: ClipboardFormat::Bmp,
                bytes: bmp.into_inner(),
            },
        )
        .unwrap();
        assert!(archived.wrote_files);
        let mut files = fs::read_dir(project.0.join("assets")).unwrap();
        let path = files.next().unwrap().unwrap().path();
        assert!(files.next().is_none());
        let filename = path.file_name().unwrap().to_str().unwrap();
        let timestamp = filename
            .strip_prefix("image-")
            .unwrap()
            .strip_suffix(".png")
            .unwrap();
        let (date, time) = timestamp.split_once('-').unwrap();
        assert_eq!(date.len(), 8);
        assert_eq!(time.len(), 6);
        assert!(
            date.bytes()
                .chain(time.bytes())
                .all(|byte| byte.is_ascii_digit())
        );
        assert!(archived.snippet.contains(&format!("\"assets/{filename}\"")));
        let decoded =
            image::load_from_memory_with_format(&fs::read(path).unwrap(), ImageFormat::Png)
                .unwrap();
        assert_eq!(decoded.to_rgb8(), fixture().to_rgb8());
    }

    #[test]
    fn rejects_outside_document_and_non_directory_asset_destination() {
        let project = Temp::new();
        let external = Temp::new();
        let source = external.0.join("image.png");
        fixture()
            .save_with_format(&source, ImageFormat::Png)
            .unwrap();
        let drop = || AssetDropSource::Paths(vec![source.clone()]);
        assert_eq!(
            archive(&project.0, &external.0.join("main.typ"), drop())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        let assets = project.0.join("assets");
        assert!(!assets.exists());
        fs::write(&assets, b"occupied").unwrap();
        assert!(archive(&project.0, &project.0.join("main.typ"), drop()).is_err());
        assert_eq!(fs::read(assets).unwrap(), b"occupied");
    }

    #[test]
    fn failed_writes_remove_partial_files_and_keep_completed_assets() {
        let project = Temp::new();
        let external = Temp::new();
        let good = external.0.join("good.png");
        fixture().save_with_format(&good, ImageFormat::Png).unwrap();
        let malformed = external.0.join("broken.BMP");
        fs::write(&malformed, b"invalid bitmap").unwrap();
        let error = archive(
            &project.0,
            &project.0.join("main.typ"),
            AssetDropSource::Paths(vec![good.clone(), malformed]),
        )
        .unwrap_err();
        assert!(matches!(
            error.kind(),
            ErrorKind::InvalidData | ErrorKind::UnexpectedEof
        ));
        let assets = project.0.join("assets");
        assert_eq!(
            fs::read(assets.join("good.png")).unwrap(),
            fs::read(good).unwrap()
        );
        assert!(!assets.join("broken.png").exists());

        let write_error = write_asset(&project.0, "partial", "png", |file| {
            file.write_all(b"incomplete")?;
            Err(io::Error::other("injected write failure"))
        })
        .unwrap_err();
        assert_eq!(write_error.to_string(), "injected write failure");
        assert!(!assets.join("partial.png").exists());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn failed_write_preserves_replacement_at_asset_path() {
        let project = Temp::new();
        let assets = project.0.join("assets");
        let reserved = assets.join("partial.png");
        let moved = assets.join("moved.png");
        let error = write_asset(&project.0, "partial", "png", |file| {
            file.write_all(b"incomplete")?;
            fs::rename(&reserved, &moved)?;
            fs::write(&reserved, b"user replacement")?;
            Err(io::Error::other("injected write failure after replacement"))
        })
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "injected write failure after replacement"
        );
        assert_eq!(fs::read(moved).unwrap(), b"incomplete");
        assert_eq!(fs::read(reserved).unwrap(), b"user replacement");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_asset_directory_symlink_and_escapes_typst_path_strings() {
        let project = Temp::new();
        let external = Temp::new();
        let document = project.0.join("main.typ");
        let source = external.0.join("external.svg");
        fs::write(&source, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
        std::os::unix::fs::symlink(&external.0, project.0.join("assets")).unwrap();
        assert_eq!(
            archive(&project.0, &document, AssetDropSource::Paths(vec![source]))
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read_dir(&external.0).unwrap().count(), 1);

        let quoted = project.0.join("quote\"\n.svg");
        fs::write(&quoted, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
        let archived =
            archive(&project.0, &document, AssetDropSource::Paths(vec![quoted])).unwrap();
        assert!(archived.snippet.contains("image(\"quote\\\"\\u{a}.svg\")"));
        assert!(!typst_syntax::parse(&archived.snippet).erroneous());
    }
}
