use super::{invalid, outside};
use std::ffi::{OsStr, c_void};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::mem::{offset_of, size_of};
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
    io::{AsRawHandle, RawHandle},
};
use std::path::{Component, Path, PathBuf, Prefix};

const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const FILE_SHARE_DELETE: u32 = 4;
const FILE_LIST_DIRECTORY: u32 = 1;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const DELETE: u32 = 0x0001_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ID_INFO: i32 = 18;
const FILE_RENAME_INFO: i32 = 3;
const FILE_RENAME_INFO_EX: i32 = 22;
const FILE_DISPOSITION_INFO: i32 = 4;
const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 1;
const FILE_RENAME_POSIX_SEMANTICS: u32 = 2;
const CSTR_EQUAL: i32 = 2;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        file: RawHandle,
        class: i32,
        info: *mut c_void,
        size: u32,
    ) -> i32;
    fn SetFileInformationByHandle(
        file: RawHandle,
        class: i32,
        info: *const c_void,
        size: u32,
    ) -> i32;
    fn CompareStringOrdinal(
        left: *const u16,
        left_len: i32,
        right: *const u16,
        right_len: i32,
        ignore_case: i32,
    ) -> i32;
}

pub(super) fn validate_prefix(prefix: Prefix<'_>) -> io::Result<()> {
    match prefix {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => Ok(()),
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            validate_name(server)?;
            validate_name(share)
        }
        _ => Err(invalid("Windows device paths are forbidden")),
    }
}

pub(super) fn validate_name(name: &OsStr) -> io::Result<()> {
    let name = name.to_str().ok_or_else(|| invalid("path must be UTF-8"))?;
    if name.ends_with([' ', '.'])
        || name.encode_utf16().count() > 255
        || name
            .chars()
            .any(|ch| ch < ' ' || r#"<>:"/\|?*"#.contains(ch))
    {
        return Err(invalid("invalid Windows path component"));
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let numbered_device = ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if numbered_device
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        )
    {
        return Err(invalid("Windows device names are forbidden"));
    }
    Ok(())
}

pub(super) fn relative_to<'a>(path: &'a Path, cwd: &Path, root: &Path) -> io::Result<&'a Path> {
    for base in [root, cwd] {
        let mut parts = path.components();
        if base.components().all(|expected| {
            parts
                .next()
                .is_some_and(|part| same_component(part, expected))
        }) {
            let tail = parts.as_path();
            let anchor = path
                .ancestors()
                .nth(tail.components().count())
                .ok_or_else(outside)?;
            // Win32 case folding also matches names in case-sensitive directories. Verify the
            // actual root before using the suffix with the pinned canonical directory.
            match anchor.canonicalize() {
                Ok(canonical) if canonical == root => return Ok(tail),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Err(outside())
}

fn same_component(a: Component<'_>, b: Component<'_>) -> bool {
    match (a, b) {
        (Component::Prefix(a), Component::Prefix(b)) => match (a.kind(), b.kind()) {
            (
                Prefix::Disk(a) | Prefix::VerbatimDisk(a),
                Prefix::Disk(b) | Prefix::VerbatimDisk(b),
            ) => a == b,
            (
                Prefix::UNC(a_server, a_share) | Prefix::VerbatimUNC(a_server, a_share),
                Prefix::UNC(b_server, b_share) | Prefix::VerbatimUNC(b_server, b_share),
            ) => same_name(a_server, b_server) && same_name(a_share, b_share),
            _ => false,
        },
        (Component::Normal(a), Component::Normal(b)) => same_name(a, b),
        _ => a == b,
    }
}

fn same_name(a: &OsStr, b: &OsStr) -> bool {
    let a: Vec<_> = a.encode_wide().collect();
    let b: Vec<_> = b.encode_wide().collect();
    // SAFETY: each pointer refers to the given number of UTF-16 code units.
    unsafe {
        CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
            == CSTR_EQUAL
    }
}

pub(super) struct Directory {
    path: PathBuf,
    // Omitting FILE_SHARE_DELETE pins every ancestor for the full operation.
    pinned: Vec<File>,
}

impl Directory {
    pub(super) fn open_root(root: &Path) -> io::Result<Self> {
        let ancestors: Vec<_> = root.ancestors().filter(|path| path.has_root()).collect();
        let mut pinned = Vec::with_capacity(ancestors.len());
        for path in ancestors.into_iter().rev() {
            pinned.push(pin_directory(path)?);
        }
        Ok(Self {
            path: root.to_owned(),
            pinned,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn child(mut self, name: &OsStr, create: bool) -> io::Result<Self> {
        self.path.push(name);
        let file = match pin_directory(&self.path) {
            Err(error) if create && error.kind() == ErrorKind::NotFound => {
                if let Err(error) = fs::create_dir(&self.path)
                    && error.kind() != ErrorKind::AlreadyExists
                {
                    return Err(error);
                }
                pin_directory(&self.path)?
            }
            result => result?,
        };
        self.pinned.push(file);
        Ok(self)
    }

    pub(super) fn open(&self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(self.path.join(name))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || is_reparse(&metadata) {
            return Err(invalid("path must refer to a regular file"));
        }
        Ok(file)
    }

    pub(super) fn version(&self, name: &str) -> io::Result<Version> {
        Version::of(&self.open(name)?)
    }

    pub(super) fn create_temp(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .access_mode(GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ)
            .create_new(true)
            .open(self.path.join(name))
    }

    pub(super) fn publish(
        &self,
        file: &File,
        _name: &str,
        target: &str,
        replace: bool,
    ) -> io::Result<()> {
        // Rename the open staging handle so a name swap cannot redirect the source.
        let destination = self.path.join(target);
        let name: Vec<_> = destination.as_os_str().encode_wide().collect();
        #[repr(C)]
        struct RenameInfo {
            flags: u32,
            root: RawHandle,
            name_bytes: u32,
            name_start: u16,
        }
        let name_bytes = name.len() * size_of::<u16>();
        let length = (offset_of!(RenameInfo, name_start) + name_bytes + size_of::<u16>())
            .max(size_of::<RenameInfo>());
        let mut buffer = vec![0u64; length.div_ceil(size_of::<u64>())];
        let info = buffer.as_mut_ptr().cast::<RenameInfo>();
        // SAFETY: the aligned buffer covers the header and the complete variable-length UTF-16 name.
        let result = unsafe {
            (*info).flags = if replace {
                FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS
            } else {
                0
            };
            (*info).name_bytes = name_bytes as u32;
            (&raw mut (*info).name_start).copy_from_nonoverlapping(name.as_ptr(), name.len());
            SetFileInformationByHandle(
                file.as_raw_handle(),
                if replace {
                    FILE_RENAME_INFO_EX
                } else {
                    FILE_RENAME_INFO
                },
                info.cast(),
                length as u32,
            )
        };
        result_code(result)
    }

    pub(super) fn cleanup_temp(&self, file: &File, _name: &str) {
        let delete: i32 = 1;
        // SAFETY: the handle is live and FILE_DISPOSITION_INFO contains one BOOL.
        let result = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FILE_DISPOSITION_INFO,
                (&raw const delete).cast(),
                size_of::<i32>() as u32,
            )
        };
        if let Err(error) = result_code(result) {
            eprintln!("ACP staging file cleanup failed: {error}");
        }
    }
}

fn pin_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || is_reparse(&metadata) {
        return Err(invalid(
            "path parent must be a directory without reparse points",
        ));
    }
    Ok(file)
}

fn is_reparse(metadata: &Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn result_code(result: i32) -> io::Result<()> {
    if result != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[repr(C)]
#[derive(Default, PartialEq, Eq)]
struct FileId {
    volume: u64,
    id: [u8; 16],
}

#[derive(PartialEq, Eq)]
pub(super) struct Version {
    identity: FileId,
    len: u64,
    modified: u64,
}

impl Version {
    pub(super) fn of(file: &File) -> io::Result<Self> {
        let mut identity = FileId::default();
        // SAFETY: the live handle and writable buffer match the FILE_ID_INFO contract.
        let result = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FILE_ID_INFO,
                (&raw mut identity).cast(),
                size_of::<FileId>() as u32,
            )
        };
        result_code(result)?;
        let metadata = file.metadata()?;
        Ok(Self {
            identity,
            len: metadata.file_size(),
            modified: metadata.last_write_time(),
        })
    }
}
