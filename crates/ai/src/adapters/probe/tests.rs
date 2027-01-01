use super::*;
use crate::adapters::tests::TempDir;
use std::fs::{self, File};

const ROLE: &str = "TYPEDITOR_PROBE_TEST_ROLE";

fn fixture(role: &str) -> io::Result<Command> {
    let mut cmd = Command::new(env::current_exe()?);
    cmd.args([
        "--exact",
        "adapters::probe::tests::inherited_pipes_are_released_with_the_tree",
        "--nocapture",
    ])
    .env(ROLE, role);
    Ok(cmd)
}

// The same test executable plays all three roles, without depending on
// shell-specific backgrounding rules, installed tools or network access.
#[test]
fn inherited_pipes_are_released_with_the_tree() -> io::Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("holder") => {
            let lock = File::create("lease")?;
            lock.lock()?;
            fs::write("ready", [])?;
            thread::sleep(Duration::from_secs(15));
            return Ok(());
        }
        Ok(mode @ ("success" | "failure" | "timeout" | "sleeping")) => {
            let mut cmd = fixture("holder")?;
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            // Deliberately leave both output streams inherited and the
            // holder alive when the launcher exits.
            let mut holder = cmd.spawn()?;
            while !Path::new("ready").try_exists()? {
                assert!(holder.try_wait()?.is_none());
                thread::sleep(Duration::from_millis(5));
            }
            if mode == "sleeping" {
                thread::sleep(Duration::from_secs(15));
            }
            if mode == "timeout" {
                // Neither continuous output nor a full prefix may reset the
                // deadline. Leave the other modes as immediate exits.
                use io::Write;
                let data = [b'x'; CAPTURE_LIMIT];
                let until = Instant::now() + Duration::from_secs(15);
                while Instant::now() < until {
                    io::stdout().write_all(&data)?;
                    io::stderr().write_all(&data)?;
                    thread::sleep(Duration::from_millis(5));
                }
            }
            std::process::exit(if mode == "failure" { 9 } else { 0 });
        }
        _ => {}
    }

    for mode in ["success", "failure", "timeout"] {
        let dir = TempDir::new()?;
        let mut launcher = fixture(mode)?;
        launcher
            .current_dir(&dir.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let start = Instant::now();
        let deadline = start + PROBE_BUDGET;
        let result = run_command(&mut launcher, deadline);
        assert!(dir.0.join("ready").try_exists()?, "{mode}: {result:?}");
        match mode {
            "success" => assert!(result.is_ok(), "{result:?}"),
            "failure" => {
                assert!(matches!(result, Err(Failure::Exit(s)) if s.code() == Some(9)))
            }
            _ => assert!(matches!(result, Err(Failure::Timeout))),
        }
        if mode != "timeout" {
            assert!(
                Instant::now() < deadline,
                "{mode} waited for inherited pipes"
            );
        }
        // A returned probe alone would not prove cleanup. A live holder
        // owns this exclusive lock until the OS actually tears it down.
        let lease = File::options()
            .read(true)
            .write(true)
            .open(dir.0.join("lease"))?;
        while let Err(err) = lease.try_lock() {
            assert!(
                Instant::now() < deadline + Duration::from_secs(1),
                "{mode}: {err}"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert!(start.elapsed() < PROBE_BUDGET + Duration::from_secs(1));
    }
    Ok(())
}

#[test]
fn spawn_failure_returns_an_io_error() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut missing = Command::new(dir.0.join("missing-probe"));
    let result = run_command(&mut missing, Instant::now() + PROBE_BUDGET);
    assert!(matches!(result, Err(Failure::Io(io::ErrorKind::NotFound))));
    Ok(())
}

#[test]
fn probe_reports_validation_and_deadline_codes() -> io::Result<()> {
    let dir = TempDir::new()?;
    let exe = env::current_exe()?;
    let missing = dir.0.join("missing");
    for (path, cwd, code) in [
        (Path::new(""), None, ProbeCode::EmptyPath),
        (dir.0.as_path(), None, ProbeCode::PathIsDirectory),
        (missing.as_path(), None, ProbeCode::NotExecutable),
        (
            exe.as_path(),
            Some(missing.as_path()),
            ProbeCode::InvalidWorkingDirectory,
        ),
    ] {
        let report = run(path, cwd, &["--version"], Duration::ZERO, Check::Version);
        assert_eq!(report, unavailable(code));
    }
    assert_eq!(
        probe_binary(&exe, &["--version"], Duration::ZERO),
        ProbeReport {
            available: false,
            resolved_path: Some(exe),
            version: None,
            code: ProbeCode::Timeout,
        }
    );
    Ok(())
}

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
    use io::Write;
    let (reader, mut writer) = io::pipe()?;
    let mut capture = Capture::new(Some(reader), CAPTURE_LIMIT)?;
    let mut buf = [0; 256];
    for n in 0..64 {
        writer.write_all(&[n; 256])?;
        assert!(capture.pump(&mut buf)?);
    }
    assert_eq!(capture.prefix.len(), CAPTURE_LIMIT);
    assert_eq!(capture.prefix[CAPTURE_LIMIT - 1], 31);
    assert!(!capture.pump(&mut buf)?);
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
        detected.map(|d| (d.executable_path, d.version, d.source)),
        Some((exe, None, InstallationSource::CommonLocation))
    );
    Ok(())
}
