use super::{changed, invalid, outside};
use std::ffi::{CStr, CString, OsStr, c_char, c_int};
use std::fs::{File, Metadata};
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path, PathBuf};

// These open(2) flags differ between Darwin and Linux, including Linux's ARM ABI.
#[cfg(target_os = "macos")]
const DIRECTORY: c_int = 0x0010_0000;
#[cfg(target_os = "macos")]
const NOFOLLOW: c_int = 0x100;
#[cfg(target_os = "macos")]
const CLOEXEC: c_int = 0x0100_0000;
#[cfg(target_os = "macos")]
const NONBLOCK: c_int = 0x4;
#[cfg(target_os = "macos")]
const CREATE_EXCLUSIVE: c_int = 0x200 | 0x800;

#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const DIRECTORY: c_int = 0x4000;
#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const NOFOLLOW: c_int = 0x8000;
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "arm", target_arch = "aarch64"))
))]
const DIRECTORY: c_int = 0x10000;
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "arm", target_arch = "aarch64"))
))]
const NOFOLLOW: c_int = 0x20000;
#[cfg(target_os = "linux")]
const CLOEXEC: c_int = 0x80000;
#[cfg(target_os = "linux")]
const PATH_ONLY: c_int = 0x20_0000;
#[cfg(target_os = "linux")]
const CREATE_EXCLUSIVE: c_int = 0x40 | 0x80;
const WRITE_ONLY: c_int = 1;

unsafe extern "C" {
    fn openat(fd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    #[cfg(target_os = "linux")]
    fn mkdirat(fd: c_int, path: *const c_char, mode: std::ffi::c_uint) -> c_int;
    #[cfg(target_os = "macos")]
    fn mkdirat(fd: c_int, path: *const c_char, mode: u16) -> c_int;
    fn unlinkat(fd: c_int, path: *const c_char, flags: c_int) -> c_int;
    fn renameat(from: c_int, source: *const c_char, to: c_int, target: *const c_char) -> c_int;
    fn linkat(
        from: c_int,
        source: *const c_char,
        to: c_int,
        target: *const c_char,
        flags: c_int,
    ) -> c_int;
}

pub(super) fn relative_to<'a>(path: &'a Path, cwd: &Path, root: &Path) -> io::Result<&'a Path> {
    path.strip_prefix(root)
        .or_else(|_| path.strip_prefix(cwd))
        .map_err(|_| outside())
}

pub(super) struct Directory {
    path: PathBuf,
    file: File,
}

impl Directory {
    pub(super) fn open_root(root: &Path) -> io::Result<Self> {
        let mut current = Self {
            path: PathBuf::from("/"),
            file: File::open("/")?,
        };
        for part in root.components() {
            if let Component::Normal(name) = part {
                current = current.child(name, false)?;
            }
        }
        Ok(current)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn child(self, name: &OsStr, create: bool) -> io::Result<Self> {
        let encoded = encode(name)?;
        let file = match self.open_at(&encoded, DIRECTORY | NOFOLLOW) {
            Err(error) if create && error.kind() == ErrorKind::NotFound => {
                self.check_current()?;
                // SAFETY: the directory and the terminated name are live during the call.
                let result = unsafe { mkdirat(self.file.as_raw_fd(), encoded.as_ptr(), 0o777) };
                if let Err(error) = result_code(result)
                    && error.kind() != ErrorKind::AlreadyExists
                {
                    return Err(error);
                }
                self.open_at(&encoded, DIRECTORY | NOFOLLOW)?
            }
            result => result?,
        };
        Ok(Self {
            path: self.path.join(name),
            file,
        })
    }

    pub(super) fn check_current(&self) -> io::Result<()> {
        let current = Self::open_root(&self.path)?;
        if !same_inode(&self.file.metadata()?, &current.file.metadata()?) {
            return Err(changed());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn open(&self, name: &str) -> io::Result<File> {
        // An O_PATH descriptor identifies the inode without opening a device or blocking on a FIFO.
        let entry = self.lookup(&encode(OsStr::new(name))?)?;
        File::open(Path::new("/proc/self/fd").join(entry.as_raw_fd().to_string())).map_err(
            |error| {
                if error.kind() == ErrorKind::NotFound {
                    io::Error::other(error)
                } else {
                    error
                }
            },
        )
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open(&self, name: &str) -> io::Result<File> {
        let metadata = self.path.join(name).symlink_metadata()?;
        regular(&metadata)?;
        let file = self.open_at(&encode(OsStr::new(name))?, NOFOLLOW | NONBLOCK)?;
        let opened = file.metadata()?;
        if !same_inode(&metadata, &opened) {
            return Err(changed());
        }
        regular(&opened)?;
        Ok(file)
    }

    #[cfg(target_os = "linux")]
    fn lookup(&self, name: &CStr) -> io::Result<File> {
        let entry = self.open_at(name, PATH_ONLY | NOFOLLOW)?;
        regular(&entry.metadata()?)?;
        Ok(entry)
    }

    pub(super) fn version(&self, name: &str) -> io::Result<Version> {
        #[cfg(target_os = "linux")]
        let file = self.lookup(&encode(OsStr::new(name))?)?;
        #[cfg(target_os = "macos")]
        let file = self.open(name)?;
        Version::of(&file)
    }

    pub(super) fn create_temp(&self, name: &str) -> io::Result<File> {
        self.open_at(
            &encode(OsStr::new(name))?,
            WRITE_ONLY | CREATE_EXCLUSIVE | NOFOLLOW,
        )
    }

    pub(super) fn publish(
        &self,
        file: &File,
        name: &str,
        target: &str,
        replace: bool,
    ) -> io::Result<()> {
        let source = encode(OsStr::new(name))?;
        let target = encode(OsStr::new(target))?;
        self.check_temp(file, &source)?;
        let fd = self.file.as_raw_fd();
        // SAFETY: both arguments are terminated single components relative to the live directory.
        let result = unsafe {
            if replace {
                renameat(fd, source.as_ptr(), fd, target.as_ptr())
            } else {
                linkat(fd, source.as_ptr(), fd, target.as_ptr(), 0)
            }
        };
        result_code(result)?;
        if !replace {
            self.cleanup_temp(file, name);
        }
        Ok(())
    }

    pub(super) fn cleanup_temp(&self, file: &File, name: &str) {
        if let Err(error) = encode(OsStr::new(name)).and_then(|name| self.remove_temp(file, &name))
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("ACP staging file cleanup failed: {error}");
        }
    }

    fn check_temp(&self, file: &File, name: &CStr) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        let entry = self.lookup(name)?;
        #[cfg(target_os = "macos")]
        let entry = self.open_at(name, NOFOLLOW | NONBLOCK)?;
        if !same_inode(&file.metadata()?, &entry.metadata()?) {
            return Err(changed());
        }
        Ok(())
    }

    fn remove_temp(&self, file: &File, name: &CStr) -> io::Result<()> {
        self.check_temp(file, name)?;
        // SAFETY: the directory and the terminated name are live during the call.
        result_code(unsafe { unlinkat(self.file.as_raw_fd(), name.as_ptr(), 0) })
    }

    fn open_at(&self, name: &CStr, flags: c_int) -> io::Result<File> {
        // SAFETY: the directory and the terminated name are live. The variadic mode is promoted
        // to int and used only for creation.
        let fd = unsafe {
            openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                flags | CLOEXEC,
                0o600 as c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new owned descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn result_code(result: c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn encode(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| invalid("path contains a NUL byte"))
}

fn regular(metadata: &Metadata) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(invalid("path must refer to a regular file"));
    }
    Ok(())
}

fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[derive(PartialEq, Eq)]
pub(super) struct Version {
    identity: (u64, u64),
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Version {
    pub(super) fn of(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            identity: (metadata.dev(), metadata.ino()),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}
