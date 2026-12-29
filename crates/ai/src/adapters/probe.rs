//! Discovery never executes a candidate. Only an explicit probe runs a
//! trusted local program, with fixed arguments and no conversation data.

use crate::{DetectedInstallation, HarnessAdapter, HarnessProfile, ProbeReport};
use std::{
    env,
    io::{self, Read},
    path::{self, Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const PROBE_BUDGET: Duration = Duration::from_secs(2);
const CAPTURE_LIMIT: usize = 8192;

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

/// Search only absolute PATH entries. Empty and relative entries can otherwise
/// silently select a program from the document's working directory.
pub fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    search(env::split_paths(&path), names)
}

fn search(dirs: impl Iterator<Item = PathBuf>, names: &[&str]) -> Option<PathBuf> {
    for dir in dirs.filter(|dir| dir.is_absolute()) {
        for name in names {
            let bare = Path::new(name);
            if bare.file_name() != Some(bare.as_os_str()) {
                continue;
            }
            let base = dir.join(bare);
            #[cfg(windows)]
            if bare.extension().is_none() {
                // npm installs an extensionless shell script beside the CMD shim.
                for ext in ["exe", "cmd", "bat"] {
                    let candidate = base.with_extension(ext);
                    if executable(&candidate) {
                        return Some(candidate);
                    }
                }
                continue;
            }
            if executable(&base) {
                return Some(base);
            }
        }
    }
    None
}

pub(super) fn under(var: &str, relative: &str) -> Option<PathBuf> {
    let root = PathBuf::from(env::var_os(var)?);
    root.is_absolute().then(|| root.join(relative))
}

pub(super) fn detect(
    names: &[&str],
    candidates: impl IntoIterator<Item = Option<PathBuf>>,
) -> Option<DetectedInstallation> {
    let (executable_path, source) = match find_on_path(names) {
        Some(path) => (path, "PATH"),
        None => (
            candidates.into_iter().flatten().find(|p| executable(p))?,
            "常用安装路径",
        ),
    };
    Some(DetectedInstallation {
        executable_path,
        version: None,
        source: source.into(),
    })
}

pub(super) fn unavailable(message: &str) -> ProbeReport {
    ProbeReport {
        available: false,
        resolved_path: None,
        version: None,
        message: message.into(),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Check {
    Version,
    VersionOrHelp,
}

pub(super) fn check(
    adapter: &dyn HarnessAdapter,
    profile: &HarnessProfile,
    check: Check,
) -> ProbeReport {
    let Some(path) = profile
        .executable_path
        .clone()
        .or_else(|| adapter.detect().map(|i| i.executable_path))
    else {
        return unavailable("未找到助手程序，请指定可执行文件。");
    };
    // Never run extra_args during discovery: some start a session or send text.
    run(
        &path,
        profile.working_dir.as_deref(),
        &["--version"],
        PROBE_BUDGET,
        check,
    )
}

/// Execute a fixed probe command. Success describes this exit status only,
/// not authentication, model access or a working agent session.
pub fn probe_binary(path: &Path, args: &[&str], timeout: Duration) -> ProbeReport {
    run(path, None, args, timeout, Check::Version)
}

fn run(
    path: &Path,
    cwd: Option<&Path>,
    args: &[&str],
    timeout: Duration,
    check: Check,
) -> ProbeReport {
    if path.as_os_str().is_empty() {
        return unavailable("程序路径为空，请选择可执行文件。");
    }
    if path.is_dir() {
        return unavailable("程序路径指向目录，请选择可执行文件。");
    }
    if !executable(path) {
        return unavailable("找不到可执行文件，或没有执行权限。");
    }
    if cwd.is_some_and(|dir| !dir.is_dir()) {
        return unavailable("工作目录不存在或不是目录。");
    }
    // Resolve before changing directory so a configured relative path cannot
    // be reinterpreted by the OS as a PATH lookup in the child.
    let Ok(path) = path::absolute(path) else {
        return unavailable("无法解析程序路径。");
    };
    let start = Instant::now();
    let budget = || timeout.saturating_sub(start.elapsed());
    let mut result = execute(&path, cwd, args, budget());
    let retry = matches!(check, Check::VersionOrHelp)
        && matches!(&result, Err(Failure::Exit(status)) if status.code().is_some());
    if retry {
        result = execute(&path, cwd, &["--help"], budget());
    }
    match result {
        Ok(output) => ProbeReport {
            available: true,
            resolved_path: Some(path),
            version: if retry { None } else { output },
            message: if retry {
                "帮助命令执行成功，版本未知。"
            } else {
                "程序探测成功。"
            }
            .into(),
        },
        Err(failure) => ProbeReport {
            resolved_path: Some(path),
            ..unavailable(&match failure {
                Failure::Timeout => "探测超时，已停止等待。".into(),
                Failure::Io(kind) => format!("无法启动程序或读取探测结果（{kind}）。"),
                Failure::Exit(status) => format!("程序探测失败（{status}）。"),
            })
        },
    }
}

enum Failure {
    Timeout,
    Exit(ExitStatus),
    Io(io::ErrorKind),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

fn execute(
    path: &Path,
    cwd: Option<&Path>,
    args: &[&str],
    timeout: Duration,
) -> Result<Option<String>, Failure> {
    if timeout.is_zero() {
        return Err(Failure::Timeout);
    }
    let start = Instant::now();
    let remaining = || timeout.saturating_sub(start.elapsed());
    let mut command = Command::new(path);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn()?;
    let result = wait_for_probe(&mut child, remaining);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn wait_for_probe(
    child: &mut Child,
    remaining: impl Fn() -> Duration,
) -> Result<Option<String>, Failure> {
    let stdout = drain(child.stdout.take())?;
    let stderr = drain(child.stderr.take())?;
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(Failure::Exit(status));
            }
            break;
        }
        let left = remaining();
        if left.is_zero() {
            return Err(Failure::Timeout);
        }
        thread::sleep(left.min(Duration::from_millis(5)));
    }
    // A launcher may leave a descendant holding a pipe. Never join a reader
    // unconditionally, even after the direct child has exited.
    let read = |rx: Receiver<io::Result<Vec<u8>>>| -> Result<Vec<u8>, Failure> {
        Ok(rx
            .recv_timeout(remaining())
            .map_err(|_| Failure::Timeout)??)
    };
    let out = read(stdout)?;
    let err = read(stderr)?;
    Ok(first_line(&out).or_else(|| first_line(&err)))
}

// Drain both pipes concurrently even after the bounded prefix fills, so a
// verbose CLI cannot deadlock on a full stdout or stderr pipe.
fn drain(reader: Option<impl Read + Send + 'static>) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
    let mut reader = reader.ok_or(io::ErrorKind::BrokenPipe)?;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("harness-output".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = reader
                .by_ref()
                .take(CAPTURE_LIMIT as u64)
                .read_to_end(&mut bytes)
                .and_then(|_| io::copy(&mut reader, &mut io::sink()))
                .map(|_| bytes);
            let _ = tx.send(result);
        })?;
    Ok(rx)
}

fn first_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut chars = text.chars().peekable();
    let mut line = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' | '\r' if !line.trim().is_empty() => break,
            '\x1b' => match chars.next() {
                Some('[') => {
                    chars.find(|c| ('@'..='~').contains(c));
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => line.push(' '),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}' => {}
            c if !c.is_control() => line.push(c),
            _ => {}
        }
    }
    let line = line.trim();
    (!line.is_empty()).then(|| line.chars().take(120).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_one_printable_bounded_unicode_line() {
        assert_eq!(
            first_line(b" \r\n\x1b[32mtool 1.0\x1b[0m\x00 \nmore").as_deref(),
            Some("tool 1.0")
        );
        assert_eq!(
            first_line("\x1b]0;window title\x07\u{202e}版本 2".as_bytes()).as_deref(),
            Some("版本 2")
        );
        assert_eq!(
            first_line("汉".repeat(150).as_bytes()),
            Some("汉".repeat(120))
        );
        assert_eq!(first_line(b"\x00 \n\r\t"), None);
    }

    #[test]
    fn excessive_output_is_drained_but_not_retained() -> io::Result<()> {
        let rx = drain(Some(io::repeat(b'x').take(1024 * 1024)))?;
        let bytes = rx.recv_timeout(PROBE_BUDGET).map_err(io::Error::other)??;
        assert_eq!(bytes.len(), CAPTURE_LIMIT);
        Ok(())
    }

    #[test]
    fn search_ignores_relative_directories_and_path_components() -> io::Result<()> {
        let cwd = env::current_dir()?;
        assert!(search([PathBuf::new(), ".".into()].into_iter(), &["rustc"]).is_none());
        assert!(search([cwd].into_iter(), &[".", "..", "../bin/tool"]).is_none());
        assert!(find_on_path(&[]).is_none());
        Ok(())
    }

    #[test]
    fn a_nonexistent_path_uses_the_first_installed_fallback() -> io::Result<()> {
        let exe = env::current_exe()?;
        let detected = detect(&[], [None, Some(env::current_dir()?), Some(exe.clone())]);
        assert_eq!(
            detected.map(|d| (d.executable_path, d.version)),
            Some((exe, None))
        );
        Ok(())
    }
}
