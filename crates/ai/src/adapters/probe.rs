//! Discovery never executes a candidate. Only an explicit probe runs a
//! trusted local program, with fixed arguments and no conversation data.

use super::process::{self, platform};
use crate::{DetectedInstallation, HarnessAdapter, HarnessProfile, ProbeReport};
use std::{
    env,
    io::{self, Read},
    path::{self, Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const PROBE_BUDGET: Duration = Duration::from_secs(2);
const CAPTURE_LIMIT: usize = 8192;

pub(super) fn executable(path: &Path) -> bool {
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

pub(super) fn unavailable(message: &'static str) -> ProbeReport {
    ProbeReport {
        available: false,
        resolved_path: None,
        version: None,
        message: message.into(),
    }
}

pub(super) fn disabled() -> ProbeReport {
    unavailable("助手已禁用，已跳过探测，未启动程序。")
}

#[derive(Clone, Copy)]
pub(super) enum Check {
    Version,
    VersionOrHelp,
}

pub(super) fn harness_home(var: &str, fallback: &str) -> Option<PathBuf> {
    env::var_os(var)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| under(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, fallback))
}

pub(super) fn resolve_executable(
    adapter: &dyn HarnessAdapter,
    profile: &HarnessProfile,
) -> Option<PathBuf> {
    if !profile.enabled {
        return None;
    }
    let path = profile
        .executable_path
        .clone()
        .or_else(|| adapter.detect().map(|d| d.executable_path))?;
    path::absolute(path).ok().filter(|p| executable(p))
}

/// Catalogs use stdout only. Drain diagnostics without retaining their contents.
/// Reject oversized or truncated structured data instead of parsing a prefix.
pub(super) fn catalog_stdout(
    adapter: &dyn HarnessAdapter,
    profile: &HarnessProfile,
    args: &[&str],
) -> Option<String> {
    const LIMIT: usize = 16 * 1024 * 1024;
    let mut command = Command::new(resolve_executable(adapter, profile)?);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &profile.working_dir {
        command.current_dir(cwd);
    }
    let (out, _) = collect(
        &mut command,
        Instant::now() + Duration::from_secs(8),
        LIMIT + 1,
        0,
    )
    .ok()?;
    if out.len() > LIMIT {
        return None;
    }
    String::from_utf8(out).ok()
}

pub(super) fn check(
    adapter: &dyn HarnessAdapter,
    profile: &HarnessProfile,
    check: Check,
) -> ProbeReport {
    // Built-ins can also be invoked directly through HarnessAdapter::probe.
    if !profile.enabled {
        return disabled();
    }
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
#[cfg(test)]
pub(super) fn probe_binary(path: &Path, args: &[&str], timeout: Duration) -> ProbeReport {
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
    let deadline = Instant::now() + timeout;
    let mut result = execute(&path, cwd, args, deadline);
    let retry = matches!(check, Check::VersionOrHelp)
        && matches!(&result, Err(Failure::Exit(status)) if status.code().is_some());
    if retry {
        result = execute(&path, cwd, &["--help"], deadline);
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
            available: false,
            version: None,
            message: match failure {
                Failure::Timeout => "探测超时，已终止探测。".into(),
                Failure::Io(io::ErrorKind::PermissionDenied) => "没有启动助手的权限。".into(),
                Failure::Io(_) => "无法启动程序或读取探测结果。".into(),
                Failure::Exit(status) => match status.code() {
                    Some(code) => format!("程序探测失败（退出码 {code}）。"),
                    None => "探测进程异常终止。".into(),
                },
            },
        },
    }
}

#[derive(Debug)]
enum Failure {
    Timeout,
    Exit(ExitStatus),
    Io(io::ErrorKind),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::TimedOut {
            Self::Timeout
        } else {
            Self::Io(error.kind())
        }
    }
}

fn remaining(deadline: Instant) -> Result<Duration, Failure> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(Failure::Timeout)
    } else {
        Ok(left)
    }
}

fn execute(
    path: &Path,
    cwd: Option<&Path>,
    args: &[&str],
    deadline: Instant,
) -> Result<Option<String>, Failure> {
    let mut command = Command::new(path);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    run_command(&mut command, deadline)
}

fn run_command(command: &mut Command, deadline: Instant) -> Result<Option<String>, Failure> {
    let (out, err) = collect(command, deadline, CAPTURE_LIMIT, CAPTURE_LIMIT)?;
    Ok(version(&out).or_else(|| version(&err)))
}

fn collect(
    command: &mut Command,
    deadline: Instant,
    out_limit: usize,
    err_limit: usize,
) -> Result<(Vec<u8>, Vec<u8>), Failure> {
    remaining(deadline)?;
    let mut process = process::spawn(command, deadline)?;
    let mut out = Capture::new(process.child.stdout.take(), out_limit)?;
    let mut err = Capture::new(process.child.stderr.take(), err_limit)?;
    // One bounded read per pipe per iteration. Even an endless stream on
    // stdout cannot starve stderr, the child status check or the deadline.
    let mut buf = [0; CAPTURE_LIMIT];
    loop {
        remaining(deadline)?;
        if let Some(status) = process.child.try_wait()? {
            if !status.success() {
                return Err(Failure::Exit(status));
            }
            break;
        }
        let stdout_ready = out.pump(&mut buf)?;
        let stderr_ready = err.pump(&mut buf)?;
        if !stdout_ready && !stderr_ready {
            thread::sleep(remaining(deadline)?.min(Duration::from_millis(5)));
        }
    }
    drop(process);
    // All launcher output is already buffered. Don't wait for EOF: even a
    // process outside the group holding a duplicate cannot block this probe.
    let out = out.finish(&mut buf, deadline)?;
    let err = err.finish(&mut buf, deadline)?;
    remaining(deadline)?;
    Ok((out, err))
}

struct Capture<R> {
    reader: R,
    prefix: Vec<u8>,
    limit: usize,
}

impl<R: Read + platform::Pipe> Capture<R> {
    fn new(reader: Option<R>, limit: usize) -> io::Result<Self> {
        Ok(Self {
            reader: reader.ok_or(io::ErrorKind::BrokenPipe)?,
            prefix: Vec::new(),
            limit,
        })
    }

    fn pump(&mut self, buf: &mut [u8]) -> io::Result<bool> {
        let n = platform::read_ready(&mut self.reader, buf)?;
        self.prefix
            .extend_from_slice(&buf[..n.min(self.limit - self.prefix.len())]);
        Ok(n != 0)
    }

    fn finish(mut self, buf: &mut [u8], deadline: Instant) -> Result<Vec<u8>, Failure> {
        while self.prefix.len() < self.limit && self.pump(buf)? {
            remaining(deadline)?;
        }
        Ok(self.prefix)
    }
}

// Some CLIs report their version on stderr even on success. Extract only
// a short program label and a dotted numeric version, never a diagnostic line.
fn version(bytes: &[u8]) -> Option<String> {
    let line = first_line(bytes)?;
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    let numeric = |s: &str| {
        let s = s.strip_prefix('v').unwrap_or(s);
        s.contains('.')
            && s.split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    if numeric(first) {
        return Some(first.to_owned());
    }
    let (name, number, separator) = match first.rsplit_once('-') {
        Some((name, number)) if numeric(number) => (name, number, "-"),
        _ => (first, tokens.next()?, " "),
    };
    (name.len() <= 32
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
        && numeric(number))
    .then(|| format!("{name}{separator}{number}"))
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
mod tests;
