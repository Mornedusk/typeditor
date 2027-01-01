use super::super::jsonrpc::MAX_FILE_TEXT_BYTES;
use crate::FileEditRecord;
use serde_json::Value;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
#[path = "files/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "files/windows.rs"]
mod platform;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(super) fn read(cwd: &str, p: &Value) -> io::Result<String> {
    let start_line = number(p, "line")?;
    let line = start_line.unwrap_or(1);
    if line == 0 {
        return Err(invalid("line must be one-based"));
    }
    let limit = number(p, "limit")?;
    let target = Target::resolve(cwd, p, false)?;
    let mut file = target.parent.open(&target.name)?;
    #[cfg(unix)]
    target.parent.check_current()?;
    let text = read_text(&mut file)?;
    if start_line.is_none() && limit.is_none() {
        return Ok(text);
    }
    let start = if line == 1 {
        0
    } else {
        let skip = usize::try_from(line - 2).unwrap_or(usize::MAX);
        text.match_indices('\n')
            .nth(skip)
            .ok_or_else(|| invalid("line starts beyond end of file"))?
            .0
            + 1
    };
    let count = limit
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(usize::MAX);
    let length = text[start..]
        .split_inclusive('\n')
        .take(count)
        .map(str::len)
        .sum::<usize>();
    if start == 0 && length == text.len() {
        return Ok(text);
    }
    Ok(text[start..start + length].to_owned())
}

pub(super) fn write(cwd: &str, p: &Value) -> io::Result<FileEditRecord> {
    let content = p["content"]
        .as_str()
        .ok_or_else(|| invalid("content must be a string"))?;
    check_text(content.as_bytes(), ErrorKind::InvalidInput)?;
    let target = Target::resolve(cwd, p, true)?;
    let original = match target.parent.open(&target.name) {
        Ok(mut file) => {
            let before = platform::Version::of(&file)?;
            let text = read_text(&mut file)?;
            if platform::Version::of(&file)? != before {
                return Err(changed());
            }
            Some((file, before, text))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let path = target.canonical_path(original.is_some())?;
    let mut temp = Temp::create(&target)?;
    temp.file.write_all(content.as_bytes())?;
    #[cfg(unix)]
    if let Some((file, _, _)) = &original {
        temp.file.set_permissions(file.metadata()?.permissions())?;
    }
    temp.file.sync_all()?;
    #[cfg(unix)]
    target.parent.check_current()?;
    if let Some((_, before, _)) = &original
        && target.parent.version(&target.name)? != *before
    {
        return Err(changed());
    }
    temp.publish(&target, original.is_some())?;
    let created = original.is_none();
    Ok(FileEditRecord {
        path,
        old_text: original.map(|(_, _, text)| text),
        new_text: Some(content.to_owned()),
        unified_diff: None,
        created,
    })
}

fn number(p: &Value, key: &str) -> io::Result<Option<u64>> {
    p.get(key)
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| invalid("expected an unsigned integer"))
        })
        .transpose()
}

fn read_text(file: &mut File) -> io::Result<String> {
    let len = file.metadata()?.len();
    if len > MAX_FILE_TEXT_BYTES as u64 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "file exceeds 16 MiB",
        ));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_FILE_TEXT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    check_text(&bytes, ErrorKind::InvalidData)?;
    String::from_utf8(bytes).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

fn check_text(bytes: &[u8], kind: ErrorKind) -> io::Result<()> {
    if bytes.len() > MAX_FILE_TEXT_BYTES {
        return Err(io::Error::new(kind, "text exceeds 16 MiB"));
    }
    if bytes.contains(&0) {
        return Err(io::Error::new(kind, "text contains a NUL byte"));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn changed() -> io::Error {
    io::Error::new(
        ErrorKind::WouldBlock,
        "workspace entry changed during file access",
    )
}

fn outside() -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, "path is outside the workspace")
}

struct Target {
    root: PathBuf,
    parent: platform::Directory,
    name: String,
}

impl Target {
    fn resolve(cwd: &str, p: &Value, create: bool) -> io::Result<Self> {
        let raw = p["path"]
            .as_str()
            .filter(|path| {
                !path.is_empty()
                    && !path.contains('\0')
                    && !path.ends_with(std::path::is_separator)
                    && !path
                        .rsplit(std::path::is_separator)
                        .next()
                        .is_some_and(|last| last == ".")
            })
            .ok_or_else(|| invalid("path must name a file"))?;
        let path = Path::new(raw);
        for component in path.components() {
            match component {
                Component::ParentDir => return Err(invalid("parent traversal is forbidden")),
                #[cfg(windows)]
                Component::Normal(name) => platform::validate_name(name)?,
                #[cfg(windows)]
                Component::Prefix(prefix) => platform::validate_prefix(prefix.kind())?,
                _ => {}
            }
        }
        if path.file_name().is_none() {
            return Err(invalid("path must name a file"));
        }
        let cwd = std::path::absolute(cwd)?;
        let root = cwd.canonicalize()?;
        let relative = if path.is_absolute() {
            platform::relative_to(path, &cwd, &root)?
        } else if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_)))
        {
            return Err(invalid("path must be relative or fully absolute"));
        } else {
            path
        };
        let mut parts = relative.components().filter_map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        });
        let name = parts
            .next_back()
            .ok_or_else(|| invalid("path must name a file"))?;
        let name = name
            .to_str()
            .ok_or_else(|| invalid("path must be UTF-8"))?
            .to_owned();
        let mut parent = platform::Directory::open_root(&root)?;
        for part in parts {
            parent = parent.child(part, create)?;
        }
        Ok(Self { root, parent, name })
    }

    fn canonical_path(&self, exists: bool) -> io::Result<String> {
        #[cfg(unix)]
        self.parent.check_current()?;
        let path = if exists {
            self.parent.path().join(&self.name).canonicalize()?
        } else {
            self.parent.path().canonicalize()?.join(&self.name)
        };
        if !path.starts_with(&self.root) {
            return Err(outside());
        }
        path.into_os_string()
            .into_string()
            .map_err(|_| invalid("canonical path must be UTF-8"))
    }
}

struct Temp<'a> {
    parent: &'a platform::Directory,
    name: String,
    file: File,
    pending: bool,
}

impl<'a> Temp<'a> {
    fn create(target: &'a Target) -> io::Result<Self> {
        let parent = &target.parent;
        loop {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let name = format!(".typeditor-acp-{}-{id}.tmp", std::process::id());
            // Even on case-insensitive volumes the staging name must differ from the target.
            if name.eq_ignore_ascii_case(&target.name) {
                continue;
            }
            match parent.create_temp(&name) {
                Ok(file) => {
                    return Ok(Self {
                        parent,
                        name,
                        file,
                        pending: true,
                    });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn publish(&mut self, target: &Target, replace: bool) -> io::Result<()> {
        self.parent
            .publish(&self.file, &self.name, &target.name, replace)?;
        self.pending = false;
        Ok(())
    }
}

impl Drop for Temp<'_> {
    fn drop(&mut self) {
        if self.pending {
            self.parent.cleanup_temp(&self.file, &self.name);
        }
    }
}

#[cfg(test)]
mod tests;
