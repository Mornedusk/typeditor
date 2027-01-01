use super::*;
use serde_json::json;
use std::fs;

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> io::Result<Self> {
        loop {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("typeditor-acp-test-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn cwd(&self) -> io::Result<&str> {
        self.0
            .to_str()
            .ok_or_else(|| invalid("test workspace must be UTF-8"))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("ACP test workspace cleanup failed: {error}");
        }
    }
}

#[test]
fn read_uses_one_based_lines_and_preserves_terminators() -> io::Result<()> {
    let workspace = Workspace::new()?;
    let text = "甲\r\nβ\n\nlast";
    let path = workspace.0.join("text.typ");
    fs::write(&path, text)?;
    let cwd = workspace.cwd()?;
    assert_eq!(read(cwd, &json!({"path": path}))?, text);
    assert_eq!(
        read(
            cwd,
            &json!({"path": path.canonicalize()?, "line": 1, "limit": 2})
        )?,
        "甲\r\nβ\n"
    );
    assert_eq!(
        read(cwd, &json!({"path": "text.typ", "line": 3}))?,
        "\nlast"
    );
    assert_eq!(
        read(
            cwd,
            &json!({"path": "text.typ", "line": 4, "limit": u64::MAX})
        )?,
        "last"
    );
    assert_eq!(
        read(cwd, &json!({"path": "text.typ", "line": 4, "limit": 0}))?,
        ""
    );
    for line in [
        json!(0),
        json!(5),
        json!(u64::MAX),
        json!(-1),
        json!(1.5),
        json!(null),
    ] {
        assert_eq!(
            read(cwd, &json!({"path": "text.typ", "line": line}))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    for limit in [json!(-1), json!("2"), json!(null)] {
        assert_eq!(
            read(cwd, &json!({"path": "text.typ", "limit": limit}))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    fs::write(&path, "\n")?;
    assert_eq!(read(cwd, &json!({"path": path, "line": 2}))?, "");
    assert!(read(cwd, &json!({"path": path, "line": 3})).is_err());
    fs::write(&path, "")?;
    assert_eq!(read(cwd, &json!({"path": path}))?, "");
    assert_eq!(read(cwd, &json!({"path": path, "line": 1}))?, "");
    assert!(read(cwd, &json!({"path": path, "line": 2})).is_err());
    Ok(())
}

#[test]
fn writes_record_actual_preimage_and_canonical_target() -> io::Result<()> {
    let workspace = Workspace::new()?;
    let cwd = workspace.cwd()?;
    let path = Path::new("parent").join("deeper").join("document.typ");
    let first = write(cwd, &json!({"path": path, "content": "甲\r\nβ\n"}))?;
    let full_path = workspace.0.join(&path).canonicalize()?;
    assert_eq!(Path::new(&first.path), full_path);
    assert!(first.created);
    assert!(first.old_text.is_none());
    assert!(first.unified_diff.is_none());
    assert_eq!(first.new_text.as_deref(), Some("甲\r\nβ\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&full_path, fs::Permissions::from_mode(0o640))?;
    }
    let next = write(cwd, &json!({"path": full_path, "content": ""}))?;
    assert_eq!(next.path, first.path);
    assert!(!next.created);
    assert_eq!(next.old_text.as_deref(), Some("甲\r\nβ\n"));
    assert_eq!(next.new_text.as_deref(), Some(""));
    assert_eq!(fs::read(&full_path)?, b"");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&full_path)?.permissions().mode() & 0o777,
            0o640
        );
    }
    Ok(())
}

#[test]
fn rejects_invalid_paths_before_creating_parents() -> io::Result<()> {
    let workspace = Workspace::new()?;
    let cwd = workspace.cwd()?;
    let outside = Workspace::new()?;
    assert!(
        write(
            cwd,
            &json!({"path": outside.0.join("document.typ"), "content": "outside"})
        )
        .is_err()
    );
    assert!(!outside.0.join("document.typ").exists());
    for path in [
        "",
        ".",
        "first/../outside.typ",
        "first/name\0.typ",
        "first/.",
        "first/",
    ] {
        assert_eq!(
            write(cwd, &json!({"path": path, "content": "text"}))
                .err()
                .map(|error| error.kind()),
            Some(ErrorKind::InvalidInput)
        );
    }
    #[cfg(windows)]
    for path in [
        r"C:relative.typ",
        r"\rooted.typ",
        r"\\.\NUL",
        r"\\?\GLOBALROOT\Device\Null",
        "first/target.typ:stream",
        "first/LPT¹.txt",
        "first/CON .typ",
        "first/target.typ.",
        "first/name?.typ",
        "first/dir /file.typ",
        "first/target.typ ",
    ] {
        assert_eq!(
            write(cwd, &json!({"path": path, "content": "text"}))
                .err()
                .map(|error| error.kind()),
            Some(ErrorKind::InvalidInput),
            "{path}"
        );
    }
    assert!(!workspace.0.join("first").exists());
    Ok(())
}

#[test]
fn rejects_binary_invalid_utf8_and_oversized_contents() -> io::Result<()> {
    let workspace = Workspace::new()?;
    let cwd = workspace.cwd()?;
    for content in [json!(null), json!(10), json!("before\0after")] {
        assert_eq!(
            write(cwd, &json!({"path": "first/file", "content": content}))
                .err()
                .map(|error| error.kind()),
            Some(ErrorKind::InvalidInput)
        );
    }
    assert!(!workspace.0.join("first").exists());
    let path = workspace.0.join("bad");
    for bytes in [b"x\0y".as_slice(), b"x\xffy".as_slice()] {
        fs::write(&path, bytes)?;
        assert_eq!(
            read(cwd, &json!({"path": "bad"})).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            write(cwd, &json!({"path": "bad", "content": "new"}))
                .err()
                .map(|error| error.kind()),
            Some(ErrorKind::InvalidData)
        );
        assert_eq!(fs::read(&path)?, bytes);
    }
    let exact = "é".repeat(MAX_FILE_TEXT_BYTES / "é".len());
    let record = write(cwd, &json!({"path": "limit", "content": exact}))?;
    assert_eq!(record.new_text.as_deref(), Some(exact.as_str()));
    assert_eq!(read(cwd, &json!({"path": "limit"}))?, exact);
    let oversized = format!("{exact}x");
    assert_eq!(
        write(cwd, &json!({"path": "limit", "content": oversized}))
            .err()
            .map(|error| error.kind()),
        Some(ErrorKind::InvalidInput)
    );
    let path = workspace.0.join("limit");
    assert_eq!(fs::metadata(&path)?.len(), MAX_FILE_TEXT_BYTES as u64);
    fs::write(&path, &oversized)?;
    assert_eq!(
        read(cwd, &json!({"path": "limit", "limit": 0}))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        write(cwd, &json!({"path": "limit", "content": "smaller"}))
            .err()
            .map(|error| error.kind()),
        Some(ErrorKind::InvalidData)
    );
    assert_eq!(fs::metadata(&path)?.len(), MAX_FILE_TEXT_BYTES as u64 + 1);
    Ok(())
}

#[test]
fn late_conflict_preserves_destination_and_cleans_staging_file() -> io::Result<()> {
    let workspace = Workspace::new()?;
    let target = Target::resolve(workspace.cwd()?, &json!({"path": "raced"}), true)?;
    let mut temp = Temp::create(&target)?;
    let staging = target.parent.path().join(&temp.name);
    temp.file.write_all(b"staged")?;
    temp.file.sync_all()?;
    fs::write(workspace.0.join("raced"), b"late arrival")?;
    assert!(temp.publish(&target, false).is_err());
    drop(temp);
    assert!(!staging.exists());
    assert_eq!(fs::read(workspace.0.join("raced"))?, b"late arrival");
    assert!(
        write(
            workspace.cwd()?,
            &json!({"path": "raced/child", "content": "impossible"})
        )
        .is_err()
    );
    assert!(
        write(
            workspace.cwd()?,
            &json!({"path": ".", "content": "impossible"})
        )
        .is_err()
    );
    Ok(())
}

#[test]
#[cfg(windows)]
fn open_target_pins_its_parent_against_rename() -> io::Result<()> {
    let workspace = Workspace::new()?;
    let parent = workspace.0.join("parent");
    let moved = workspace.0.join("moved");
    fs::create_dir(&parent)?;
    let target = Target::resolve(workspace.cwd()?, &json!({"path": "parent/file"}), false)?;
    assert!(fs::rename(&parent, &moved).is_err());
    drop(target);
    fs::rename(parent, moved)?;
    Ok(())
}

#[test]
#[cfg(unix)]
fn rejects_a_parent_that_moved_and_a_nonregular_leaf() -> io::Result<()> {
    use std::os::unix::net::UnixListener;
    let workspace = Workspace::new()?;
    let parent = workspace.0.join("parent");
    let moved = workspace.0.join("moved");
    fs::create_dir(&parent)?;
    let target = Target::resolve(workspace.cwd()?, &json!({"path": "parent/file"}), false)?;
    fs::rename(&parent, &moved)?;
    fs::create_dir(&parent)?;
    assert_eq!(
        target.parent.check_current().unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    let _listener = UnixListener::bind(workspace.0.join("socket"))?;
    assert!(read(workspace.cwd()?, &json!({"path": "socket"})).is_err());
    assert!(
        write(
            workspace.cwd()?,
            &json!({"path": "socket", "content": "new"})
        )
        .is_err()
    );
    assert!(UnixListener::bind(workspace.0.join("socket")).is_err());
    Ok(())
}

#[test]
#[cfg(unix)]
fn rejects_leaf_and_parent_symlinks_including_dangling_links() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let workspace = Workspace::new()?;
    let outside = Workspace::new()?;
    let file = outside.0.join("text.typ");
    fs::write(&file, "outside")?;
    symlink(&file, workspace.0.join("file-link"))?;
    symlink(&outside.0, workspace.0.join("dir-link"))?;
    symlink(outside.0.join("missing"), workspace.0.join("dangling"))?;
    for path in [
        "file-link",
        "dir-link/text.typ",
        "dir-link/nested/new.typ",
        "dangling",
        "dangling/new.typ",
    ] {
        assert!(
            read(workspace.cwd()?, &json!({"path": path})).is_err(),
            "{path}"
        );
        assert!(
            write(workspace.cwd()?, &json!({"path": path, "content": "new"})).is_err(),
            "{path}"
        );
    }
    assert_eq!(fs::read_to_string(&file)?, "outside");
    assert!(!outside.0.join("nested").exists());
    assert!(!outside.0.join("missing").exists());
    Ok(())
}
