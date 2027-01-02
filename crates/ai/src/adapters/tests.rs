use super::*;
use crate::{
    AiError, ApprovalAction, ApprovalMode, ApprovalTitle, ChatContextItem, ChoiceLabel, ConfigName,
    DetectedInstallation, FileEditRecord, HarnessCapabilities, HistorySegment, HistoryTurn,
    PlanStep, PlanStepStatus, ProbeCode, ProtocolKind, ToolKind, ToolLocation,
};
use std::{
    env, fs, io,
    path::PathBuf,
    time::{Duration, Instant},
};

mod file_edits;
mod file_system;
mod history;
mod multimodal;
mod permissions;
mod session_status;

fn ask(mut profile: HarnessProfile) -> HarnessProfile {
    profile.approval_mode = ApprovalMode::Ask;
    profile
}

pub(super) struct TempDir(pub(super) PathBuf);

impl TempDir {
    pub(super) fn new() -> io::Result<Self> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "typeditor-probe-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = env::temp_dir().join(name);
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TestAdapter;

impl HarnessAdapter for TestAdapter {
    fn id(&self) -> &'static str {
        "test-adapter"
    }
    fn display_name(&self) -> &'static str {
        "测试助手"
    }
    fn icon_id(&self) -> &'static str {
        "test-icon"
    }
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Cli
    }
    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![self.protocol()],
            supports_acp: false,
            supports_thinking_effort: false,
            supported_efforts: vec![],
            supports_model_selection: false,
            supports_fast_mode: false,
        }
    }
    fn default_profile(&self) -> HarnessProfile {
        profile_for(self, true)
    }
    fn detect(&self) -> Option<DetectedInstallation> {
        None
    }
    fn open_session(&self, _: &HarnessProfile, _: PathBuf) -> Result<LiveSession, AiError> {
        Err(AiError::Disconnected)
    }
    fn probe(&self, _: &HarnessProfile) -> ProbeReport {
        probe::unavailable(ProbeCode::Io)
    }
}

#[test]
fn registration_dispatches_by_adapter_id_and_preserves_order() {
    let mut registry = HarnessRegistry::new();
    assert!(registry.adapters().is_empty());
    registry.register(Arc::new(TestAdapter));
    registry.register(Arc::new(CustomHarness));
    registry.register(Arc::new(TestAdapter));
    assert_eq!(registry.adapters().len(), 2);
    assert_eq!(
        registry.get("test-adapter").map(|a| a.protocol()),
        Some(ProtocolKind::Cli)
    );
    let mut profile = TestAdapter.default_profile();
    assert_eq!(registry.default_profiles(), [profile.clone()]);
    profile.id = "another-instance".into();
    assert_eq!(registry.probe_profile(&profile).code, ProbeCode::Io);
    assert!(matches!(
        registry.open_session(&profile, PathBuf::new()),
        Err(AiError::Disconnected)
    ));
    profile.enabled = false;
    assert_eq!(
        registry.probe_profile(&profile),
        probe::unavailable(ProbeCode::Disabled)
    );
    profile.enabled = true;
    profile.adapter_id = "missing".into();
    let report = registry.probe_profile(&profile);
    assert!(!report.available);
    assert_eq!(report.code, ProbeCode::UnknownAdapter);
    assert!(matches!(
        registry.open_session(&profile, PathBuf::new()),
        Err(AiError::UnknownAdapter)
    ));
}

#[test]
fn disabled_profile_never_invokes_configured_executable() -> io::Result<()> {
    let temp = TempDir::new()?;
    #[cfg(windows)]
    let (name, script) = (
        "probe.cmd",
        "@echo off\r\necho invoked>>marker\r\necho version-1\r\n",
    );
    #[cfg(unix)]
    let (name, script) = (
        "probe",
        "#!/bin/sh\necho invoked >> marker\necho version-1\n",
    );
    let program = temp.0.join(name);
    let marker = temp.0.join("marker");
    fs::write(&program, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
    }
    let registry = HarnessRegistry::with_builtins();
    let mut profile = registry.new_custom_profile("local".into(), "本地助手".into());
    profile.executable_path = Some(program);
    profile.working_dir = Some(temp.0.clone());
    profile.enabled = false;
    let report = registry.probe_profile(&profile);
    assert!(!report.available && report.resolved_path.is_none() && report.version.is_none());
    assert_eq!(report.code, ProbeCode::Disabled);
    assert_eq!(CustomHarness.probe(&profile), report);
    assert!(matches!(
        registry.open_session(&profile, temp.0.clone()),
        Err(AiError::Disabled)
    ));
    assert!(matches!(
        CustomHarness.open_session(&profile, temp.0.clone()),
        Err(AiError::Disabled)
    ));
    assert!(!marker.try_exists()?);

    // Positive control: the same script, path and workdir must really run.
    profile.enabled = true;
    let report = registry.probe_profile(&profile);
    assert!(report.available, "{report:?}");
    assert_eq!(report.code, ProbeCode::Available);
    assert_eq!(fs::read_to_string(&marker)?.trim(), "invoked");
    Ok(())
}

#[test]
fn reconcile_preserves_saved_values_and_custom_crud_across_reloads() {
    let registry = HarnessRegistry::with_builtins();
    let mut custom = registry.new_custom_profile("user-1".into(), "我的助手".into());
    assert!(!custom.builtin);
    assert_eq!(custom.adapter_id, "custom");
    custom.executable_path = Some("Tools With Spaces/程序".into());
    custom.working_dir = Some("my book".into());
    custom.extra_args = vec!["--label".into(), "first draft".into()];
    custom.protocol = ProtocolKind::Acp;
    custom.default_model = "special".into();
    custom.effort = ThinkingEffort::Low;
    custom.fast_mode = true;
    let mut codex = CodexHarness.default_profile();
    codex.executable_path.clone_from(&custom.executable_path);
    codex.working_dir.clone_from(&custom.working_dir);
    codex.default_model = "local".into();
    codex.effort = ThinkingEffort::XHigh;
    codex.fast_mode = true;
    codex.enabled = false;
    let mut rows = registry.reconcile_profiles(vec![
        codex.clone(),
        custom.clone(),
        CodexHarness.default_profile(),
        custom.clone(),
    ]);
    assert_eq!(
        rows,
        [
            codex.clone(),
            custom,
            DshHarness.default_profile(),
            AgyHarness.default_profile()
        ]
    );
    rows[1].display_name = "改名".into();
    rows.push(registry.new_custom_profile("user-2".into(), "另一配置".into()));
    assert_eq!(registry.reconcile_profiles(rows.clone()), rows);
    rows.remove(1);
    rows.remove(0);
    assert_eq!(
        registry.reconcile_profiles(rows),
        [
            DshHarness.default_profile(),
            AgyHarness.default_profile(),
            registry.new_custom_profile("user-2".into(), "另一配置".into()),
            CodexHarness.default_profile()
        ]
    );
}

#[test]
fn conflicting_id_cannot_replace_a_builtin_adapter() {
    let registry = HarnessRegistry::with_builtins();
    let conflict = registry.new_custom_profile("codex".into(), "错误配置".into());
    let blank = registry.new_custom_profile(" ".into(), "无效".into());
    assert_eq!(
        registry.reconcile_profiles(vec![conflict, blank]),
        registry.default_profiles()
    );
}

#[test]
fn invalid_explicit_paths_never_fall_back_to_path() -> std::io::Result<()> {
    let registry = HarnessRegistry::with_builtins();
    let dir = env::current_dir()?;
    for adapter in registry.adapters() {
        let mut profile = adapter.default_profile();
        for (path, code) in [
            (PathBuf::new(), ProbeCode::EmptyPath),
            (dir.clone(), ProbeCode::PathIsDirectory),
            (
                dir.join("missing-harness-9999.exe"),
                ProbeCode::NotExecutable,
            ),
        ] {
            profile.executable_path = Some(path);
            let report = registry.probe_profile(&profile);
            assert!(!report.available);
            assert!(report.version.is_none());
            assert_eq!(report.code, code);
        }
    }
    let report = registry.probe_profile(&CustomHarness.default_profile());
    assert!(!report.available);
    assert_eq!(report.code, ProbeCode::ExecutableNotFound);
    Ok(())
}

#[test]
fn real_version_probe_validates_workdir_and_ignores_session_args() -> std::io::Result<()> {
    let registry = HarnessRegistry::with_builtins();
    let rustc = probe::find_on_path(&["rustc"]).ok_or(std::io::ErrorKind::NotFound)?;
    let mut profile = registry.new_custom_profile("local".into(), "编译器".into());
    profile.executable_path = Some(rustc.clone());
    profile.extra_args = vec!["--this-private-argument-must-not-run".into()];
    profile.working_dir = Some(rustc.clone());
    let report = registry.probe_profile(&profile);
    assert!(!report.available);
    assert_eq!(report.code, ProbeCode::InvalidWorkingDirectory);
    assert!(matches!(
        registry.open_session(&profile, env::current_dir()?),
        Err(AiError::InvalidWorkingDirectory)
    ));
    profile.working_dir = Some(env::current_dir()?);
    let report = registry.probe_profile(&profile);
    assert!(report.available, "{report:?}");
    assert_eq!(report.code, ProbeCode::Available);
    assert_eq!(report.resolved_path.as_ref(), Some(&rustc));
    assert!(report.version.is_some_and(|v| v.starts_with("rustc ")));
    Ok(())
}

#[test]
fn dsh_help_fallback_is_not_reported_as_a_version() -> std::io::Result<()> {
    // libtest accepts --help but rejects --version. No user CLI or account needed.
    let mut profile = DshHarness.default_profile();
    profile.executable_path = Some(env::current_exe()?);
    let version_only = CodexHarness.probe(&profile);
    assert!(!version_only.available);
    assert!(matches!(version_only.code, ProbeCode::Exit(Some(_))));
    let report = DshHarness.probe(&profile);
    assert!(report.available, "{report:?}");
    assert!(report.version.is_none());
    assert_eq!(report.code, ProbeCode::HelpAvailable);
    Ok(())
}

#[test]
fn zero_timeout_never_starts_a_probe() -> std::io::Result<()> {
    let report = probe::probe_binary(&env::current_exe()?, &["--help"], Duration::ZERO);
    assert!(!report.available);
    assert_eq!(report.code, ProbeCode::Timeout);
    Ok(())
}

#[test]
fn sleeping_process_is_terminated_on_deadline() -> std::io::Result<()> {
    #[cfg(windows)]
    let (path, args) = (
        probe::find_on_path(&["powershell"]).ok_or(std::io::ErrorKind::NotFound)?,
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 10",
        ][..],
    );
    #[cfg(unix)]
    let (path, args) = (PathBuf::from("/bin/sleep"), &["10"][..]);
    let start = Instant::now();
    let report = probe::probe_binary(&path, args, Duration::from_millis(150));
    assert!(!report.available);
    assert_eq!(report.code, ProbeCode::Timeout);
    assert!(start.elapsed() < Duration::from_secs(4));
    Ok(())
}

#[test]
fn stderr_can_report_a_version_but_nonzero_exit_never_succeeds() -> std::io::Result<()> {
    #[cfg(windows)]
    let (shell, prefix, success, failure) = (
        probe::find_on_path(&["cmd"]).ok_or(std::io::ErrorKind::NotFound)?,
        &["/D", "/C"][..],
        "echo tool-2.1 1>&2",
        "echo private-error & exit /b 9",
    );
    #[cfg(unix)]
    let (shell, prefix, success, failure) = (
        PathBuf::from("/bin/sh"),
        &["-c"][..],
        "echo tool-2.1 >&2",
        "echo private-error; exit 9",
    );
    let check = |command: &str| {
        let mut args = prefix.to_vec();
        args.push(command);
        probe::probe_binary(&shell, &args, Duration::from_secs(2))
    };
    let version = check(success);
    assert!(version.available, "{version:?}");
    assert_eq!(version.code, ProbeCode::Available);
    assert_eq!(version.version.as_deref(), Some("tool-2.1"));
    let error = check(failure);
    assert!(!error.available);
    assert_eq!(error.version, None);
    assert_eq!(error.code, ProbeCode::Exit(Some(9)));
    assert!(!format!("{error:?}").contains("private-error"));
    Ok(())
}

fn write_executable(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn script(dir: &TempDir, body: &str) -> io::Result<HarnessProfile> {
    #[cfg(windows)]
    let (name, code) = (
        "launch.cmd",
        format!("@echo off\r\n{}\r\n", body.replace('\n', "\r\n")),
    );
    #[cfg(unix)]
    let (name, code) = ("launch", format!("#!/bin/sh\n{body}\n"));
    let program = dir.0.join(name);
    write_executable(&program, code.as_bytes())?;
    let mut profile = CustomHarness.default_profile();
    profile.executable_path = Some(program);
    Ok(profile)
}

use crate::{ConfigCategory, QuoteAnchor, QuoteRole, SessionCommand as C, SessionEvent as E};
use serde_json::{Value, json};

fn open(profile: &HarnessProfile, dir: &TempDir) -> io::Result<LiveSession> {
    HarnessRegistry::with_builtins()
        .open_session(profile, dir.0.clone())
        .map_err(io::Error::other)
}
fn send(s: &LiveSession, command: C) -> io::Result<()> {
    s.send(command).map_err(io::Error::other)
}
fn next(s: &LiveSession) -> io::Result<E> {
    events(s)
        .recv_timeout(Duration::from_secs(5))
        .map_err(io::Error::other)
}
fn events(s: &LiveSession) -> &crossbeam_channel::Receiver<E> {
    s.events.as_ref().expect("session retains its receiver")
}
fn prompt(text: &str) -> C {
    C::SendPrompt {
        prompt: text.into(),
        images: vec![],
        prior_context: None,
        contexts: vec![ChatContextItem {
            label: "selection".into(),
            path: Some("doc.typ".into()),
            line_range: Some((2, 5)),
            content: "甲\r\n乙".into(),
        }],
        quotes: vec![QuoteAnchor {
            turn_index: 3,
            role: QuoteRole::Diff,
            excerpt: "quote".into(),
            comment: Some("review".into()),
        }],
    }
}
fn set(id: &str, value: &str) -> C {
    C::SetConfigOption {
        option_id: id.into(),
        value: value.into(),
    }
}
fn assert_prompt(s: &Value) {
    let text = s.as_str().expect("prompt");
    assert!(
        text.ends_with(
            "\n\n**Context** selection · doc.typ:L2-5\n甲\r\n乙\n\n**Quote** · Diff · #3\nquote\n**Comment** review"
        ),
        "{text:?}"
    );
    assert_eq!(text.matches(has_cjk).collect::<String>(), "甲乙");
}

fn has_cjk(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{303f}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
}

#[test]
fn native_profiles_only_offer_persistent_protocols() {
    let registry = HarnessRegistry::with_builtins();
    for (id, protocol) in [
        ("codex", ProtocolKind::AppServerJsonl),
        ("agy", ProtocolKind::Acp),
        ("dsh", ProtocolKind::Acp),
    ] {
        let a = registry.get(id).expect("builtin");
        assert_eq!(a.default_profile().protocol, protocol);
        assert_eq!(a.capabilities().supported_protocols, [protocol]);
        assert_eq!(a.capabilities().supports_acp, protocol == ProtocolKind::Acp);
        let mut old = a.default_profile();
        old.protocol = ProtocolKind::Cli;
        assert_eq!(registry.reconcile_profiles(vec![old])[0].protocol, protocol);
    }
    assert_eq!(
        CustomHarness.capabilities().supported_protocols,
        [
            ProtocolKind::Cli,
            ProtocolKind::Acp,
            ProtocolKind::AppServerJsonl
        ]
    );
}

// A tiny standalone Rust peer: each '>' waits for one client frame, other
// lines are responses or server requests, with '!' for fixture synchronization.
// A descendant retains a lock, proving that a disconnected UI kills the tree.
const PEER: &str = r#"
use std::{io::{self,BufRead,Write},fs::{self,File},path::Path,thread,time::Duration,env,process};
fn write_updates()->io::Result<()>{
    let updates=fs::read("updates")?;
    let mut out=io::stdout().lock();
    out.write_all(&updates)?;
    out.flush()
}
fn main()->io::Result<()>{
    let args=env::args().skip(1).collect::<Vec<_>>();
    if args==["holder"]{
        let file=File::create("lease")?;
        file.lock()?;
        fs::write("ready",[])?;
        thread::sleep(Duration::from_secs(30));
        return Ok(())
    }
    fs::write("args",args.join(" "))?;
    let steps=fs::read_to_string("steps")?;
    if steps.lines().any(|step|step=="!no-holder") {
        fs::write("ready",[])?;
    } else {
        let mut holder=process::Command::new(env::current_exe()?).arg("holder").spawn()?;
        while !Path::new("ready").exists(){
            assert!(holder.try_wait()?.is_none());
            thread::sleep(Duration::from_millis(3))
        }
    }
    let mut log=File::options().create(true).append(true).open("trace")?;
    let mut input=io::stdin().lock().lines();
    let mut burst=None;
    eprintln!("apiKey=FAKE_SENTINEL_WAVE7 Bearer sk-secret-123 token=xyz");
    for step in steps.lines(){
        match step.trim(){
            ">"=>{
                let line=input.next().expect("expected client frame")?;
                writeln!(log,"{} {}",process::id(),line)?;
            }
            ""|"!no-holder"=>{},
            "!exit"=>return Ok(()),
            "!burst"=>{
                // Keep stdin responsive even if stdout backs up.
                burst=Some(thread::spawn(write_updates));
            }
            "!join-burst"=>burst.take().expect("burst").join().expect("burst writer")?,
            "!write-updates"=>write_updates()?,
            mark if let Some(path)=mark.strip_prefix("!mark ")=>{
                log.flush()?;
                File::create(path)?;
            }
            "!wait-exit"=>{
                while !Path::new("exit-go").try_exists()? {
                    thread::yield_now();
                }
            }
            line=>println!("{}",line),
        }
    }
    thread::sleep(Duration::from_secs(30));
    Ok(())
}
"#;
fn compile_peer() -> io::Result<Vec<u8>> {
    let dir = TempDir::new()?;
    let path = dir.0.join(format!("peer{}", env::consts::EXE_SUFFIX));
    let src = dir.0.join("peer.rs");
    fs::write(&src, PEER)?;
    let status = std::process::Command::new("rustc")
        .arg("--edition=2024")
        .arg(src)
        .arg("-o")
        .arg(&path)
        .status()?;
    assert!(status.success());
    fs::read(path)
}

fn peer(dir: &TempDir, mut profile: HarnessProfile, steps: &str) -> io::Result<LiveSession> {
    // Compile once and stagger process-tree startup. Each test still owns its
    // executable, directory and session, and protocol exchanges run in parallel.
    static BINARY: std::sync::LazyLock<io::Result<Vec<u8>>> =
        std::sync::LazyLock::new(compile_peer);
    static STARTUP: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _startup = STARTUP.lock().expect("peer startup lock");
    let path = dir.0.join(format!("peer{}", env::consts::EXE_SUFFIX));
    fs::write(dir.0.join("steps"), steps)?;
    let bytes = BINARY
        .as_ref()
        .map_err(|e| io::Error::new(e.kind(), e.to_string()))?;
    write_executable(&path, bytes)?;
    profile.executable_path = Some(path);
    let session = open(&profile, dir)?;
    let ready = dir.0.join("ready");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready.try_exists()? {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "peer startup"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(session)
}
fn trace(dir: &TempDir, session: &LiveSession) -> io::Result<Vec<Value>> {
    let pid = session.pid().expect("live peer PID");
    let mut frames = vec![];
    for row in fs::read_to_string(dir.0.join("trace"))?.lines() {
        let (current, json) = row.split_once(' ').expect("recorded frame");
        assert_eq!(
            pid,
            current.parse::<u32>().expect("numeric peer PID"),
            "process restarted"
        );
        frames.push(serde_json::from_str(json)?)
    }
    Ok(frames)
}
fn peer_lease(dir: &TempDir) -> io::Result<fs::File> {
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.0.join("lease"))?;
    assert!(lock.try_lock().is_err());
    Ok(lock)
}

fn verify_teardown(dir: &TempDir, s: LiveSession) -> io::Result<()> {
    let lock = peer_lease(dir)?;
    drop(s);
    let deadline = Instant::now() + Duration::from_secs(3);
    while lock.try_lock().is_err() {
        assert!(Instant::now() < deadline, "child survived session drop");
        std::thread::sleep(Duration::from_millis(5))
    }
    Ok(())
}

fn begin_tool_turn(s: &LiveSession) -> io::Result<()> {
    assert!(matches!(next(s)?, E::Connected { .. }));
    assert!(matches!(next(s)?, E::ConfigOptionsUpdated(_)));
    assert!(matches!(next(s)?, E::CommandsUpdated(_)));
    send(s, prompt("inspect"))?;
    assert!(matches!(next(s)?, E::TurnStarted { .. }));
    Ok(())
}

const LOCAL_URL: &str = "http://localhost:8080/info";
const USAGE: &str = "token count: 27";

// Every case gets its own display field so one match cannot hide a missed flag.
fn tool_cases() -> Vec<(String, Value)> {
    let mut cases = vec![];
    for (flag, value) in [
        ("--user", "u:FAKE_SENTINEL"),
        ("-u", "user:FAKE_SENTINEL"),
        ("-p", "FAKE_SENTINEL"),
        ("--token", "FAKE_SENTINEL"),
        ("--password", "FAKE_SENTINEL"),
        ("--api-key", "FAKE_SENTINEL"),
        ("--secret", "FAKE_SENTINEL"),
        ("--auth", "FAKE_SENTINEL"),
        ("-H", "Authorization: Bearer FAKE_SENTINEL"),
    ] {
        let quoted = if value.contains(' ') {
            format!(r#""{value}""#)
        } else {
            value.to_owned()
        };
        cases.push((
            format!("curl {flag} {quoted}"),
            json!(["curl", flag, value, LOCAL_URL, USAGE]),
        ));
        let separator = if flag.starts_with("--") { "=" } else { "" };
        let attached = format!("{flag}{separator}{value}");
        cases.push((
            format!("curl {flag}{separator}{quoted}"),
            json!(["curl", attached, LOCAL_URL, USAGE]),
        ));
    }
    for text in [
        "https://u:FAKE_SENTINEL@example.com/p",
        "FOO_TOKEN=FAKE_SENTINEL",
        "token=FAKE_SENTINEL",
        "api_key: FAKE_SENTINEL",
        "Bearer FAKE_SENTINEL",
        LOCAL_URL,
        "https://127.0.0.1:3000/api",
        USAGE,
        "max tokens: 200000",
    ] {
        cases.push((text.to_owned(), json!([text, LOCAL_URL, USAGE])));
    }
    cases
}

fn tool_snapshot(s: &LiveSession, id: &str, done: bool) -> io::Result<E> {
    let event = next(s)?;
    assert!(
        !format!("{event:?}").contains("FAKE_SENTINEL"),
        "leak in {id}"
    );
    assert!(
        matches!(&event, E::ToolActivity {call_id:Some(actual),done:finished,..} if actual == id && *finished == done)
    );
    Ok(event)
}

fn check_tool_case(event: E, command: &str, structured: bool) {
    let E::ToolActivity {
        detail,
        input: Some(input),
        output,
        done,
        ..
    } = event
    else {
        panic!("missing tool input")
    };
    let expected = if command.contains("FAKE_SENTINEL") {
        "[REDACTED]"
    } else {
        command
    };
    if structured {
        assert!(
            input.contains(LOCAL_URL) && input.contains(USAGE),
            "{input}"
        );
        assert!(input.contains(expected), "{input}");
    } else {
        assert_eq!(detail, expected);
        assert!(input.contains(expected), "{input}");
    }
    if done {
        assert_eq!(output.as_deref(), Some(expected));
    }
}

#[test]
fn acp_tool_credentials_and_safe_text() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut steps = String::from(
        r#"
>
{"id":1,"result":{"protocolVersion":1}}
>
{"id":2,"result":{"sessionId":"s"}}
>
"#,
    );
    let cases = tool_cases();
    let mut update = |u: Value| {
        let frame = json!({"method":"session/update","params":{"sessionId":"s","update":u}});
        steps.push_str(&format!("{frame}\n"));
    };
    for (i, (command, argv)) in cases.iter().enumerate() {
        let id = i.to_string();
        update(
            json!({"sessionUpdate":"tool_call","toolCallId":id,"title":command,
            "rawInput":{"command":command,"args":argv}}),
        );
        update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":"completed",
            "rawInput":{"command":command,"args":argv},"rawOutput":command}),
        );
    }
    for (kind, text) in [
        ("tool_call", "Bea"),
        ("tool_call_update", "rer "),
        ("tool_call_update", "FAKE_SENTINEL"),
    ] {
        update(
            json!({"sessionUpdate":kind,"toolCallId":"split","rawOutput":text,
            "content":[{"type":"text","text":text}]}),
        );
    }
    steps.push_str(r#"{"id":3,"result":{"stopReason":"end_turn"}}"#);
    let s = peer(&dir, DshHarness.default_profile(), &steps)?;
    begin_tool_turn(&s)?;
    for (i, (command, _)) in cases.iter().enumerate() {
        for done in [false, true] {
            let event = tool_snapshot(&s, &i.to_string(), done)?;
            check_tool_case(event, command, true);
        }
    }
    for expected in ["Bea", "[REDACTED]", "[REDACTED]"] {
        assert!(
            matches!(tool_snapshot(&s,"split",false)?, E::ToolActivity {output:Some(o),..} if o==expected)
        );
    }
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    verify_teardown(&dir, s)
}

#[test]
fn codex_tool_credentials_and_safe_text() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut steps = String::from(
        r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{}}
{"id":4,"result":{"thread":{"id":"t"}}}
>
{"id":6,"result":{"turn":{"id":"a"}}}
"#,
    );
    let cases = tool_cases();
    for (i, (command, argv)) in cases.iter().enumerate() {
        for item in [
            json!({"type":"commandExecution","id":format!("cmd{i}"),"command":command,"aggregatedOutput":command}),
            json!({"type":"commandExecution","id":format!("argv{i}"),"command":argv,"aggregatedOutput":command}),
            json!({"type":"mcpToolCall","id":format!("mcp{i}"),"arguments":{"command":command,"args":argv},"result":command}),
        ] {
            let frame = json!({"method":"item/completed","params":{"threadId":"t","turnId":"a","item":item}});
            steps.push_str(&format!("{frame}\n"));
        }
    }
    steps.push_str(r#"{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"split","delta":"Bea"}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"split","delta":"rer "}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"split","delta":"FAKE_SENTINEL"}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"split","type":"commandExecution"}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","status":"completed"}}}
"#);
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    begin_tool_turn(&s)?;
    for (i, (command, _)) in cases.iter().enumerate() {
        for kind in ["cmd", "argv", "mcp"] {
            check_tool_case(
                tool_snapshot(&s, &format!("{kind}{i}"), true)?,
                command,
                kind != "cmd",
            );
        }
    }
    for (done, expected) in [(false, "Bea"), (false, "[REDACTED]"), (true, "[REDACTED]")] {
        assert!(
            matches!(tool_snapshot(&s,"split",done)?, E::ToolActivity {output:Some(o),..} if o==expected)
        );
    }
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    verify_teardown(&dir, s)
}

// Batching depends on pipe timing. Assert the reconstructed Markdown stream.
fn assert_thinking(s: &LiveSession, expected: &str) -> io::Result<()> {
    let mut text = String::new();
    loop {
        match next(s)? {
            E::ThinkingDelta(chunk) => text.push_str(&chunk),
            E::ThinkingCompleted => {
                assert_eq!(text, expected);
                return Ok(());
            }
            event => panic!("expected thinking completion, got {event:?}"),
        }
    }
}

fn assert_bounded_tool_diff(event: E, body: &str) {
    assert!(!format!("{event:?}").contains("SENTINEL"));
    let E::ToolActivity {
        kind: ToolKind::Edit,
        diff: Some(diff),
        ..
    } = event
    else {
        panic!("expected an edit tool with a diff");
    };
    assert!((16 * 1024 - 3..=16 * 1024).contains(&diff.len()));
    assert!(diff.contains("[REDACTED]"));
    assert!(diff.ends_with(body));
}

fn assert_plan_and_thinking_turn(s: &LiveSession, kind: ToolKind) -> io::Result<()> {
    let expected = [
        ("Read sources", PlanStepStatus::Completed),
        ("Check notes", PlanStepStatus::InProgress),
        ("Write summary", PlanStepStatus::Pending),
    ]
    .map(|(content, status)| PlanStep {
        content: content.into(),
        status,
    });
    assert_eq!(next(s)?, E::PlanUpdated(expected.to_vec()));
    assert_thinking(s, "**First**\n\n- detail")?;
    assert!(matches!(next(s)?, E::ToolActivity { kind: actual, .. } if actual == kind));
    assert_eq!(next(s)?, E::TextDelta("Found it.".into()));
    assert_thinking(s, "**Second**\n\n- summary")?;
    assert_eq!(next(s)?, E::TextDelta("Done.".into()));
    assert_eq!(next(s)?, E::PlanUpdated(vec![]));
    assert_thinking(s, "Final check")?;
    assert!(matches!(next(s)?, E::TurnCompleted { .. }));
    Ok(())
}

#[test]
fn acp_history_then_live_plan_snapshots_and_thinking_boundaries_in_one_pipe_batch() -> io::Result<()>
{
    let dir = TempDir::new()?;
    fs::write(
        dir.0.join("updates"),
        r#"{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"plan","entries":[{"content":"Read sources","status":"completed","priority":"high"},{"content":"Check notes","status":"in_progress","priority":"medium"},{"content":"Write summary","status":"pending","priority":"low"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"**Fir"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"st**\n\n- detail"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"read","kind":"read","title":"Read notes","status":"completed"}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Found it."}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"**Second**\n"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"\n- summary"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done."}}}}
{"method":"session/update","params":{"sessionId":"old","update":{"sessionUpdate":"plan","entries":[{"content":"Stale","status":"pending","priority":"high"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"plan","entries":[]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Final check"}}}}
{"id":3,"result":{"stopReason":"end_turn"}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Late prose"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Late thought"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"plan","entries":[{"content":"Late plan","status":"pending","priority":"high"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"late","kind":"read","status":"completed"}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"inspect"}]}}}
"#,
    )?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1}}
>
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Replayed thought"}}}}
{"id":2,"result":{"sessionId":"s"}}
>
!write-updates
"#,
    )?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    assert!(matches!(next(&s)?, E::ConfigOptionsUpdated(_)));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    assert_eq!(
        next(&s)?,
        E::HistoryLoaded(vec![HistoryTurn {
            prompt: String::new(),
            segments: vec![HistorySegment::Thinking("Replayed thought".into())],
        }])
    );
    send(&s, prompt("inspect"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert_plan_and_thinking_turn(&s, ToolKind::Read)?;
    assert!(
        matches!(next(&s)?, E::CommandsUpdated(commands) if commands.len() == 1 && commands[0].name == "inspect")
    );
    assert_rpc_methods(
        &trace(&dir, &s)?,
        &["initialize", "session/new", "session/prompt"],
    );
    verify_teardown(&dir, s)
}

#[test]
fn codex_plan_snapshots_and_thinking_boundaries_in_one_pipe_batch() -> io::Result<()> {
    let dir = TempDir::new()?;
    fs::write(
        dir.0.join("updates"),
        r#"{"id":6,"result":{"turn":{"id":"a"}}}
{"method":"turn/plan/updated","params":{"threadId":"t","turnId":"a","plan":[{"step":"Read sources","status":"completed"},{"step":"Check notes","status":"inProgress"},{"step":"Write summary","status":"pending"}]}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"r1","summaryIndex":0,"delta":"**Fir"}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"r1","summaryIndex":0,"delta":"st**\n\n- detail"}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"read","type":"commandExecution","command":"cat notes","status":"completed"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"a","delta":"Found it."}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"r2","summaryIndex":0,"delta":"**Second**\n"}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"r2","summaryIndex":1,"delta":"\n- summary"}}
{"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"a","delta":"Done."}}
{"method":"turn/plan/updated","params":{"threadId":"t","turnId":"stale","plan":[{"step":"Stale turn","status":"pending"}]}}
{"method":"turn/plan/updated","params":{"threadId":"old","turnId":"a","plan":[{"step":"Stale thread","status":"pending"}]}}
{"method":"turn/plan/updated","params":{"threadId":"t","turnId":"a","plan":[]}}
{"method":"item/reasoning/textDelta","params":{"threadId":"t","turnId":"a","itemId":"r3","contentIndex":0,"delta":"Final check"}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","status":"completed"}}}
"#,
    )?;
    let s = peer(
        &dir,
        CodexHarness.default_profile(),
        r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{}}
{"id":4,"result":{"thread":{"id":"t"}}}
>
!write-updates
"#,
    )?;
    begin_tool_turn(&s)?;
    assert_plan_and_thinking_turn(&s, ToolKind::Execute)?;
    assert_eq!(
        trace(&dir, &s)?.last().expect("turn/start")["method"],
        "turn/start"
    );
    verify_teardown(&dir, s)
}

#[test]
fn acp_tool_snapshots_keep_partial_updates_and_separate_edits() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = r#"
>
{"id":1,"result":{"protocolVersion":1}}
>
{"id":2,"result":{"sessionId":"s"}}
>
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"**Thi"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"nk**\n\n- item\n"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"a","title":"Shell\nmore","kind":"execute","status":"pending","rawInput":{"command":"cat doc.typ","cwd":"/workspace","options":{"apiKey":"SENTINEL"}},"locations":[{"path":"doc.typ","line":9},{"path":"refs.typ"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"a","status":"in_progress","rawInput":null,"rawOutput":{"stdout":"one","exitCode":0,"password":"SENTINEL"},"content":[{"type":"content","content":{"type":"text","text":"two\n"}},{"type":"terminal","terminalId":"t","output":"three"},{"type":"diff","path":"doc.typ","oldText":"old","newText":"new"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"a","status":"completed","rawOutput":null}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"b","title":"Fetch","kind":"fetch","status":"completed","rawOutput":"BIG"}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"large-diff","kind":"edit","status":"completed","content":[{"type":"diff","path":"large.typ","oldText":"api_key=SENTINEL","newText":"BIG"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"search","kind":"search","status":"completed","rawInput":{"query":"heading"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"custom","kind":"extension","status":"completed"}}}
{"id":3,"result":{"stopReason":"end_turn"}}
"#.replace("BIG", &"文".repeat(14000));
    let s = peer(&dir, DshHarness.default_profile(), &steps)?;
    begin_tool_turn(&s)?;
    assert_thinking(&s, "**Think**\n\n- item\n")?;
    let first = next(&s)?;
    assert!(!format!("{first:?}").contains("SENTINEL"));
    let E::ToolActivity {
        call_id,
        name,
        detail,
        input: Some(input),
        output: None,
        exit_code: None,
        done: false,
        kind: ToolKind::Execute,
        cwd: Some(cwd),
        locations,
        diff: None,
        ..
    } = first
    else {
        panic!("initial ACP tool call")
    };
    assert_eq!(call_id.as_deref(), Some("a"));
    assert_eq!(name, "Shell");
    assert_eq!(detail, "cat doc.typ");
    assert_eq!(cwd, "/workspace");
    assert!(input.contains("cat doc.typ") && !input.contains(r#""line""#));
    assert_eq!(
        locations,
        [
            ToolLocation {
                path: "doc.typ".into(),
                line: Some(9)
            },
            ToolLocation {
                path: "refs.typ".into(),
                line: None
            },
        ]
    );
    for (status, finished) in [("in_progress", false), ("completed", true)] {
        let update = next(&s)?;
        assert!(!format!("{update:?}").contains("SENTINEL"));
        let E::ToolActivity {
            call_id: id,
            name: label,
            input: args,
            output: Some(output),
            exit_code: Some(0),
            done,
            status: state,
            kind: ToolKind::Execute,
            cwd: Some(update_cwd),
            locations: update_locations,
            diff: Some(diff),
            ..
        } = update
        else {
            panic!("updated ACP tool call")
        };
        assert_eq!(id, call_id);
        assert_eq!(label, name);
        assert_eq!(args.as_ref(), Some(&input));
        assert_eq!(update_cwd, cwd);
        assert_eq!(update_locations, locations);
        assert_eq!(state.as_deref(), Some(status));
        assert_eq!(done, finished);
        assert!(output.contains("one") && output.contains("two\nthree"));
        assert!(diff.contains("doc.typ") && diff.contains("old") && diff.contains("new"));
        if !finished {
            assert_eq!(
                next(&s)?,
                E::FileEdited(Box::new(FileEditRecord {
                    path: "doc.typ".into(),
                    old_text: Some("old".into()),
                    new_text: Some("new".into()),
                    unified_diff: None,
                    created: false,
                }))
            );
        }
    }
    assert!(
        matches!(next(&s)?, E::ToolActivity {kind: ToolKind::Web, output: Some(o), ..} if o == "文".repeat(16384 / 3))
    );
    assert_bounded_tool_diff(tool_snapshot(&s, "large-diff", true)?, "文");
    assert_eq!(
        next(&s)?,
        E::FileEdited(Box::new(FileEditRecord {
            path: "large.typ".into(),
            old_text: Some("api_key=SENTINEL".into()),
            new_text: Some("文".repeat(14000)),
            unified_diff: None,
            created: false,
        }))
    );
    assert!(
        matches!(tool_snapshot(&s, "search", true)?, E::ToolActivity {kind: ToolKind::Search, detail, ..} if detail == "heading")
    );
    assert!(matches!(
        tool_snapshot(&s, "custom", true)?,
        E::ToolActivity {
            kind: ToolKind::Other,
            ..
        }
    ));
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    verify_teardown(&dir, s)
}

#[test]
fn codex_tool_snapshots_stream_by_item_and_bound_output() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{}}
{"id":4,"result":{"thread":{"id":"t"}}}
>
{"id":6,"result":{"turn":{"id":"a"}}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"r","summaryIndex":0,"delta":"Sum"}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"r","summaryIndex":0,"delta":"mary\n"}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"r","summaryIndex":1,"delta":"\n**Next**"}}
{"method":"item/reasoning/textDelta","params":{"threadId":"t","turnId":"a","itemId":"r","contentIndex":0,"delta":"Raw"}}
{"method":"item/reasoning/textDelta","params":{"threadId":"t","turnId":"a","itemId":"r","contentIndex":1,"delta":"\n"}}
{"method":"item/reasoning/textDelta","params":{"threadId":"t","turnId":"a","itemId":"r","contentIndex":1,"delta":"\n"}}
{"method":"item/reasoning/textDelta","params":{"threadId":"t","turnId":"a","itemId":"r","contentIndex":1,"delta":"- detail"}}
{"method":"item/started","params":{"threadId":"t","turnId":"a","item":{"id":"c","type":"commandExecution","command":"cargo test","commandActions":[],"cwd":"/work","status":"inProgress"}}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"other","turnId":"a","itemId":"c","delta":"wrong"}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"c","delta":"stdout\n"}}
{"method":"item/started","params":{"threadId":"t","turnId":"a","item":{"id":"m","type":"mcpToolCall","server":"local","tool":"read","arguments":{"path":"doc.typ","access_token":"SENTINEL"},"status":"inProgress"}}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"c","delta":"stderr"}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"c","type":"commandExecution","status":"failed","aggregatedOutput":"stdout\nstderr\n","exitCode":17}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"m","type":"mcpToolCall","server":"local","tool":"read","arguments":{"path":"doc.typ","access_token":"SENTINEL"},"status":"completed","result":{"content":[{"type":"text","text":"ok"}],"structuredContent":{"lines":3}}}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"err","type":"mcpToolCall","tool":"read","status":"failed","error":{"message":"missing file"}}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"w","type":"webSearch","query":"Typst tables"}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"f","type":"fileChange","status":"completed","changes":[{"kind":{"type":"add"},"path":"doc.typ","diff":"+first"}]}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"large-diff","type":"fileChange","status":"completed","changes":[{"kind":{"type":"update"},"path":"config.typ","diff":"-api_key=SENTINEL"},{"kind":{"type":"update"},"path":"doc.typ","diff":"+BIG"}]}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"agent","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","senderThreadId":"t","receiverThreadIds":["child"],"prompt":"SENTINEL_AGENT_PROMPT","agentsStates":{"child":{"status":"completed","message":"SENTINEL_AGENT_RESULT"}}}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"view","type":"imageView","path":"diagram.png","data":"SENTINEL_IMAGE_VIEW"}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"generate","type":"imageGeneration","status":"completed","revisedPrompt":"SENTINEL_IMAGE_PROMPT","result":"SENTINEL_IMAGE_RESULT"}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"dynamic","type":"dynamicToolCall","namespace":"workspace","tool":"lookup","arguments":{"path":"doc.typ","token":"SENTINEL"},"contentItems":[{"type":"inputText","text":"indexed"},{"type":"inputImage","imageUrl":"data:image/png;base64,SENTINEL_DYNAMIC_IMAGE"}]}}}
{"method":"item/started","params":{"threadId":"t","turnId":"a","item":{"id":"b","type":"commandExecution","command":"curl -H 'Authorization: Bearer SENTINEL'"}}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"b","delta":"api_"}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"b","delta":"key=SENTINEL"}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"b","delta":"SENTINEL"}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"b","type":"commandExecution","aggregatedOutput":null}}}
{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"a","itemId":"large","delta":"BIG"}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"large","type":"commandExecution","aggregatedOutput":null}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","status":"completed"}}}
"#.replace("BIG", &"中".repeat(14000));
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    begin_tool_turn(&s)?;
    assert_thinking(&s, "Summary\n\n**Next**\n\nRaw\n\n- detail")?;
    let first = next(&s)?;
    assert!(
        matches!(first, E::ToolActivity {kind:ToolKind::Execute, cwd:Some(cwd), detail, input:Some(args), output:None, exit_code:None, done:false, ..} if detail=="cargo test" && args.contains("cargo test") && !args.contains("/work") && cwd=="/work")
    );
    let tool = |expected: &str, finished: bool| -> io::Result<E> {
        let event = next(&s)?;
        assert!(!format!("{event:?}").contains("SENTINEL"));
        assert!(
            matches!(&event, E::ToolActivity {call_id:Some(id),done,..} if id==expected && *done==finished)
        );
        Ok(event)
    };
    assert!(
        matches!(tool("c",false)?, E::ToolActivity{kind:ToolKind::Execute,cwd:Some(cwd),output:Some(o),..} if cwd=="/work" && o=="stdout\n")
    );
    assert!(
        matches!(tool("m",false)?, E::ToolActivity{kind:ToolKind::Mcp,name,input:Some(i),..} if name=="read" && i.contains("doc.typ"))
    );
    assert!(matches!(tool("c",false)?, E::ToolActivity{output:Some(o),..} if o=="stdout\nstderr"));
    assert!(
        matches!(tool("c",true)?, E::ToolActivity{kind:ToolKind::Execute,cwd:Some(cwd),input:Some(args),output:Some(o),exit_code:Some(17),status:Some(status),..} if cwd=="/work" && args.contains("cargo test") && !args.contains("/work") && o=="stdout\nstderr\n" && status=="failed")
    );
    assert!(
        matches!(tool("m",true)?, E::ToolActivity{output:Some(o),exit_code:None,..} if o.contains("ok") && o.contains("lines"))
    );
    assert!(
        matches!(tool("err",true)?, E::ToolActivity{output:Some(o),..} if o.contains("missing file"))
    );
    assert!(
        matches!(tool("w",true)?, E::ToolActivity{kind:ToolKind::Web,input:Some(i),..} if i=="Typst tables")
    );
    assert!(
        matches!(tool("f",true)?, E::ToolActivity{kind:ToolKind::Edit,detail,locations,diff:Some(diff),output:Some(output),..} if detail=="doc.typ" && locations==[ToolLocation{path:"doc.typ".into(),line:None}] && diff.contains("+first") && output.contains("add"))
    );
    assert_eq!(
        next(&s)?,
        E::FileEdited(Box::new(FileEditRecord {
            path: "doc.typ".into(),
            old_text: None,
            new_text: None,
            unified_diff: Some("+first".into()),
            created: true,
        }))
    );
    assert_bounded_tool_diff(tool("large-diff", true)?, "中");
    for (path, diff) in [
        ("config.typ", "-api_key=SENTINEL".into()),
        ("doc.typ", format!("+{}", "中".repeat(14000))),
    ] {
        assert_eq!(
            next(&s)?,
            E::FileEdited(Box::new(FileEditRecord {
                path: path.into(),
                old_text: None,
                new_text: None,
                unified_diff: Some(diff),
                created: false,
            }))
        );
    }
    assert!(
        matches!(tool("agent",true)?, E::ToolActivity{kind:ToolKind::Agent,name,..} if name=="spawnAgent")
    );
    assert!(
        matches!(tool("view",true)?, E::ToolActivity{kind:ToolKind::Image,detail,..} if detail=="diagram.png")
    );
    assert!(matches!(
        tool("generate", true)?,
        E::ToolActivity {
            kind: ToolKind::Image,
            ..
        }
    ));
    assert!(
        matches!(tool("dynamic",true)?, E::ToolActivity{kind:ToolKind::Other,name,input:Some(i),output:Some(o),..} if name=="lookup" && i.contains("doc.typ") && o.contains("indexed"))
    );
    tool("b", false)?;
    tool("b", false)?;
    for done in [false, true] {
        assert!(matches!(tool("b",done)?, E::ToolActivity{output:Some(o),..} if o=="[REDACTED]"));
    }
    for done in [false, true] {
        assert!(
            matches!(tool("large",done)?, E::ToolActivity{output:Some(o),..} if o=="中".repeat(16384 / 3))
        );
    }
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    verify_teardown(&dir, s)
}

#[test]
fn acp_persistent_bidirectional_session() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        ask(DshHarness.default_profile()),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"test"},"agentCapabilities":{"sessionCapabilities":{"list":{},"resume":{}}}}}
>
{"id":2,"result":{"sessionId":"s","configOptions":[{"id":"model","name":"模型","category":"model","currentValue":"m","options":[{"group":"g","name":"group","options":[{"value":"m","name":"模型甲"}]}]},{"id":"reasoning_effort","category":"thought_level","currentValue":"low","options":[{"value":"high","name":"High"}]}]}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"explain","input":{"hint":"file"}},{"name":"/check"},{"name":"！润色"}]}}}
>
{"id":3,"result":{}}
>
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"text":"thinking"}}}}
{"id":"server-1","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"title":"read"},"options":[{"optionId":"yes","kind":"allow_once","name":"allow"}]}}
>
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"x","status":"pending","content":[{"type":"diff","path":"doc.typ","oldText":"old","newText":"new"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"hello"}}}}
{"id":4,"result":{"stopReason":"end_turn","_meta":{"turnUsage":{"usedTokens":40,"maxTokens":80}}}}
>
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"started"}}}}
>
{"id":5,"result":{"stopReason":"cancelled"}}
>
{"id":6,"result":{"sessions":[{"sessionId":"saved","title":"book"}]}}
>
{"id":7,"result":{"models":{"currentModelId":"one","availableModels":[{"modelId":"two","name":"Two"}]},"modes":{"availableModes":[{"id":"plan","name":"Plan"}]}}}
>
{"id":8,"result":{}}
>
{"id":9,"result":{}}
>
{"id":10,"result":{"stopReason":"end_turn"}}
"#,
    )?;
    assert!(
        matches!(next(&s)?,E::Connected{session_id,agent_name,..} if session_id=="s" && agent_name=="test")
    );
    let E::ConfigOptionsUpdated(options) = next(&s)? else {
        panic!("ACP configurations")
    };
    assert_eq!(options[0].name, ConfigName::Peer("模型".into()));
    assert_eq!(
        options[0].choices[0].label,
        ChoiceLabel::Peer("模型甲".into())
    );
    assert_eq!(options[0].choices[0].group.as_deref(), Some("group"));
    assert_eq!(options[1].category, ConfigCategory::ThoughtLevel);
    let mut commands = next(&s)?;
    if commands == E::CommandsUpdated(vec![]) {
        commands = next(&s)?
    }
    let E::CommandsUpdated(commands) = commands else {
        panic!("ACP commands")
    };
    assert_eq!(
        commands
            .iter()
            .map(|c| (c.trigger, c.name.as_str()))
            .collect::<Vec<_>>(),
        [('/', "explain"), ('/', "check"), ('！', "润色")]
    );
    send(&s, set("reasoning_effort", "high"))?;
    assert!(matches!(next(&s)?,E::ConfigOptionsUpdated(o) if o[1].current_value=="high"));
    send(&s, prompt("first"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert_eq!(next(&s)?, E::ThinkingDelta("thinking".into()));
    assert_eq!(next(&s)?, E::ThinkingCompleted);
    let E::ApprovalRequested(a) = next(&s)? else {
        panic!("approval")
    };
    assert!(a.options[0].allow);
    assert_eq!(a.title, ApprovalTitle::Peer("read".into()));
    assert_eq!(a.options[0].label, ApprovalAction::Peer("allow".into()));
    send(
        &s,
        C::RespondApproval {
            request_id: a.request_id,
            option_id: "yes".into(),
        },
    )?;
    assert!(matches!(next(&s)?,E::ToolActivity{call_id:Some(id),done:false,..} if id=="x"));
    assert_eq!(
        next(&s)?,
        E::FileEdited(Box::new(FileEditRecord {
            path: "doc.typ".into(),
            old_text: Some("old".into()),
            new_text: Some("new".into()),
            unified_diff: None,
            created: false,
        }))
    );
    assert_eq!(next(&s)?, E::TextDelta("hello".into()));
    assert!(matches!(next(&s)?,E::UsageUpdated(u) if u.percent==Some(50.0)));
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    send(&s, prompt("second"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert_eq!(next(&s)?, E::TextDelta("started".into()));
    s.cancel_turn();
    assert_eq!(next(&s)?, E::TurnCancelled);
    send(&s, C::ListSessions)?;
    assert!(matches!(next(&s)?,E::SessionsListed(v) if v[0].session_id=="saved"));
    send(
        &s,
        C::ResumeSession {
            session_id: "saved".into(),
        },
    )?;
    assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id=="saved"));
    assert!(
        matches!(next(&s)?,E::ConfigOptionsUpdated(o) if o.len()==2 && o[0].choices[0].value=="two")
    );
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    for (id, value) in [("model", "two"), ("mode", "plan")] {
        send(&s, set(id, value))?;
        assert!(
            matches!(next(&s)?,E::ConfigOptionsUpdated(o) if o.iter().any(|c|c.id==id && c.current_value==value))
        );
    }
    send(&s, prompt("third"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    assert_eq!(fs::read_to_string(dir.0.join("args"))?, "--profile acp");
    let t = trace(&dir, &s)?;
    assert!(t.iter().all(|f| f["jsonrpc"] == "2.0"));
    assert_eq!(t[2]["method"], "session/set_config_option");
    assert_prompt(&t[3]["params"]["prompt"][0]["text"]);
    assert_eq!(
        t[4],
        json!({"jsonrpc":"2.0","id":"server-1","result":{"outcome":{"outcome":"selected","optionId":"yes"}}})
    );
    assert_eq!(t[6]["method"], "session/cancel");
    assert_eq!(t[8]["method"], "session/resume");
    assert_eq!(t[9]["method"], "session/set_model");
    assert_eq!(t[10]["method"], "session/set_mode");
    assert_eq!(t[11]["params"]["sessionId"], "saved");
    verify_teardown(&dir, s)
}

#[test]
fn codex_persistent_bidirectional_session() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        ask(CodexHarness.default_profile()),
        r#"
>
{"id":1,"result":{"userAgent":"test"}}
>
>
>
>
>
{"id":5,"result":{"requirements":{"allowedSandboxModes":["read-only","workspace-write"]}}}
{"id":3,"result":{"availableCommands":[{"name":"/inspect"}],"data":[{"skills":[{"name":"hidden","enabled":false},{"name":"write","enabled":true,"path":"skill.md","description":"draft"},{"name":"cite","enabled":true,"path":"cite.md"},{"name":"proof-read","enabled":true,"path":"proof.md"}]}]}}
{"id":2,"result":{"data":[{"id":"previous","model":"previous","isDefault":true},{"id":"m","model":"m","displayName":"Model","supportedReasoningEfforts":[{"reasoningEffort":"high"}],"serviceTiers":[{"id":"priority","name":"Fast"}]}]}}
{"id":4,"result":{"thread":{"id":"t"},"model":"previous","sandbox":{"type":"readOnly"}}}
>
{"id":6,"result":{"turn":{"id":"a"}}}
{"method":"turn/started","params":{"threadId":"t","turn":{"id":"a"}}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"approve-thought","summaryIndex":0,"delta":"approval thought"}}
{"id":5,"method":"item/commandExecution/requestApproval","params":{"threadId":"t","turnId":"a","command":"ls"}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"a","itemId":"question-thought","summaryIndex":0,"delta":"question thought"}}
{"id":"ask","method":"item/tool/requestUserInput","params":{"threadId":"t","turnId":"a","questions":[{"id":"first","question":"title?","options":[{"label":"book"}]},{"id":"second","question":"body?"}]}}
>
>
{"method":"item/started","params":{"threadId":"t","turnId":"a","item":{"id":"cmd_1","type":"commandExecution"}}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"cmd_1","type":"commandExecution"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"other","delta":"foreign"}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","delta":"summary"}}
{"method":"item/agentMessage/delta","params":{"threadId":"t","delta":"ok"}}
{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"a","tokenUsage":{"last":{"totalTokens":20},"total":{"totalTokens":120},"modelContextWindow":100}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","status":"completed"}}}
>
{"method":"turn/started","params":{"threadId":"t","turn":{"id":"b"}}}
{"id":7,"result":{"turn":{"id":"b"}}}
{"id":"unanswered","method":"item/tool/requestUserInput","params":{"threadId":"t","turnId":"b","questions":[{"id":"pending","question":"cancel me"}]}}
>
{"id":8,"result":{}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"b","status":"interrupted"}}}
>
{"id":9,"result":{"data":[{"id":"old","preview":"history"}]}}
>
{"id":10,"result":{"thread":{"id":"old"}}}
>
{"id":11,"result":{"turn":{"id":"c"}}}
{"method":"turn/completed","params":{"threadId":"old","turn":{"id":"c","status":"completed"}}}
>
{"id":12,"result":{"turn":{"id":"d"}}}
{"method":"turn/started","params":{"threadId":"old","turn":{"id":"d"}}}
{"method":"turn/completed","params":{"threadId":"old","turn":{"id":"d","status":"completed"}}}
{"method":"skills/changed","params":{}}
>
{"id":13,"result":{"data":[{"skills":[{"name":"refreshed","enabled":true,"path":"other.md"}]}]}}
>
{"id":14,"result":{"turn":{"id":"e"}}}
{"id":100,"method":"item/fileChange/requestApproval","params":{"threadId":"old","turnId":"e","itemId":"change","reason":"change requested","changes":[{"path":"chapter.typ","oldText":"甲","newText":"乙"}]}}
>
{"id":101,"method":"item/permissions/requestApproval","params":{"threadId":"old","turnId":"e","itemId":"access","permissions":{"network":{"enabled":true}}}}
>
{"method":"turn/completed","params":{"threadId":"old","turn":{"id":"e","status":"completed"}}}
"#,
    )?;
    assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id=="t"));
    assert!(matches!(next(&s)?,E::ConfigOptionsUpdated(options) if options.len()==2));
    let E::CommandsUpdated(commands) = next(&s)? else {
        panic!("Codex commands")
    };
    assert_eq!(
        commands
            .iter()
            .map(|c| (c.trigger, c.name.as_str(), c.kind))
            .collect::<Vec<_>>(),
        [
            ('/', "inspect", crate::CommandKind::Command),
            ('$', "write", crate::CommandKind::Skill),
            ('$', "cite", crate::CommandKind::Skill),
            ('$', "proof-read", crate::CommandKind::Skill),
        ]
    );
    for (id, value) in [
        ("model", "m"),
        ("effort", "high"),
        ("fast_mode", "priority"),
        ("mode", "workspace-write"),
    ] {
        send(&s, set(id, value))?;
        let E::ConfigOptionsUpdated(options) = next(&s)? else {
            panic!("updated Codex configuration")
        };
        let option = options
            .iter()
            .find(|option| option.id == id)
            .expect("configured option");
        assert_eq!(option.current_value, value);
        if id == "fast_mode" {
            assert_eq!(option.name, ConfigName::FastMode);
            assert_eq!(option.choices[0].label, ChoiceLabel::Standard);
            assert_eq!(option.choices[1].label, ChoiceLabel::Fast);
        }
    }
    send(&s, prompt("/write draft $proof-read, $write and $cite"))?;
    assert_eq!(
        next(&s)?,
        E::TurnStarted {
            turn_id: Some("a".into())
        }
    );
    assert_thinking(&s, "approval thought")?;
    let E::ApprovalRequested(a) = next(&s)? else {
        panic!("approval")
    };
    assert_eq!(a.title, ApprovalTitle::Command);
    assert_eq!(a.options[0].label, ApprovalAction::Allow);
    assert_eq!(a.options[1].label, ApprovalAction::Deny);
    assert_thinking(&s, "question thought")?;
    let E::QuestionRequested(q) = next(&s)? else {
        panic!("question")
    };
    assert_eq!(q.options[0].value, "book");
    let first_id = q.request_id.clone();
    send(
        &s,
        C::RespondQuestion {
            request_id: q.request_id,
            answers: vec!["book".into()],
        },
    )?;
    let E::QuestionRequested(q) = next(&s)? else {
        panic!("follow-up")
    };
    assert_ne!(first_id, q.request_id);
    send(
        &s,
        C::RespondQuestion {
            request_id: q.request_id,
            answers: vec!["text".into()],
        },
    )?;
    send(
        &s,
        C::RespondApproval {
            request_id: a.request_id,
            option_id: "accept".into(),
        },
    )?;
    for expected in [false, true] {
        assert!(
            matches!(next(&s)?,E::ToolActivity{call_id:Some(id),done,..} if id=="cmd_1" && done==expected)
        );
    }
    assert_eq!(next(&s)?, E::ThinkingDelta("summary".into()));
    assert_eq!(next(&s)?, E::ThinkingCompleted);
    assert_eq!(next(&s)?, E::TextDelta("ok".into()));
    assert!(matches!(next(&s)?,E::UsageUpdated(u) if u.percent==Some(20.0)));
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    send(&s, prompt("second"))?;
    assert_eq!(
        next(&s)?,
        E::TurnStarted {
            turn_id: Some("b".into())
        }
    );
    let E::QuestionRequested(waiting) = next(&s)? else {
        panic!("unanswered")
    };
    send(&s, C::CancelTurn)?;
    assert_eq!(next(&s)?, E::TurnCancelled);
    send(
        &s,
        C::RespondQuestion {
            request_id: waiting.request_id,
            answers: vec!["stale".into()],
        },
    )?;
    assert!(matches!(
        next(&s)?,
        E::CommandError {
            option_id: None,
            message: AiError::QuestionExpired,
        }
    ));
    send(&s, C::ListSessions)?;
    assert!(matches!(next(&s)?,E::SessionsListed(v) if v[0].title=="history"));
    send(
        &s,
        C::ResumeSession {
            session_id: "old".into(),
        },
    )?;
    assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id=="old"));
    assert!(matches!(next(&s)?, E::ConfigOptionsUpdated(_)));
    assert!(matches!(next(&s)?, E::CommandsUpdated(_)));
    for command in ["/review check", "/compact"] {
        send(&s, prompt(command))?;
        assert!(matches!(next(&s)?, E::TurnStarted { .. }));
        assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    }
    assert!(
        matches!(next(&s)?,E::CommandsUpdated(c) if c.iter().any(|x|x.name=="refreshed") && !c.iter().any(|x|x.name=="write"))
    );
    send(&s, prompt("approve"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    for (kind, title) in [
        (crate::ApprovalKind::FileChange, ApprovalTitle::FileChange),
        (crate::ApprovalKind::Permission, ApprovalTitle::Permission),
    ] {
        let E::ApprovalRequested(req) = next(&s)? else {
            panic!("approval")
        };
        assert_eq!(req.kind, kind);
        assert_eq!(req.title, title);
        let decline = req.options.into_iter().find(|o| !o.allow).expect("decline");
        send(
            &s,
            C::RespondApproval {
                request_id: req.request_id,
                option_id: decline.id,
            },
        )?;
    }
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    let t = trace(&dir, &s)?;
    assert_eq!(fs::read_to_string(dir.0.join("args"))?, "app-server");
    for (i, method) in [
        "initialize",
        "initialized",
        "model/list",
        "skills/list",
        "thread/start",
        "configRequirements/read",
        "turn/start",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(t[i]["method"], *method)
    }
    let p = &t[6]["params"];
    assert_eq!(p["model"], "m");
    assert_eq!(p["effort"], "high");
    assert_eq!(p["sandboxPolicy"]["type"], "workspaceWrite");
    assert_eq!(p["serviceTier"], "priority");
    let input = p["input"].as_array().expect("Codex turn input");
    assert_eq!(input.len(), 4);
    assert_eq!(
        &input[..3],
        &[
            json!({"type":"skill","name":"write","path":"skill.md"}),
            json!({"type":"skill","name":"proof-read","path":"proof.md"}),
            json!({"type":"skill","name":"cite","path":"cite.md"}),
        ]
    );
    assert_eq!(input[3]["type"], "text");
    assert!(
        input[3]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("/write draft $proof-read, $write and $cite"))
    );
    assert_prompt(&input[3]["text"]);
    assert_eq!(
        t[7],
        json!({"id":"ask","result":{"answers":{"first":{"answers":["book"]},"second":{"answers":["text"]}}}})
    );
    assert_eq!(t[8], json!({"id":5,"result":{"decision":"accept"}}));
    assert_eq!(t[10]["method"], "turn/interrupt");
    assert_eq!(t[10]["params"]["turnId"], "b");
    assert_eq!(t[13]["method"], "turn/start");
    assert_eq!(t[14]["method"], "turn/start");
    assert_eq!(t[15]["method"], "skills/list");
    assert_eq!(t[15]["params"]["forceReload"], true);
    assert_eq!(t[17], json!({"id":100,"result":{"decision":"decline"}}));
    assert_eq!(
        t[18],
        json!({"id":101,"result":{"permissions":{},"scope":"turn"}})
    );
    verify_teardown(&dir, s)
}

#[test]
fn codex_cancel_before_confirmation_interrupts_once_and_reuses_connection() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut failures = String::new();
    for (id, outcome) in [
        (6, r#""error":{"message":"rejected"}"#),
        (8, r#""result":{"turn":{}}"#),
    ] {
        use std::fmt::Write as _;
        writeln!(failures, r#">
{{"id":{id},"method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"failed","command":"stale"}}}}
>
{{"id":{},"result":{{"data":[]}}}}
{{"id":{id},{outcome}}}
>"#, id + 1).expect("write to String");
    }
    let unrestricted = CODEX_AUDIT_THREAD.replace(r#"{"allowedSandboxModes":[]}"#, "null");
    let steps = format!(
        "{unrestricted}{failures}{}",
        r#"
>
{"id":"cancel","method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"first","command":"cancelled"}}
>
{"id":11,"result":{"data":[]}}
>
>
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"first"}}}
{"id":10,"result":{"turn":{"id":"first"}}}
>
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"first","status":"interrupted"}}}
>
{"id":14,"result":{"turn":{"id":"second"}}}
{"id":13,"error":{"message":"late interrupt error"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"first","status":"interrupted"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"first","delta":"stale"}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"second","delta":"新しい本文"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"second","status":"completed"}}}
{"id":12,"result":{"data":[]}}
"#
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    let pid = s.pid().expect("live Codex peer");
    for detail in [Some("rejected"), None] {
        send(&s, prompt("failed start"))?;
        audit_list(&s)?;
        if let Some(detail) = detail {
            assert_eq!(next(&s)?, session_status::status(detail, false, false));
        }
        assert_eq!(next(&s)?, E::Error(AiError::TurnStartFailed));
    }
    send(&s, prompt("first"))?;
    audit_list(&s)?;
    send(&s, C::CancelTurn)?;
    send(&s, C::CancelTurn)?;
    // The peer waits for this request before confirming the start.
    send(&s, C::ListSessions)?;
    audit_started(&s, "first")?;
    assert_eq!(next(&s)?, E::TurnCancelled);
    send(&s, prompt("second"))?;
    audit_started(&s, "second")?;
    assert_eq!(next(&s)?, E::TextDelta("新しい本文".into()));
    audit_completed(&s)?;
    assert_eq!(next(&s)?, E::SessionsListed(vec![]));
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    for (start, id) in [(6, json!(6)), (9, json!(8)), (12, json!("cancel"))] {
        assert_rpc_methods(&frames[start..start + 2], &["turn/start", "thread/list"]);
        assert_eq!(frames[start]["params"]["approvalPolicy"], "never");
        assert_eq!(frames[start + 2], audit_rejection(id));
    }
    assert_rpc_methods(
        &frames[15..],
        &["thread/list", "turn/interrupt", "turn/start"],
    );
    assert_eq!(
        frames[16]["params"],
        json!({"threadId":"thread","turnId":"first"})
    );
    verify_teardown(&dir, s)
}

const CODEX_AUDIT_THREAD: &str = r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{"requirements":{"allowedSandboxModes":[]}}}
{"id":4,"result":{"thread":{"id":"thread"}}}
"#;

fn audit_connected(s: &LiveSession, thread: &str) -> io::Result<()> {
    assert!(matches!(next(s)?, E::Connected { session_id, .. } if session_id == thread));
    assert_eq!(next(s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(s)?, E::CommandsUpdated(vec![]));
    Ok(())
}

fn audit_switch_steps(rpc_id: u64) -> String {
    let other = json!({"id":rpc_id,"result":{"thread":{"id":"other"}}});
    let original = json!({"id":rpc_id + 1,"result":{"thread":{"id":"thread"}}});
    format!(">\n{other}\n>\n{original}\n")
}

fn audit_switch(s: &LiveSession) -> io::Result<()> {
    for thread in ["other", "thread"] {
        let session_id = thread.into();
        send(s, C::ResumeSession { session_id })?;
        audit_connected(s, thread)?;
    }
    Ok(())
}

fn audit_started(s: &LiveSession, turn: &str) -> io::Result<()> {
    let turn_id = Some(turn.into());
    assert_eq!(next(s)?, E::TurnStarted { turn_id });
    Ok(())
}

fn audit_completed(s: &LiveSession) -> io::Result<()> {
    let session_id = Some("thread".into());
    assert_eq!(next(s)?, E::TurnCompleted { session_id });
    Ok(())
}

fn audit_list(s: &LiveSession) -> io::Result<()> {
    send(s, C::ListSessions)?;
    assert_eq!(next(s)?, E::SessionsListed(vec![]));
    Ok(())
}

fn audit_rejection(id: Value) -> Value {
    json!({"id":id,"error":{"code":-32601,"message":"Method not supported"}})
}

fn assert_rpc_methods(frames: &[Value], expected: &[&str]) {
    assert_eq!(frames.len(), expected.len());
    for (frame, method) in frames.iter().zip(expected) {
        assert_eq!(frame["method"], *method);
    }
}

fn audit_command_approval(id: Value, turn: &str) -> Value {
    json!({
        "id": id,
        "method": "item/commandExecution/requestApproval",
        "params": {"threadId": "thread", "turnId": turn, "command": "check"}
    })
}

fn audit_finish_steps(id: u64, turn: &str) -> String {
    format!(
        r#">
{{"id":{id},"result":{{"turn":{{"id":"{turn}"}}}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"{turn}","delta":"real {turn}"}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"{turn}","status":"completed"}}}}}}
"#
    )
}

fn audit_finish_turn(s: &LiveSession, turn: &str) -> io::Result<()> {
    send(s, prompt(turn))?;
    audit_started(s, turn)?;
    assert_eq!(next(s)?, E::TextDelta(format!("real {turn}")));
    audit_completed(s)
}

fn audit_list_steps(id: u64) -> String {
    format!(">\n{{\"id\":{id},\"result\":{{\"data\":[]}}}}\n")
}

enum EarlyApprovalPath {
    FailedStart,
    CancelStarting,
    StaleReplay,
}

fn audit_early_approval_rejections(path: EarlyApprovalPath) -> io::Result<()> {
    use std::fmt::Write as _;

    for count in [17, 128] {
        let stale = matches!(path, EarlyApprovalPath::StaleReplay);
        let duplex = stale && count == 128;
        let cancel = matches!(path, EarlyApprovalPath::CancelStarting);
        let mut steps = String::from(CODEX_AUDIT_THREAD);
        if stale {
            steps.push_str(&audit_finish_steps(6, "old"));
        }
        let start_id = 6 + u64::from(stale);
        steps.push_str(">\n");
        let padding = if duplex {
            "x".repeat(16 * 1024)
        } else {
            String::new()
        };
        let turn = if stale { "old" } else { "current" };
        let rejections: Vec<_> = (0..count)
            .map(|index| {
                let id = if duplex || index % 2 == 0 {
                    json!(format!("{index}-{padding}"))
                } else {
                    json!(index)
                };
                writeln!(steps, "{}", audit_command_approval(id.clone(), turn))
                    .expect("write to String");
                audit_rejection(id)
            })
            .collect();
        steps.push_str(&audit_list_steps(start_id + 1));
        let confirm = json!({"id":start_id,"result":{"turn":{"id":"current"}}});
        if stale {
            writeln!(steps, "{confirm}").expect("write to String");
        } else if !cancel {
            let error = json!({"id":start_id,"error":{"code":-32603,"message":"start failed"}});
            writeln!(steps, "{error}").expect("write to String");
        }
        if duplex {
            // A synchronous 1 MiB frame exceeds the reader queue and OS pipe.
            // The peer cannot read the ~2 MiB of replies until this write finishes.
            let usage = json!({
                "method": "thread/tokenUsage/updated",
                "params": {
                    "threadId": "thread", "turnId": "current",
                    "tokenUsage": {"last": {"totalTokens": 71}},
                    "padding": "y".repeat(1024 * 1024)
                }
            });
            writeln!(steps, "{usage}").expect("write to String");
        }
        steps.push_str(&">\n".repeat(count));
        if cancel {
            // Keep turn/start pending until the peer has read every rejection.
            writeln!(steps, "{confirm}\n>").expect("write to String");
        }
        if stale || cancel {
            let status = if cancel { "interrupted" } else { "completed" };
            let terminal = json!({
                "method": "turn/completed",
                "params": {"threadId": "thread", "turn": {"id": "current", "status": status}}
            });
            writeln!(steps, "{terminal}").expect("write to String");
        }
        let followup_id = start_id + 2 + u64::from(cancel);
        steps.push_str(&audit_finish_steps(followup_id, "next"));
        steps.push_str(&audit_list_steps(followup_id + 1));

        let dir = TempDir::new()?;
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;
        let pid = s.pid().expect("live Codex peer");
        if stale {
            audit_finish_turn(&s, "old")?;
        }
        send(&s, prompt("current"))?;
        // The list response follows every early request on the wire.
        audit_list(&s)?;
        match path {
            EarlyApprovalPath::FailedStart => {
                assert_eq!(
                    next(&s)?,
                    session_status::status("start failed", false, false)
                );
                assert_eq!(next(&s)?, E::Error(AiError::TurnStartFailed));
            }
            EarlyApprovalPath::CancelStarting => {
                send(&s, C::CancelTurn)?;
                audit_started(&s, "current")?;
                assert_eq!(next(&s)?, E::TurnCancelled);
            }
            EarlyApprovalPath::StaleReplay => {
                audit_started(&s, "current")?;
                if duplex {
                    assert_eq!(
                        next(&s)?,
                        E::UsageUpdated(crate::ContextUsage {
                            used_tokens: 71,
                            max_tokens: 0,
                            percent: None,
                        })
                    );
                }
                audit_completed(&s)?;
            }
        }
        audit_finish_turn(&s, "next")?;
        audit_list(&s)?;
        assert_eq!(s.pid(), Some(pid));
        let frames = trace(&dir, &s)?;
        let (prefix, replies) = frames[6..].split_at(if stale { 3 } else { 2 });
        assert_rpc_methods(
            prefix,
            if stale {
                &["turn/start", "turn/start", "thread/list"]
            } else {
                &["turn/start", "thread/list"]
            },
        );
        let (actual, tail) = replies.split_at(count);
        assert_eq!(actual, rejections);
        let tail = if cancel {
            assert_rpc_methods(&tail[..1], &["turn/interrupt"]);
            assert_eq!(
                tail[0]["params"],
                json!({"threadId":"thread","turnId":"current"})
            );
            &tail[1..]
        } else {
            tail
        };
        assert_rpc_methods(tail, &["turn/start", "thread/list"]);
        verify_teardown(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_rejects_all_early_approvals_on_failed_start() -> io::Result<()> {
    audit_early_approval_rejections(EarlyApprovalPath::FailedStart)
}

#[test]
fn codex_rejects_all_early_approvals_on_cancel_before_start_response() -> io::Result<()> {
    audit_early_approval_rejections(EarlyApprovalPath::CancelStarting)
}

#[test]
fn codex_rejects_all_stale_early_approvals_under_duplex_pressure() -> io::Result<()> {
    audit_early_approval_rejections(EarlyApprovalPath::StaleReplay)
}

#[test]
fn codex_rejection_backpressure_disconnects_and_reaps_nonreading_peer() -> io::Result<()> {
    use std::fmt::Write as _;

    let dir = TempDir::new()?;
    let mut steps = format!(
        r#"{CODEX_AUDIT_THREAD}>
{{"id":6,"result":{{"turn":{{"id":"current"}}}}}}
"#
    );
    // No stdin reads after turn/start. The 8 MiB of replies saturate both
    // the OS pipe and the 16-slot writer queue even with an enlarged pipe.
    let padding = "x".repeat(64 * 1024);
    for index in 0..128 {
        let id = json!(format!("{index}-{padding}"));
        writeln!(steps, "{}", audit_command_approval(id, "stale")).expect("write to String");
    }
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    assert!(s.pid().is_some());
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.0.join("lease"))?;
    assert!(matches!(
        lease.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    send(&s, prompt("current"))?;
    audit_started(&s, "current")?;
    assert_eq!(next(&s)?, E::Error(AiError::InputUnavailable));
    assert_eq!(next(&s)?, E::Disconnected(None));
    assert_eq!(s.pid(), None);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match lease.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => {
                assert!(Instant::now() < deadline, "descendant still holds lease");
                std::thread::yield_now();
            }
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    assert_eq!(
        events(&s).recv_timeout(Duration::from_secs(5)),
        Err(crossbeam_channel::RecvTimeoutError::Disconnected)
    );
    Ok(())
}

fn audit_active_approval_steps() -> String {
    let approval = audit_command_approval(json!("approval"), "current");
    format!(
        r#"{CODEX_AUDIT_THREAD}>
{{"id":6,"result":{{"turn":{{"id":"current"}}}}}}
{approval}
>
"#
    )
}

fn audit_cancel_active_approval(s: &LiveSession) -> io::Result<C> {
    send(s, prompt("current"))?;
    audit_started(s, "current")?;
    let E::ApprovalRequested(request) = next(s)? else {
        panic!("expected active approval");
    };
    assert_eq!(request.detail, "check");
    send(s, C::CancelTurn)?;
    Ok(C::RespondApproval {
        request_id: request.request_id,
        option_id: "accept".into(),
    })
}

#[test]
fn codex_failed_interrupt_preserves_active_approval_and_resumes_streaming() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut steps = audit_active_approval_steps();
    steps.push_str(
        r#"{"id":7,"error":{"code":-32603,"message":"interrupt failed"}}
>
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"current","delta":"resumed"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"current","status":"completed"}}}
"#,
    );
    steps.push_str(&audit_finish_steps(8, "next"));
    steps.push_str(&audit_list_steps(9));
    let s = peer(&dir, ask(CodexHarness.default_profile()), &steps)?;
    audit_connected(&s, "thread")?;
    let accept = audit_cancel_active_approval(&s)?;
    assert_eq!(
        next(&s)?,
        session_status::status("interrupt failed", false, false)
    );
    assert_eq!(next(&s)?, E::InterruptRejected(AiError::RequestFailed));
    send(&s, accept)?;
    assert_eq!(next(&s)?, E::TextDelta("resumed".into()));
    audit_completed(&s)?;
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames[6..8], &["turn/start", "turn/interrupt"]);
    assert_eq!(
        frames[7]["params"],
        json!({"threadId":"thread","turnId":"current"})
    );
    assert_eq!(
        frames[8],
        json!({"id":"approval","result":{"decision":"accept"}})
    );
    assert_rpc_methods(&frames[9..], &["turn/start", "thread/list"]);
    verify_teardown(&dir, s)
}

#[test]
fn codex_accepted_interrupt_expires_active_approval_before_completion() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut steps = audit_active_approval_steps();
    steps.push_str("{\"id\":7,\"result\":{}}\n");
    steps.push_str(&audit_list_steps(8));
    steps.push_str(&audit_list_steps(9));
    steps.push_str(
        r#"{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"current","status":"interrupted"}}}
"#,
    );
    steps.push_str(&audit_finish_steps(10, "next"));
    steps.push_str(&audit_list_steps(11));
    let s = peer(&dir, ask(CodexHarness.default_profile()), &steps)?;
    audit_connected(&s, "thread")?;
    let accept = audit_cancel_active_approval(&s)?;
    // The first list follows the interrupt acknowledgement, with the turn still active.
    audit_list(&s)?;
    let expired = E::CommandError {
        option_id: None,
        message: AiError::ApprovalExpired,
    };
    send(&s, accept.clone())?;
    assert_eq!(next(&s)?, expired);
    audit_list(&s)?;
    assert_eq!(next(&s)?, E::TurnCancelled);
    send(&s, accept)?;
    assert_eq!(next(&s)?, expired);
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames[6..],
        &[
            "turn/start",
            "turn/interrupt",
            "thread/list",
            "thread/list",
            "turn/start",
            "thread/list",
        ],
    );
    verify_teardown(&dir, s)
}

fn audit_approval_steps(id: u64, turn: &str, stale: &str) -> String {
    format!(
        r#">
{{"id":700,"method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"{stale}","command":"stale approval"}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"{turn}","delta":"before"}}}}
{{"id":"700","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"{turn}","command":"current approval"}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"{turn}","delta":"after"}}}}
>
{{"id":{},"result":{{"data":[]}}}}
>
{{"id":{},"result":{{"data":[]}}}}
{{"id":{id},"result":{{"turn":{{"id":"{turn}"}}}}}}
>
>
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"{turn}","status":"completed"}}}}}}
>
{{"id":{},"result":{{"data":[]}}}}
"#,
        id + 1,
        id + 2,
        id + 3
    )
}

fn audit_accept_early(s: &LiveSession, dir: &TempDir, start: usize, turn: &str) -> io::Result<()> {
    send(s, prompt("early approval"))?;
    // The first reply proves all early frames were routed before the second list is sent.
    audit_list(s)?;
    audit_list(s)?;
    audit_started(s, turn)?;
    assert_eq!(next(s)?, E::TextDelta("before".into()));
    let E::ApprovalRequested(request) = next(s)? else {
        panic!("expected early approval")
    };
    assert_eq!(request.detail, "current approval");
    let request_id = request.request_id;
    let option_id = "accept".into();
    send(
        s,
        C::RespondApproval {
            request_id,
            option_id,
        },
    )?;
    assert_eq!(next(s)?, E::TextDelta("after".into()));
    audit_completed(s)?;
    audit_list(s)?;
    let frames = trace(dir, s)?;
    assert_rpc_methods(
        &frames[start..start + 3],
        &["turn/start", "thread/list", "thread/list"],
    );
    assert_eq!(frames[start + 3], audit_rejection(json!(700)));
    let accepted = json!({"id":"700","result":{"decision":"accept"}});
    assert_eq!(frames[start + 4], accepted);
    assert_rpc_methods(&frames[start + 5..], &["thread/list"]);
    Ok(())
}

#[test]
fn codex_audit_regression_rejects_older_turn_frames_before_confirmation() -> io::Result<()> {
    let initial = format!(
        "{CODEX_AUDIT_THREAD}{}",
        r#"
>
{"id":6,"result":{"turn":{"id":"A"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"A","delta":"real A"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"A","status":"completed"}}}
>
{"id":7,"result":{"turn":{"id":"B"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"B","delta":"real B"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"B","status":"completed"}}}
"#
    );
    for switched in [false, true] {
        let dir = TempDir::new()?;
        let mut steps = initial.clone();
        let id = if switched { 10 } else { 8 };
        if switched {
            steps.push_str(&audit_switch_steps(8));
        }
        steps.push_str(&format!(r#"
>
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"A","delta":"STALE_A"}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"A","status":"completed"}}}}}}
{{"method":"turn/started","params":{{"threadId":"thread","turn":{{"id":"A"}}}}}}
{{"id":{id},"result":{{"turn":{{"id":"C"}}}}}}
{{"method":"turn/started","params":{{"threadId":"thread","turn":{{"id":"C"}}}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"C","delta":"real C"}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"C","status":"completed"}}}}}}
>
{{"id":{},"result":{{"data":[]}}}}
"#, id + 1));
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;
        let pid = s.pid().expect("live Codex peer");
        for turn in ["A", "B", "C"] {
            if switched && turn == "C" {
                audit_switch(&s)?;
            }
            send(&s, prompt(turn))?;
            audit_started(&s, turn)?;
            assert_eq!(next(&s)?, E::TextDelta(format!("real {turn}")));
            audit_completed(&s)?;
            assert_eq!(s.pid(), Some(pid));
        }
        audit_list(&s)?;
        assert_eq!(s.pid(), Some(pid));
        let frames = trace(&dir, &s)?;
        assert_rpc_methods(&frames[6..8], &["turn/start"; 2]);
        if switched {
            assert_rpc_methods(&frames[8..10], &["thread/resume"; 2]);
            assert_eq!(frames[8]["params"]["threadId"], "other");
            assert_eq!(frames[9]["params"]["threadId"], "thread");
        }
        assert_rpc_methods(&frames[id..], &["turn/start", "thread/list"]);
        for index in [6, 7, id] {
            assert_eq!(frames[index]["params"]["threadId"], "thread");
        }
        verify_teardown(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_audit_regression_replays_current_frames_after_retirement_saturation() -> io::Result<()> {
    use std::fmt::Write as _;

    const COMPLETED_TURNS: u64 = 129;
    let dir = TempDir::new()?;
    let mut steps = String::from(CODEX_AUDIT_THREAD);
    for index in 0..COMPLETED_TURNS {
        let rpc_id = 6 + index;
        writeln!(
            steps,
            r#">
{{"id":{rpc_id},"result":{{"turn":{{"id":"old-{index}"}}}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"old-{index}","status":"completed"}}}}}}"#
        )
        .expect("write to String");
    }
    let omitted = COMPLETED_TURNS - 1;
    let start_rpc_id = 6 + COMPLETED_TURNS;
    let list_rpc_id = start_rpc_id + 1;
    writeln!(
        steps,
        r#">
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"old-{omitted}","delta":"STALE_OMITTED"}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"old-{omitted}","status":"completed"}}}}}}
{{"method":"turn/started","params":{{"threadId":"thread","turn":{{"id":"current"}}}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"current","delta":"real current"}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"current","status":"completed"}}}}}}
{{"id":{start_rpc_id},"result":{{"turn":{{"id":"current"}}}}}}
>
{{"id":{list_rpc_id},"result":{{"data":[]}}}}"#
    )
    .expect("write to String");
    let approval_id = list_rpc_id + 1;
    let stale = format!("old-{omitted}");
    steps.push_str(&audit_approval_steps(approval_id, "approval", &stale));
    steps.push_str(&audit_switch_steps(approval_id + 4));
    steps.push_str(&audit_approval_steps(approval_id + 6, "reopened", &stale));
    let s = peer(&dir, ask(CodexHarness.default_profile()), &steps)?;
    audit_connected(&s, "thread")?;
    let pid = s.pid().expect("live Codex peer");
    for index in 0..COMPLETED_TURNS {
        send(&s, prompt("retire turn"))?;
        audit_started(&s, &format!("old-{index}"))?;
        audit_completed(&s)?;
    }
    send(&s, prompt("current turn"))?;
    audit_started(&s, "current")?;
    assert_eq!(next(&s)?, E::TextDelta("real current".into()));
    audit_completed(&s)?;
    audit_list(&s)?;
    assert_eq!(s.pid(), Some(pid));
    let start = approval_id as usize;
    audit_accept_early(&s, &dir, start, "approval")?;
    audit_switch(&s)?;
    audit_accept_early(&s, &dir, start + 8, "reopened")?;
    assert_eq!(s.pid(), Some(pid));
    verify_teardown(&dir, s)
}

#[test]
fn codex_skill_inputs_only_use_the_current_prompt() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        CodexHarness.default_profile(),
        r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[{"skills":[{"name":"demo","enabled":true,"path":"demo.md"},{"name":"other","enabled":true,"path":"other.md"}]}]}}
{"id":5,"result":{}}
{"id":4,"result":{"thread":{"id":"t"}}}
>
{"id":6,"result":{"turn":{"id":"a"}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","status":"completed"}}}
>
{"id":7,"result":{"turn":{"id":"b"}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"b","status":"completed"}}}
>
{"id":8,"result":{"turn":{"id":"c"}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"c","status":"completed"}}}
>
{"id":9,"result":{"turn":{"id":"d"}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"d","status":"completed"}}}
"#,
    )?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    assert!(matches!(next(&s)?, E::ConfigOptionsUpdated(_)));
    assert!(matches!(next(&s)?, E::CommandsUpdated(c) if c.len()==2));
    for (history, prompt, text, attach_demo) in [
        ("Try $demo", "Continue", "Try $demo\n\nContinue", false),
        ("Earlier", "/demo now", "Earlier\n\n/demo now", true),
        ("$other", "$demo", "$other\n\n$demo", true),
        ("", "Continue", "Continue", false),
    ] {
        send(
            &s,
            C::SendPrompt {
                prompt: prompt.into(),
                images: vec![],
                prior_context: Some(history.into()),
                contexts: vec![],
                quotes: vec![],
            },
        )?;
        assert!(matches!(next(&s)?, E::TurnStarted { .. }));
        assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
        let frames = trace(&dir, &s)?;
        let frame = frames.last().expect("turn frame");
        assert_eq!(frame["method"], "turn/start");
        let mut expected = vec![];
        if attach_demo {
            expected.push(json!({"type":"skill","name":"demo","path":"demo.md"}));
        }
        expected.push(json!({"type":"text","text":text}));
        assert_eq!(frame["params"]["input"], json!(expected));
    }
    verify_teardown(&dir, s)
}

#[test]
fn raw_cli_is_lossless_and_never_decodes_json() -> io::Result<()> {
    let dir = TempDir::new()?;
    let script = script(
        &dir,
        if cfg!(windows) {
            "set /p q=\ntype frames"
        } else {
            "cat >/dev/null\ncat frames"
        },
    )?;
    let s = open(&script, &dir)?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    for literal in [
        "{ let a = 3; }",
        r#"{"price":42}"#,
        r#"{"type":"turn.completed"}"#,
        &format!("{}🧭甲\r\n{}", "x".repeat(8191), "文".repeat(100_000)),
    ] {
        fs::write(dir.0.join("frames"), literal)?;
        send(&s, prompt("hello"))?;
        assert!(matches!(next(&s)?, E::TurnStarted { .. }));
        let mut text = String::new();
        loop {
            match next(&s)? {
                E::TextDelta(s) => {
                    assert!(s.len() <= 8192);
                    text.push_str(&s)
                }
                E::TurnCompleted { .. } => break,
                event => panic!("unexpected {event:?}"),
            }
        }
        assert_eq!(text, literal);
    }
    send(&s, C::Shutdown)?;
    assert_eq!(next(&s)?, E::Disconnected(None));
    Ok(())
}

#[test]
fn diagnostics_never_echo_child_payloads() -> io::Result<()> {
    let dir = TempDir::new()?;
    let secret = "apiKey=FAKE_SENTINEL_WAVE7 Bearer sk-secret-123 https://invalid.test/?token=xyz";
    let exit = if cfg!(windows) { "exit /b 2" } else { "exit 2" };
    let mut profile = script(&dir, &format!("echo {secret} 1>&2\n{exit}"))?;
    let report = HarnessRegistry::with_builtins().probe_profile(&profile);
    assert_eq!(report.code, ProbeCode::Exit(Some(2)));
    assert_eq!(report.version, None);
    assert!(!format!("{report:?}").contains(secret));
    let s = open(&profile, &dir)?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    send(&s, prompt("hello"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert!(matches!(
        next(&s)?,
        E::Error(AiError::ProcessExit(Some(2)) | AiError::Communication)
    ));
    drop(s);
    fs::write(
        dir.0.join("error"),
        format!("{}\n", json!({"id":1,"error":{"code":-1,"message":secret}})),
    )?;
    let reply = if cfg!(windows) {
        "set /p q=\ntype error"
    } else {
        "read -r q\ncat error"
    };
    profile = script(&dir, &format!("echo {secret} 1>&2\n{reply}"))?;
    for protocol in [ProtocolKind::Acp, ProtocolKind::AppServerJsonl] {
        profile.protocol = protocol;
        let s = open(&profile, &dir)?;
        assert_eq!(next(&s)?, E::Error(AiError::InitializationFailed));
        let display = AiError::InitializationFailed.to_string();
        assert!(!display.contains(secret));
        assert!(!display.contains(has_cjk));
        assert_eq!(next(&s)?, E::Disconnected(None));
    }
    Ok(())
}

#[test]
fn acp_idle_peer_eof_delivers_terminal_events_and_closes_receiver() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
!no-holder
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"list":{}}}}}
>
{"id":2,"result":{"sessionId":"idle"}}
>
!exit
"#,
    )?;
    assert!(matches!(next(&s)?, E::Connected { session_id, .. } if session_id == "idle"));
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    assert!(s.pid().is_some());
    // The list request synchronizes EOF after connection without starting a turn.
    send(&s, C::ListSessions)?;
    assert_eq!(next(&s)?, E::Error(AiError::ProcessExit(Some(0))));
    assert_eq!(next(&s)?, E::Disconnected(None));
    assert_eq!(
        events(&s).recv_timeout(Duration::from_secs(5)),
        Err(crossbeam_channel::RecvTimeoutError::Disconnected)
    );
    assert_eq!(s.pid(), None);
    assert_eq!(s.send(C::ListSessions), Err(AiError::Disconnected));
    Ok(())
}

const ACP_EVENT_CAPACITY: usize = 128;
const ACP_BURST_COUNT: usize = 2 * ACP_EVENT_CAPACITY;
const ACP_EXIT_UPDATE_COUNT: usize = ACP_EVENT_CAPACITY + 2;
const ACP_CONTROL_DEADLINE: Duration = Duration::from_millis(100);
const ACP_ACTIVE_STEPS: &str = r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"list":{}}}}}
>
{"id":2,"result":{"sessionId":"active"}}
>
{"method":"session/update","params":{"sessionId":"active","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"started"}}}}
"#;

fn acp_command_updates(count: usize) -> String {
    use std::fmt::Write as _;

    let mut updates = String::new();
    for index in 0..count {
        let event = json!({
            "method": "session/update",
            "params": {
                "sessionId": "active",
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [{"name": format!("command{index}")}]
                }
            }
        });
        writeln!(updates, "{event}").expect("write to String");
    }
    updates
}

fn wait_for_acp_event_queue(s: &LiveSession) -> io::Result<()> {
    begin_tool_turn(s)?;
    assert_eq!(next(s)?, E::TextDelta("started".into()));
    let events = events(s);
    assert_eq!(events.capacity(), Some(ACP_EVENT_CAPACITY));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !events.is_full() {
        assert!(
            Instant::now() < deadline,
            "peer updates filled only {} of {ACP_EVENT_CAPACITY} event slots",
            events.len()
        );
        std::thread::yield_now();
    }
    Ok(())
}

fn assert_acp_command_update(event: E, index: usize) {
    let E::CommandsUpdated(commands) = event else {
        panic!("expected command update {index}, got {event:?}");
    };
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, format!("command{index}"));
}

#[test]
fn acp_active_exit_reaps_inherited_pipes_and_delivers_terminal_events_in_order() -> io::Result<()> {
    let dir = TempDir::new()?;
    let updates = acp_command_updates(ACP_EVENT_CAPACITY);
    let steps = format!("{ACP_ACTIVE_STEPS}{updates}>\n!exit\n");
    let s = peer(&dir, DshHarness.default_profile(), &steps)?;
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.0.join("lease"))?;
    assert!(lease.try_lock().is_err());
    wait_for_acp_event_queue(&s)?;
    let events = events(&s);
    // Let the launcher exit with the inherited pipes still open and the sink full.
    send(&s, C::ListSessions)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.pid().is_some() || lease.try_lock().is_err() {
        assert!(
            Instant::now() < deadline,
            "active reaping did not release the process tree"
        );
        std::thread::yield_now();
    }
    assert!(events.is_full());
    for index in 0..ACP_EVENT_CAPACITY {
        assert_acp_command_update(next(&s)?, index);
    }
    assert_eq!(next(&s)?, E::Error(AiError::ProcessExit(Some(0))));
    assert_eq!(next(&s)?, E::Disconnected(None));
    assert_eq!(
        events.recv_timeout(Duration::from_secs(5)),
        Err(crossbeam_channel::RecvTimeoutError::Disconnected)
    );
    assert_eq!(s.pid(), None);
    Ok(())
}

#[test]
fn acp_audit_regression_cancel_reaches_peer_while_event_queue_is_full() -> io::Result<()> {
    let dir = TempDir::new()?;
    fs::write(dir.0.join("updates"), acp_command_updates(ACP_BURST_COUNT))?;
    let steps = format!(
        r#"{ACP_ACTIVE_STEPS}
!burst
>
!mark cancel-logged
!join-burst
{{"id":3,"result":{{"stopReason":"cancelled"}}}}
"#
    );
    let s = peer(&dir, DshHarness.default_profile(), &steps)?;
    wait_for_acp_event_queue(&s)?;
    let pid = s.pid().expect("live Dsh peer");
    let marker = dir.0.join("cancel-logged");
    assert!(!marker.try_exists()?);

    let started = Instant::now();
    s.cancel_turn();
    let mut acknowledged = marker.try_exists()?;
    while !acknowledged && started.elapsed() < ACP_CONTROL_DEADLINE {
        std::thread::yield_now();
        acknowledged = marker.try_exists()?;
    }
    let elapsed = started.elapsed();
    let queued = events(&s).len();
    eprintln!(
        "Dsh cancel to peer acknowledgment {elapsed:?} (acknowledged={acknowledged}, queued={queued}/{ACP_EVENT_CAPACITY}, burst={ACP_BURST_COUNT})"
    );
    assert!(acknowledged && elapsed < ACP_CONTROL_DEADLINE);
    assert_eq!(queued, ACP_EVENT_CAPACITY);
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[2]["method"], "session/prompt");
    assert_eq!(
        frames[3],
        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"active"}})
    );

    for index in 0..ACP_BURST_COUNT {
        assert_acp_command_update(next(&s)?, index);
    }
    assert_eq!(next(&s)?, E::TurnCancelled);
    assert_eq!(s.pid(), Some(pid));
    verify_teardown(&dir, s)
}

#[test]
fn acp_audit_regression_reaps_launcher_and_holder_while_event_queue_is_full() -> io::Result<()> {
    let dir = TempDir::new()?;
    fs::write(
        dir.0.join("updates"),
        acp_command_updates(ACP_EXIT_UPDATE_COUNT),
    )?;
    let steps =
        format!("{ACP_ACTIVE_STEPS}!write-updates\n!mark updates-written\n!wait-exit\n!exit\n");
    let s = peer(&dir, DshHarness.default_profile(), &steps)?;
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.0.join("lease"))?;
    assert!(lease.try_lock().is_err());
    wait_for_acp_event_queue(&s)?;
    let written = dir.0.join("updates-written");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !written.try_exists()? {
        assert!(Instant::now() < deadline, "peer did not flush the burst");
        std::thread::yield_now();
    }
    assert!(events(&s).is_full());
    assert!(s.pid().is_some());

    let started = Instant::now();
    fs::File::create(dir.0.join("exit-go"))?;
    let mut reaped = s.pid().is_none() && lease.try_lock().is_ok();
    while !reaped && started.elapsed() < ACP_CONTROL_DEADLINE {
        std::thread::yield_now();
        reaped = s.pid().is_none() && lease.try_lock().is_ok();
    }
    let elapsed = started.elapsed();
    let queued = events(&s).len();
    eprintln!(
        "Dsh exit trigger to PID cleared and descendant lease acquired {elapsed:?} (reaped={reaped}, queued={queued}/{ACP_EVENT_CAPACITY}, written={ACP_EXIT_UPDATE_COUNT})"
    );
    assert!(reaped && elapsed < ACP_CONTROL_DEADLINE);
    assert_eq!(queued, ACP_EVENT_CAPACITY);

    for index in 0..ACP_EXIT_UPDATE_COUNT {
        assert_acp_command_update(next(&s)?, index);
    }
    assert_eq!(next(&s)?, E::Error(AiError::ProcessExit(Some(0))));
    assert_eq!(next(&s)?, E::Disconnected(None));
    assert_eq!(
        events(&s).recv_timeout(Duration::from_secs(5)),
        Err(crossbeam_channel::RecvTimeoutError::Disconnected)
    );
    assert_eq!(s.pid(), None);
    Ok(())
}

#[test]
fn agy_load_config_updates_and_pid_until_explicit_shutdown() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        AgyHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}
>
{"id":2,"result":{"sessionId":"one","availableCommands":[{"name":"read"}],"modes":{"currentModeId":"a","availableModes":[{"id":"a"},{"id":"b"}]}}}
{"method":"session/update","params":{"sessionId":"one","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"model","currentValue":"A","options":[{"value":"A"}]}]}}}
{"method":"session/update","params":{"sessionId":"one","update":{"sessionUpdate":"current_mode_update","currentModeId":"b"}}}
{"method":"session/update","params":{"sessionId":"one","update":{"sessionUpdate":"usage_update","used":7,"size":10}}}
>
{"id":3,"error":{"code":-32603,"message":"apiKey=FAKE_SENTINEL_WAVE7"}}
>
{"id":4,"result":{}}
>
{"id":5,"result":{"sessionId":"three"}}
"#,
    )?;
    assert!(
        matches!(next(&s)?,E::Connected{capabilities,..} if capabilities.supports_resume_session)
    );
    assert!(matches!(next(&s)?, E::ConfigOptionsUpdated(_)));
    assert!(matches!(next(&s)?,E::CommandsUpdated(c) if c[0].name=="read"));
    assert!(matches!(next(&s)?,E::ConfigOptionsUpdated(o) if o.len()==2));
    assert!(matches!(next(&s)?,E::ConfigOptionsUpdated(o) if o[1].current_value=="b"));
    assert!(matches!(next(&s)?,E::UsageUpdated(u) if u.used_tokens==7));
    send(&s, prompt("fail"))?;
    assert_eq!(next(&s)?, E::Error(AiError::TurnFailed));
    for (cmd, sid) in [
        (
            C::ResumeSession {
                session_id: "two".into(),
            },
            "two",
        ),
        (C::NewSession, "three"),
    ] {
        send(&s, cmd)?;
        assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id==sid));
        assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
        assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    }
    let t = trace(&dir, &s)?;
    assert_eq!(t[3]["method"], "session/load");
    assert_eq!(t[4]["method"], "session/new");
    assert_eq!(fs::read_to_string(dir.0.join("args"))?, "acp");
    send(&s, C::Shutdown)?;
    assert_eq!(next(&s)?, E::Disconnected(None));
    assert_eq!(s.pid(), None);
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.0.join("lease"))?;
    assert!(lock.try_lock().is_ok());
    Ok(())
}

#[test]
fn raw_cancel_with_backpressure_then_reuse() -> io::Result<()> {
    let dir = TempDir::new()?;
    let code = if cfg!(windows) {
        "set /p q=\ntype frames\nif exist marker exit /b 0\n:loop\ngoto loop"
    } else {
        "cat >/dev/null\ncat frames\nif [ ! -f marker ]; then sleep 20; fi"
    };
    let p = script(&dir, code)?;
    let s = open(&p, &dir)?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    assert_eq!(s.pid(), None);
    fs::write(dir.0.join("frames"), vec![b'x'; 2 * 1024 * 1024])?;
    send(&s, prompt("first"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert!(matches!(next(&s)?, E::TextDelta(_)));
    assert!(s.pid().is_some());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !events(&s).is_full() {
        assert!(
            Instant::now() < deadline,
            "raw output did not fill the event queue"
        );
        std::thread::yield_now();
    }
    s.cancel_turn();
    let mut count = 0;
    loop {
        match next(&s)? {
            E::TurnCancelled => break,
            E::TextDelta(_) => count += 1,
            other => panic!("{other:?}"),
        }
    }
    assert!(count < 256);
    assert_eq!(s.pid(), None);
    fs::write(dir.0.join("frames"), "reused")?;
    fs::write(dir.0.join("marker"), [])?;
    send(&s, prompt("second"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert_eq!(next(&s)?, E::TextDelta("reused".into()));
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    assert_eq!(s.pid(), None);
    Ok(())
}

#[test]
fn acp_fences_early_updates_and_delayed_config_and_list_across_reopen() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        AgyHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{}}}}}
>
{"id":2,"result":{"sessionId":"old","configOptions":[{"id":"model","currentValue":"before","options":[{"value":"after"}]}]}}
>
>
>
{"method":"session/update","params":{"sessionId":"old","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"STALE_OLD"}]}}}
{"method":"session/update","params":{"sessionId":"new","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"fresh"}]}}}
{"method":"session/update","params":{"update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"untagged"}]}}}
{"id":5,"result":{"sessionId":"new","configOptions":[{"id":"model","currentValue":"A","options":[{"value":"B"}]}]}}
{"id":3,"result":{"configOptions":[{"id":"STALE"}]}}
{"id":4,"error":{"message":"STALE"}}
>
>
{"id":7,"result":{"sessionId":"new","availableCommands":[{"name":"reopened"}]}}
{"id":6,"result":{"configOptions":[{"id":"STALE_SAME_ID"}]}}
>
{"id":8,"error":{"message":"apiKey=FAKE_SENTINEL_WAVE7"}}
"#,
    )?;
    assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id=="old"));
    assert!(matches!(next(&s)?, E::ConfigOptionsUpdated(_)));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    send(&s, set("model", "after"))?;
    send(&s, C::ListSessions)?;
    send(&s, C::NewSession)?;
    assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id=="new"));
    assert!(matches!(next(&s)?,E::ConfigOptionsUpdated(o) if o[0].current_value=="A"));
    assert!(matches!(next(&s)?,E::CommandsUpdated(c) if c.len()==1 && c[0].name=="fresh"));
    send(&s, set("model", "B"))?;
    send(
        &s,
        C::ResumeSession {
            session_id: "new".into(),
        },
    )?;
    assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id=="new"));
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert!(matches!(next(&s)?,E::CommandsUpdated(c) if c.len()==1 && c[0].name=="reopened"));
    send(&s, prompt("rejected before acceptance"))?;
    assert_eq!(next(&s)?, E::Error(AiError::TurnFailed));
    verify_teardown(&dir, s)
}

#[test]
fn acp_busy_setting_and_failed_list_leave_stream_live() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"list":{}}}}}
>
{"id":2,"result":{"sessionId":"s","configOptions":[{"id":"model","currentValue":"a","options":[{"value":"b"}]}]}}
>
{"id":3,"error":{"message":"token=xyz"}}
>
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"before"}}}}
>
{"id":5,"error":{"message":"token=xyz"}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"already","status":"completed","content":[{"type":"diff","path":"done.typ","applied":true,"newText":"applied"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"after"}}}}
{"id":4,"result":{"stopReason":"end_turn"}}
"#,
    )?;
    for _ in 0..3 {
        next(&s)?;
    }
    send(&s, set("model", "b"))?;
    assert_eq!(
        next(&s)?,
        E::CommandError {
            option_id: Some("model".into()),
            message: AiError::ConfigRejected
        }
    );
    send(&s, prompt("stream"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    assert_eq!(next(&s)?, E::TextDelta("before".into()));
    send(&s, set("model", "b"))?;
    assert!(
        matches!(next(&s)?,E::CommandError{option_id:Some(id),message:AiError::TurnBusy} if id=="model")
    );
    send(&s, C::ListSessions)?;
    assert!(matches!(
        next(&s)?,
        E::CommandError {
            option_id: None,
            message: AiError::RequestFailed
        }
    ));
    assert!(matches!(next(&s)?, E::ToolActivity { done: true, .. }));
    assert_eq!(
        next(&s)?,
        E::FileEdited(Box::new(FileEditRecord {
            path: "done.typ".into(),
            old_text: None,
            new_text: Some("applied".into()),
            unified_diff: None,
            created: true,
        }))
    );
    assert_eq!(next(&s)?, E::TextDelta("after".into()));
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    verify_teardown(&dir, s)
}

#[test]
fn codex_empty_catalog_typed_ids_and_patch_completion() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        ask(CodexHarness.default_profile()),
        r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[{"skills":[{"name":"disabled","enabled":false}]}]}}
{"id":5,"result":{"requirements":{"allowedSandboxModes":[]}}}
{"id":4,"result":{"thread":{"id":"t"}}}
>
{"id":6,"result":{"turn":{"id":"a"}}}
{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"t","turnId":"a","command":"first"}}
{"id":"7","method":"item/commandExecution/requestApproval","params":{"threadId":"t","turnId":"a","command":"second"}}
>
>
{"method":"item/fileChange/patchUpdated","params":{"threadId":"t","turnId":"a","itemId":"f","changes":[{"path":"ignore.typ","applied":true,"newText":"ignore"},{"path":"file.typ","kind":{"type":"update"},"diff":"@@ -5 +5 @@\n-old\n+new\n"}]}}
{"method":"item/agentMessage/delta","params":{"threadId":"t","delta":"ok"}}
{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"f","type":"fileChange","status":"completed","changes":[{"path":"file.typ","kind":{"type":"update"},"diff":"@@ -5 +5 @@\n-old\n+new\n"}]}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","status":"completed"}}}
"#,
    )?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    send(&s, prompt("hello"))?;
    assert!(matches!(next(&s)?, E::TurnStarted { .. }));
    let E::ApprovalRequested(num) = next(&s)? else {
        panic!("numeric")
    };
    let E::ApprovalRequested(string) = next(&s)? else {
        panic!("string")
    };
    assert_ne!(num.request_id, string.request_id);
    send(&s, set("model", "m"))?;
    assert!(
        matches!(next(&s)?,E::CommandError{option_id:Some(id),message:AiError::TurnBusy} if id=="model")
    );
    for (req, value) in [(string, "decline"), (num, "accept")] {
        send(
            &s,
            C::RespondApproval {
                request_id: req.request_id,
                option_id: value.into(),
            },
        )?;
    }
    let diff = "@@ -5 +5 @@\n-old\n+new\n";
    assert!(
        matches!(tool_snapshot(&s, "f", false)?, E::ToolActivity { diff: Some(preview), .. } if preview.contains(diff.trim_end()))
    );
    assert_eq!(next(&s)?, E::TextDelta("ok".into()));
    tool_snapshot(&s, "f", true)?;
    assert_eq!(
        next(&s)?,
        E::FileEdited(Box::new(FileEditRecord {
            path: "file.typ".into(),
            old_text: None,
            new_text: None,
            unified_diff: Some(diff.into()),
            created: false,
        }))
    );
    assert!(matches!(next(&s)?, E::TurnCompleted { .. }));
    let t = trace(&dir, &s)?;
    assert_eq!(t[7], json!({"id":"7","result":{"decision":"decline"}}));
    assert_eq!(t[8], json!({"id":7,"result":{"decision":"accept"}}));
    verify_teardown(&dir, s)
}

#[test]
fn codex_managed_policy_is_the_only_mode_source() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        CodexHarness.default_profile(),
        r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{"requirements":{"allowedSandboxModes":["read-only"]}}}
{"id":4,"result":{"thread":{"id":"locked"},"sandbox":{"type":"readOnly"}}}
>
{"id":6,"error":{"message":"token=xyz"}}
"#,
    )?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    let E::ConfigOptionsUpdated(options) = next(&s)? else {
        panic!("managed options")
    };
    assert_eq!(options.len(), 1);
    assert_eq!(options[0].category, ConfigCategory::Mode);
    assert_eq!(options[0].name, ConfigName::Mode);
    assert_eq!(options[0].choices.len(), 1);
    assert_eq!(options[0].choices[0].value, "read-only");
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    send(&s, set("mode", "workspace-write"))?;
    assert!(
        matches!(next(&s)?,E::CommandError{option_id:Some(id),message:AiError::UnknownOption} if id=="mode")
    );
    send(&s, prompt("rejected"))?;
    assert_eq!(next(&s)?, E::Error(AiError::TurnStartFailed));
    let t = trace(&dir, &s)?;
    assert_eq!(t[6]["params"]["sandboxPolicy"]["type"], "readOnly");
    verify_teardown(&dir, s)
}

#[test]
fn acp_rejected_switches_preserve_session_despite_late_list_errors() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{},"list":{}}}}}
>
{"id":2,"result":{"sessionId":"original"}}
>
{"method":"session/update","params":{"sessionId":"discard","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"stale"}]}}}
{"id":3,"error":{"code":-32603,"message":"token=private"}}
>
>
{"method":"session/update","params":{"sessionId":"original","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"first"}}}}
{"id":4,"error":{"code":-32603,"message":"apiKey=private"}}
{"id":5,"result":{"stopReason":"end_turn"}}
>
{"id":6,"error":{"code":-32603,"message":"Bearer private"}}
>
>
{"method":"session/update","params":{"sessionId":"original","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"second"}}}}
{"id":7,"error":{"code":-32603,"message":"apiKey=private"}}
{"id":8,"result":{"stopReason":"end_turn"}}
"#,
    )?;
    assert!(matches!(next(&s)?, E::Connected{session_id,..} if session_id=="original"));
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    for (command, reply) in [
        (C::NewSession, "first"),
        (
            C::ResumeSession {
                session_id: "missing".into(),
            },
            "second",
        ),
    ] {
        send(&s, command)?;
        assert_eq!(next(&s)?, E::SessionSwitchFailed(AiError::SwitchFailed));
        send(&s, C::ListSessions)?;
        send(&s, prompt("continue"))?;
        assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
        assert_eq!(next(&s)?, E::TextDelta(reply.into()));
        assert_eq!(
            next(&s)?,
            E::CommandError {
                option_id: None,
                message: AiError::RequestFailed
            }
        );
        assert_eq!(
            next(&s)?,
            E::TurnCompleted {
                session_id: Some("original".into())
            }
        );
    }
    let frames = trace(&dir, &s)?;
    assert_eq!(frames[2]["method"], "session/new");
    assert_eq!(frames[5]["method"], "session/resume");
    assert_eq!(frames[5]["params"]["sessionId"], "missing");
    for i in [4, 7] {
        assert_eq!(frames[i]["method"], "session/prompt");
        assert_eq!(frames[i]["params"]["sessionId"], "original");
    }
    verify_teardown(&dir, s)
}

#[test]
fn codex_rejected_switches_preserve_thread_despite_late_list_errors() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        CodexHarness.default_profile(),
        r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{"requirements":{}}}
{"id":4,"result":{"thread":{"id":"original"}}}
>
>
{"id":6,"error":{"message":"token=private"}}
{"id":7,"error":{"message":"apiKey=private"}}
>
{"id":8,"result":{"turn":{"id":"first"}}}
{"method":"turn/completed","params":{"threadId":"original","turn":{"id":"first","status":"completed"}}}
>
>
{"id":9,"error":{"message":"token=private"}}
{"id":10,"error":{"message":"Bearer private"}}
>
{"id":11,"result":{"turn":{"id":"second"}}}
{"method":"turn/completed","params":{"threadId":"original","turn":{"id":"second","status":"completed"}}}
"#,
    )?;
    assert!(matches!(next(&s)?, E::Connected{session_id,..} if session_id=="original"));
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    for (command, id) in [
        (C::NewSession, "first"),
        (
            C::ResumeSession {
                session_id: "missing".into(),
            },
            "second",
        ),
    ] {
        // The list RPC fails while the switch is already pending.
        send(&s, C::ListSessions)?;
        send(&s, command)?;
        assert_eq!(
            next(&s)?,
            E::CommandError {
                option_id: None,
                message: AiError::RequestFailed
            }
        );
        assert_eq!(next(&s)?, E::SessionSwitchFailed(AiError::SwitchFailed));
        send(&s, prompt("continue"))?;
        assert_eq!(
            next(&s)?,
            E::TurnStarted {
                turn_id: Some(id.into())
            }
        );
        assert_eq!(
            next(&s)?,
            E::TurnCompleted {
                session_id: Some("original".into())
            }
        );
    }
    let frames = trace(&dir, &s)?;
    assert_eq!(frames[7]["method"], "thread/start");
    assert_eq!(frames[10]["method"], "thread/resume");
    assert_eq!(frames[10]["params"]["threadId"], "missing");
    for i in [8, 11] {
        assert_eq!(frames[i]["method"], "turn/start");
        assert_eq!(frames[i]["params"]["threadId"], "original");
    }
    verify_teardown(&dir, s)
}

#[test]
fn acp_cancel_before_first_update_preserves_pid_and_session() -> io::Result<()> {
    let dir = TempDir::new()?;
    // The peer waits for the cancel notification before replying to the prompt.
    let s = peer(
        &dir,
        AgyHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}
>
{"id":2,"result":{"sessionId":"quiet"}}
>
>
{"id":3,"result":{"stopReason":"cancelled"}}
>
{"method":"session/update","params":{"sessionId":"quiet","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"ok"}}}}
{"id":4,"result":{"stopReason":"end_turn"}}
"#,
    )?;
    assert!(matches!(next(&s)?,E::Connected{session_id,..} if session_id=="quiet"));
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    send(&s, prompt("silent"))?;
    send(&s, C::CancelTurn)?;
    assert_eq!(next(&s)?, E::TurnCancelled);
    send(&s, prompt("again"))?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    assert_eq!(next(&s)?, E::TextDelta("ok".into()));
    assert_eq!(
        next(&s)?,
        E::TurnCompleted {
            session_id: Some("quiet".into())
        }
    );
    let frames = trace(&dir, &s)?;
    assert_eq!(frames[2]["method"], "session/prompt");
    assert_eq!(
        frames[3],
        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"quiet"}})
    );
    assert_eq!(frames[4]["method"], "session/prompt");
    assert_eq!(frames[4]["params"]["sessionId"], "quiet");
    verify_teardown(&dir, s)
}
