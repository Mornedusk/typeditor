use super::*;
use crate::{ChatContextItem, ChatEvent, DetectedInstallation, HarnessCapabilities, ProtocolKind};
use std::{
    env, fs, io,
    path::PathBuf,
    time::{Duration, Instant},
};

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
    fn start_turn(&self, _: &HarnessProfile, _: ChatTurnRequest) -> Result<RunningTurn, String> {
        Err("测试适配器未连接".into())
    }
    fn probe(&self, _: &HarnessProfile) -> ProbeReport {
        probe::unavailable("测试适配器未连接")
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
    assert_eq!(registry.probe_profile(&profile).message, "测试适配器未连接");
    profile.enabled = false;
    assert_eq!(registry.probe_profile(&profile), probe::disabled());
    profile.enabled = true;
    profile.adapter_id = "missing".into();
    assert!(!registry.probe_profile(&profile).available);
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
    assert_eq!(
        registry.discover_catalog(&profile),
        crate::DiscoveredCatalog::default()
    );
    let report = registry.probe_profile(&profile);
    assert!(!report.available && report.resolved_path.is_none() && report.version.is_none());
    assert!(report.message.contains("已禁用"));
    assert_eq!(CustomHarness.probe(&profile), report);
    assert!(registry.start_turn(&profile, request(&temp)).is_err());
    assert!(CustomHarness.start_turn(&profile, request(&temp)).is_err());
    assert!(!marker.try_exists()?);

    // Positive control: the same script, path and workdir must really run.
    profile.enabled = true;
    let report = registry.probe_profile(&profile);
    assert!(report.available, "{report:?}");
    assert_eq!(fs::read_to_string(&marker)?.trim(), "invoked");
    Ok(())
}

#[test]
fn builtin_metadata_and_defaults_are_available_without_detection() {
    use ThinkingEffort::{High, Low, Medium, XHigh};
    let registry = HarnessRegistry::with_builtins();
    let identities: Vec<_> = registry
        .adapters()
        .iter()
        .map(|a| (a.id(), a.display_name(), a.icon_id(), a.protocol()))
        .collect();
    assert_eq!(
        identities,
        [
            ("codex", "Codex", "harness-codex", ProtocolKind::Cli),
            ("dsh", "DSH", "harness-dsh", ProtocolKind::Cli),
            (
                "agy",
                "Antigravity (AGY)",
                "harness-agy",
                ProtocolKind::StreamJson
            ),
            (
                "custom",
                "自定义 Harness",
                "harness-custom",
                ProtocolKind::Cli
            ),
        ]
    );
    let profiles = registry.default_profiles();
    assert_eq!(profiles.len(), 3);
    for (profile, adapter) in profiles.iter().zip(registry.adapters()) {
        assert!(profile.builtin && profile.enabled);
        assert_eq!(profile.id, adapter.id());
        assert_eq!(profile.adapter_id, adapter.id());
        assert_eq!(profile.protocol, adapter.protocol());
        assert_eq!(profile.icon_id, adapter.icon_id());
        assert!(profile.executable_path.is_none());
        let caps = adapter.capabilities();
        assert_eq!(caps.supports_acp, profile.protocol == ProtocolKind::Acp);
        assert_eq!(caps.supported_protocols, [adapter.protocol()]);
        assert!(caps.supports_model_selection);
        assert_eq!(caps.supports_fast_mode, adapter.id() == "codex");
        assert!(caps.supports_thinking_effort);
        assert_eq!(
            caps.supports_thinking_effort,
            caps.supported_efforts.contains(&profile.effort)
        );
        assert!(profile.default_model.is_empty());
    }
    assert_eq!(
        CodexHarness.capabilities().supported_efforts,
        [Low, Medium, High, XHigh]
    );
    assert_eq!(
        DshHarness.capabilities().supported_efforts,
        [Low, Medium, High, XHigh]
    );
    let caps = CustomHarness.capabilities();
    assert!(caps.supports_acp);
    assert!(caps.supports_model_selection);
    assert_eq!(
        caps.supported_protocols,
        [
            ProtocolKind::Cli,
            ProtocolKind::Acp,
            ProtocolKind::AppServerJsonl,
            ProtocolKind::StreamJson
        ]
    );
    assert!(!caps.supports_fast_mode && !caps.supports_thinking_effort);
    assert_eq!(
        AgyHarness.capabilities().supported_efforts,
        [Low, Medium, High, XHigh]
    );
    assert!(CustomHarness.detect().is_none());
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
    custom.protocol = ProtocolKind::StreamJson;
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
        for path in [
            PathBuf::new(),
            dir.clone(),
            dir.join("missing-harness-9999.exe"),
        ] {
            profile.executable_path = Some(path);
            let report = registry.probe_profile(&profile);
            assert!(!report.available);
            assert!(report.version.is_none());
            assert!(!report.message.is_empty());
        }
    }
    assert!(
        !registry
            .probe_profile(&CustomHarness.default_profile())
            .available
    );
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
    assert!(!registry.probe_profile(&profile).available);
    profile.working_dir = Some(env::current_dir()?);
    let report = registry.probe_profile(&profile);
    assert!(report.available, "{report:?}");
    assert_eq!(report.resolved_path.as_ref(), Some(&rustc));
    assert!(report.version.is_some_and(|v| v.starts_with("rustc ")));
    Ok(())
}

#[test]
fn dsh_help_fallback_is_not_reported_as_a_version() -> std::io::Result<()> {
    // libtest accepts --help but rejects --version. No user CLI or account needed.
    let mut profile = DshHarness.default_profile();
    profile.executable_path = Some(env::current_exe()?);
    assert!(!CodexHarness.probe(&profile).available);
    let report = DshHarness.probe(&profile);
    assert!(report.available, "{report:?}");
    assert!(report.version.is_none());
    assert!(report.message.contains("帮助"));
    Ok(())
}

#[test]
fn zero_timeout_never_starts_a_probe() -> std::io::Result<()> {
    let report = probe::probe_binary(&env::current_exe()?, &["--help"], Duration::ZERO);
    assert!(!report.available);
    assert!(report.message.contains("超时"));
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
    assert!(report.message.contains("超时"), "{report:?}");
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
    assert_eq!(version.version.as_deref(), Some("tool-2.1"));
    let error = check(failure);
    assert!(!error.available);
    assert_eq!(error.version, None);
    assert!(!error.message.contains("private-error"));
    Ok(())
}

fn request(dir: &TempDir) -> ChatTurnRequest {
    ChatTurnRequest {
        prompt: "请解释选区 & echo injected".into(),
        contexts: vec![ChatContextItem {
            path: Some("06-gauss.typ".into()),
            label: "选区".into(),
            line_range: Some((9, 10)),
            content: "甲\r\n乙".into(),
        }],
        project_root: dir.0.clone(),
        model: "local-model".into(),
        effort: ThinkingEffort::XHigh,
        fast_mode: true,
        session_id: None,
    }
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
    fs::write(&program, code)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
    }
    let mut profile = CustomHarness.default_profile();
    profile.executable_path = Some(program);
    Ok(profile)
}

fn start(profile: &HarnessProfile, req: ChatTurnRequest) -> io::Result<RunningTurn> {
    HarnessRegistry::with_builtins()
        .start_turn(profile, req)
        .map_err(io::Error::other)
}

fn next(turn: &RunningTurn) -> io::Result<ChatEvent> {
    turn.events
        .recv_timeout(Duration::from_secs(5))
        .map_err(io::Error::other)
}

#[test]
fn invocation_matches_local_cli_flags_and_preserves_input() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut req = request(&dir);
    assert_eq!(
        runner::prompt(&req),
        "请解释选区 & echo injected\n\n引用 · 选区 · 06-gauss.typ:L9-10\n「甲\r\n乙」"
    );
    req.session_id = Some("session-1".into());
    let args = |adapter: &dyn HarnessAdapter,
                configure: fn(
        &mut std::process::Command,
        &HarnessProfile,
        &ChatTurnRequest,
    ) -> Result<(), String>| {
        let mut cmd = std::process::Command::new(adapter.id());
        let mut profile = adapter.default_profile();
        profile.extra_args = vec!["two words".into()];
        assert!(configure(&mut cmd, &profile, &req).is_ok());
        cmd.get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        args(&CodexHarness, codex::configure),
        [
            "exec",
            "--service-tier",
            "fast",
            "--sandbox",
            "read-only",
            "resume",
            "--json",
            "--skip-git-repo-check",
            "--effort",
            "xhigh",
            "--model",
            "local-model",
            "two words",
            "--",
            "session-1",
            "-"
        ]
    );
    assert_eq!(
        args(&AgyHarness, agy::configure),
        [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--mode",
            "plan",
            "--effort",
            "xhigh",
            "--model",
            "local-model",
            "--conversation",
            "session-1",
            "two words"
        ]
    );
    assert_eq!(args(&CustomHarness, custom::configure), ["two words"]);
    Ok(())
}

#[test]
fn script_streams_before_exit_and_reports_the_real_session() -> io::Result<()> {
    let dir = TempDir::new()?;
    #[cfg(windows)]
    let code = r#"set /p q=
echo {"type":"session","sessionId":"abc"}
echo {"type":"thinking_delta","text":"summary"}
:wait
if not exist proceed goto wait
echo {"type":"text","text":"hello"}
echo {"type":"final","text":"hello","sessionId":"abc"}"#;
    #[cfg(unix)]
    let code = r#"cat >/dev/null
echo '{"type":"session","sessionId":"abc"}'
echo '{"type":"thinking_delta","text":"summary"}'
while [ ! -f proceed ]; do sleep 0.01; done
echo '{"type":"text","text":"hello"}'
echo '{"type":"final","text":"hello","sessionId":"abc"}'"#;
    let mut profile = script(&dir, code)?;
    profile.protocol = ProtocolKind::StreamJson;
    let turn = start(&profile, request(&dir))?;
    assert_eq!(next(&turn)?, ChatEvent::Started { session_id: None });
    assert_eq!(next(&turn)?, ChatEvent::ThinkingDelta("summary".into()));
    fs::write(dir.0.join("proceed"), [])?;
    assert_eq!(next(&turn)?, ChatEvent::TextDelta("hello".into()));
    assert_eq!(
        next(&turn)?,
        ChatEvent::Completed {
            session_id: Some("abc".into())
        }
    );
    assert!(turn.events.recv_timeout(Duration::from_secs(1)).is_err());
    Ok(())
}

#[test]
fn malformed_json_and_nonzero_exit_are_terminal_failures() -> io::Result<()> {
    let dir = TempDir::new()?;
    for (code, expected) in [
        ("echo {broken", "JSON"),
        (
            if cfg!(windows) {
                "echo no-access 1>&2\nexit /b 7"
            } else {
                "echo no-access >&2\nexit 7"
            },
            "退出码 7",
        ),
    ] {
        let mut profile = script(&dir, code)?;
        profile.protocol = ProtocolKind::StreamJson;
        let turn = start(&profile, request(&dir))?;
        assert!(matches!(next(&turn)?, ChatEvent::Started { .. }));
        let failure = next(&turn)?;
        assert!(
            matches!(&failure, ChatEvent::Failed(msg) if msg.contains(expected)),
            "{failure:?}"
        );
        assert!(turn.events.recv_timeout(Duration::from_secs(1)).is_err());
    }
    Ok(())
}

#[test]
fn cancel_and_drop_kill_descendants_even_when_stdin_is_blocked() -> io::Result<()> {
    let exe = env::current_exe()?;
    let fixture = "adapters::probe::tests::inherited_pipes_are_released_with_the_tree";
    #[cfg(windows)]
    let code = format!(
        "set TYPEDITOR_PROBE_TEST_ROLE=sleeping\n\"{}\" --exact {fixture} --nocapture",
        exe.display()
    );
    #[cfg(unix)]
    let code = format!(
        "export TYPEDITOR_PROBE_TEST_ROLE=sleeping\n\"{}\" --exact {fixture} --nocapture",
        exe.display()
    );
    for explicit in [true, false] {
        let dir = TempDir::new()?;
        let mut profile = script(&dir, &code)?;
        profile.working_dir = Some(dir.0.clone());
        let mut req = request(&dir);
        req.project_root = dir.0.join("not-the-working-directory");
        req.prompt = "x".repeat(1024 * 1024);
        let turn = start(&profile, req)?;
        assert!(matches!(next(&turn)?, ChatEvent::Started { .. }));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !dir.0.join("ready").try_exists()? {
            assert!(Instant::now() < deadline, "launcher did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        let lease = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.0.join("lease"))?;
        assert!(lease.try_lock().is_err());
        let stopped = Instant::now() + Duration::from_secs(2);
        if explicit {
            turn.cancel();
            loop {
                match next(&turn)? {
                    ChatEvent::TextDelta(_) => continue,
                    ChatEvent::Cancelled => break,
                    event => panic!("unexpected event: {event:?}"),
                }
            }
        }
        drop(turn);
        while let Err(e) = lease.try_lock() {
            assert!(
                Instant::now() < stopped,
                "descendant survived cancellation: {e}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}

fn replay(adapter: &dyn HarnessAdapter, frames: &str) -> io::Result<Vec<ChatEvent>> {
    replay_as(adapter.default_profile(), frames)
}

fn replay_as(mut profile: HarnessProfile, frames: &str) -> io::Result<Vec<ChatEvent>> {
    let dir = TempDir::new()?;
    fs::write(dir.0.join("frames"), frames)?;
    let code = if cfg!(windows) {
        "set /p q=\ntype frames"
    } else {
        "cat >/dev/null\ncat frames"
    };
    profile.executable_path = script(&dir, code)?.executable_path;
    let turn = start(&profile, request(&dir))?;
    assert!(matches!(next(&turn)?, ChatEvent::Started { .. }));
    let mut result = vec![];
    loop {
        let event = next(&turn)?;
        let terminal = matches!(
            event,
            ChatEvent::Completed { .. } | ChatEvent::Failed(_) | ChatEvent::Cancelled
        );
        result.push(event);
        if terminal {
            return Ok(result);
        }
    }
}

const PRIVATE_DIAGNOSTIC: &str =
    "apiKey=FAKE_SENTINEL_WAVE6 Bearer sk-secret-123 https://invalid.test/?token=xyz";

#[test]
fn probe_and_dsh_failure_never_publish_child_diagnostics() -> io::Result<()> {
    let dir = TempDir::new()?;
    let registry = HarnessRegistry::with_builtins();
    let mut profile = DshHarness.default_profile();
    let stderr = format!("echo {PRIVATE_DIAGNOSTIC} 1>&2");
    profile.executable_path = script(&dir, &stderr)?.executable_path;
    let report = registry.probe_profile(&profile);
    assert!(report.available);
    assert_eq!(report.version, None);
    assert_eq!(report.message, "程序探测成功。");

    let exit = if cfg!(windows) { "exit /b 2" } else { "exit 2" };
    profile.executable_path = script(&dir, &format!("{stderr}\n{exit}"))?.executable_path;
    let report = registry.probe_profile(&profile);
    assert!(!report.available);
    assert_eq!(report.version, None);
    assert_eq!(report.message, "程序探测失败（退出码 2）。");
    let turn = start(&profile, request(&dir))?;
    assert!(matches!(next(&turn)?, ChatEvent::Started { .. }));
    assert_eq!(
        next(&turn)?,
        ChatEvent::Failed("助手异常退出（退出码 2）。".into())
    );
    Ok(())
}

#[test]
fn structured_turn_errors_are_local_diagnostics_only() -> io::Result<()> {
    use serde_json::json;
    let mut custom = CustomHarness.default_profile();
    custom.protocol = ProtocolKind::StreamJson;
    for (profile, frame) in [
        (
            CodexHarness.default_profile(),
            json!({"type":"turn.failed","error":{"message":PRIVATE_DIAGNOSTIC}}),
        ),
        (
            DshHarness.default_profile(),
            json!({"type":"error","message":PRIVATE_DIAGNOSTIC}),
        ),
        (
            DshHarness.default_profile(),
            json!({"type":"final","reason":"failed","text":PRIVATE_DIAGNOSTIC}),
        ),
        (
            AgyHarness.default_profile(),
            json!({"event":"result","result":{"status":"ERROR","error":PRIVATE_DIAGNOSTIC}}),
        ),
        (
            custom,
            json!({"type":"result","is_error":true,"result":PRIVATE_DIAGNOSTIC}),
        ),
    ] {
        assert_eq!(
            replay_as(profile, &frame.to_string())?,
            [ChatEvent::Failed("助手报告请求失败。".into())]
        );
    }
    Ok(())
}

#[test]
fn rpc_startup_rejects_private_errors_and_stderr() -> io::Result<()> {
    for protocol in [ProtocolKind::Acp, ProtocolKind::AppServerJsonl] {
        let dir = TempDir::new()?;
        let frame = serde_json::json!({"id":1,"error":{"message":PRIVATE_DIAGNOSTIC}});
        fs::write(dir.0.join("error-frame"), format!("{frame}\n"))?;
        let reply = if cfg!(windows) {
            "set /p q=\ntype error-frame"
        } else {
            "read -r q\ncat error-frame"
        };
        let mut profile = script(&dir, &format!("echo {PRIVATE_DIAGNOSTIC} 1>&2\n{reply}"))?;
        profile.protocol = protocol;
        let turn = start(&profile, request(&dir))?;
        assert!(matches!(next(&turn)?, ChatEvent::Started { .. }));
        assert_eq!(
            next(&turn)?,
            ChatEvent::Failed("助手拒绝了协议请求。".into())
        );
    }
    Ok(())
}

#[test]
fn cancellation_discards_private_stderr_and_unfinished_error_frames() -> io::Result<()> {
    let dir = TempDir::new()?;
    // A complete progress frame proves stderr has already been written.
    // Keep an error frame incomplete so it races neither cancellation nor EOF.
    fs::write(
        dir.0.join("frames"),
        format!(
            "{{\"type\":\"thinking\",\"text\":\"ready\"}}\n{{\"type\":\"error\",\"message\":\"{PRIVATE_DIAGNOSTIC}"
        ),
    )?;
    let wait = if cfg!(windows) {
        "type frames\n:wait\ngoto wait"
    } else {
        "cat frames\nsleep 15"
    };
    let mut profile = DshHarness.default_profile();
    profile.executable_path =
        script(&dir, &format!("echo {PRIVATE_DIAGNOSTIC} 1>&2\n{wait}"))?.executable_path;
    let turn = start(&profile, request(&dir))?;
    assert!(matches!(next(&turn)?, ChatEvent::Started { .. }));
    assert_eq!(next(&turn)?, ChatEvent::ThinkingDelta("ready".into()));
    turn.cancel();
    assert_eq!(next(&turn)?, ChatEvent::Cancelled);
    assert_eq!(
        turn.events.recv_timeout(Duration::from_secs(1)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    Ok(())
}

#[test]
fn parallel_codex_commands_complete_by_id_in_reverse_order() -> io::Result<()> {
    let events = replay(
        &CodexHarness,
        r#"{"type":"item.started","item":{"type":"command_execution","id":"cmd_1"}}
{"type":"item.started","item":{"type":"command_execution","id":"cmd_2"}}
{"type":"item.completed","item":{"type":"command_execution","id":"cmd_2"}}
{"type":"item.completed","item":{"type":"command_execution","id":"cmd_1"}}
{"type":"turn.completed"}"#,
    )?;
    let command = |id: &str, done| ChatEvent::ToolActivity {
        call_id: Some(id.into()),
        done,
        name: "command_execution".into(),
        detail: String::new(),
    };
    assert_eq!(
        events,
        [
            command("cmd_1", false),
            command("cmd_2", false),
            command("cmd_2", true),
            command("cmd_1", true),
            ChatEvent::Completed { session_id: None }
        ]
    );
    Ok(())
}

#[test]
fn agy_and_dsh_keep_call_identity_and_anonymous_updates() -> io::Result<()> {
    let agy = replay(
        &AgyHarness,
        r#"{"event":"step_update","step_update":{"step_type":"tool","tool_name":"read","call_id":"a","state":"ACTIVE"}}
{"event":"step_update","step_update":{"step_type":"tool","tool_name":"read","id":"a","state":"COMPLETED"}}
{"event":"tool_result","tool_name":"read","call_id":"b"}
{"event":"step_update","step_update":{"step_type":"tool","tool_name":"read"}}
{"event":"result","result":{"status":"SUCCESS","response":"ok"}}"#,
    )?;
    let dsh = replay(
        &DshHarness,
        r#"{"type":"tool_call","tool":"read","id":"a"}
{"type":"tool_result","tool":"read","call_id":"a"}
{"type":"tool_call","tool":"read","callId":"b","status":"failed"}
{"type":"tool_call","tool":"read","id":""}
{"type":"final","reason":"stop","text":"ok"}"#,
    )?;
    for events in [agy, dsh] {
        let calls = events
            .iter()
            .filter_map(|ev| match ev {
                ChatEvent::ToolActivity {
                    call_id,
                    name,
                    done,
                    ..
                } => Some((call_id.as_deref(), name.as_str(), *done)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            calls,
            [
                (Some("a"), "read", false),
                (Some("a"), "read", true),
                (Some("b"), "read", true),
                (None, "read", false),
            ]
        );
    }
    Ok(())
}

#[test]
fn codex_events_only_use_public_summary_and_committed_messages() -> io::Result<()> {
    let result = replay(
        &CodexHarness,
        r#"{"type":"thread.started","thread_id":"thread-1"}
{"type":"turn.started"}
{"type":"item.started","item":{"type":"agent_message","text":"still running"}}
{"type":"item.completed","item":{"type":"reasoning","text":"公开摘要","content":"not public"}}
{"type":"item.started","item":{"type":"command_execution","command":"ls","status":"in_progress"}}
{"type":"item.completed","item":{"type":"agent_message","text":"结果"}}
{"type":"turn.completed"}"#,
    )?;
    assert_eq!(
        result,
        [
            ChatEvent::ThinkingDelta("公开摘要".into()),
            ChatEvent::ToolActivity {
                call_id: None,
                done: false,
                name: "command_execution".into(),
                detail: "in_progress".into()
            },
            ChatEvent::TextDelta("结果".into()),
            ChatEvent::Completed {
                session_id: Some("thread-1".into())
            },
        ]
    );
    assert!(
        matches!(replay(&CodexHarness,r#"{"type":"turn.failed","error":{"message":"oops"}}"#)?.as_slice(),[ChatEvent::Failed(s)] if s=="助手报告请求失败。")
    );
    Ok(())
}

#[test]
fn dsh_and_agy_finals_do_not_duplicate_streamed_text() -> io::Result<()> {
    let dsh = replay(
        &DshHarness,
        r#"{"type":"session","sessionId":"s"}
{"type":"tool_call","tool":"read","callId":"c"}
{"type":"text","text":"ok"}
{"type":"final","reason":"stop","text":"ok"}"#,
    )?;
    let agy = replay(
        &AgyHarness,
        r#"{"event":"init","conversation_id":"s"}
{"event":"step_update","step_update":{"step_type":"user_input","text_delta":"do not echo"}}
{"event":"step_update","step_update":{"step_type":"tool","tool_name":"read","state":"ACTIVE"}}
{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"ok"}}
{"event":"result","result":{"status":"SUCCESS","response":"ok"}}"#,
    )?;
    for events in [dsh, agy] {
        assert!(matches!(&events[0],ChatEvent::ToolActivity{name,..} if name=="read"));
        assert_eq!(
            events[1..],
            [
                ChatEvent::TextDelta("ok".into()),
                ChatEvent::Completed {
                    session_id: Some("s".into())
                }
            ]
        );
    }
    assert!(
        matches!(replay(&AgyHarness,r#"{"event":"result","result":{"status":"ERROR","error":"bad model"}}"#)?.as_slice(),[ChatEvent::Failed(s)] if s=="助手报告请求失败。")
    );
    Ok(())
}

#[test]
fn custom_cli_forwards_braces_and_json_literally() -> io::Result<()> {
    for literal in [
        "{ let a = 3; }",
        r#"{"price":42}"#,
        r#"{"type":"turn.completed"}"#,
    ] {
        assert_eq!(
            replay(&CustomHarness, literal)?,
            [
                ChatEvent::TextDelta(literal.into()),
                ChatEvent::Completed { session_id: None },
            ]
        );
    }
    Ok(())
}

#[test]
fn raw_cli_preserves_utf8_and_line_endings_across_reads() -> io::Result<()> {
    let literal = format!(
        "{}汉\r\n🧭\n{}\r\n末行",
        "a".repeat(8191),
        r#"{"type":"proposed_edit","file":"a.typ","replacement":"x"}"#
    );
    let mut events = replay(&CustomHarness, &literal)?;
    assert_eq!(
        events.pop(),
        Some(ChatEvent::Completed { session_id: None })
    );
    let mut bytes = String::new();
    for event in events {
        let ChatEvent::TextDelta(chunk) = event else {
            panic!("received {event:?}")
        };
        bytes.push_str(&chunk);
    }
    assert_eq!(bytes.as_bytes(), literal.as_bytes());
    Ok(())
}

#[test]
fn custom_stream_json_accepts_only_explicit_well_formed_edit_ranges() -> io::Result<()> {
    let mut profile = CustomHarness.default_profile();
    profile.protocol = ProtocolKind::StreamJson;
    let frames = r#"{"type":"text","text":"甲"}
{"type":"proposed_edit","file":"a.typ","start_utf8":0,"end_utf8":3,"replacement":"字"}
{"type":"text","text":"末行"}"#;
    assert_eq!(
        replay_as(profile.clone(), frames)?,
        [
            ChatEvent::TextDelta("甲".into()),
            ChatEvent::ProposedEdit {
                file: "a.typ".into(),
                start_utf8: Some(0),
                end_utf8: Some(3),
                replacement: "字".into()
            },
            ChatEvent::TextDelta("末行".into()),
            ChatEvent::Completed { session_id: None },
        ]
    );
    for range in [
        r#""start_utf8":-1"#,
        r#""start_utf8":3,"end_utf8":1"#,
        r#""truncated":true"#,
    ] {
        let frame =
            format!(r#"{{"type":"proposed_edit","file":"a.typ","replacement":"x",{range}}}"#);
        assert!(matches!(
            replay_as(profile.clone(), &frame)?.as_slice(),
            [ChatEvent::Failed(_)]
        ));
    }
    Ok(())
}

#[test]
fn truncated_dsh_preview_waits_for_lossless_final_and_empty_results_fail() -> io::Result<()> {
    let events = replay(
        &DshHarness,
        r#"{"type":"text","text":"cut","truncated":true}
{"type":"final","text":"cut and restored","sessionId":"actual"}"#,
    )?;
    assert_eq!(
        events,
        [
            ChatEvent::TextDelta("cut and restored".into()),
            ChatEvent::Completed {
                session_id: Some("actual".into())
            },
        ]
    );
    assert!(matches!(
        replay(&AgyHarness, r#"{"event":"result","result":{}}"#)?.as_slice(),
        [ChatEvent::Failed(_)]
    ));
    Ok(())
}

#[test]
fn slow_consumer_gets_lossless_bounded_deltas_from_a_large_frame() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut profile = script(
        &dir,
        if cfg!(windows) {
            "set /p q=\ntype frames"
        } else {
            "cat >/dev/null\ncat frames"
        },
    )?;
    profile.protocol = ProtocolKind::StreamJson;
    let answer = "甲🧭".repeat(160_000);
    let frame = serde_json::json!({"type":"text","text":answer});
    fs::write(dir.0.join("frames"), format!("{frame}\n"))?;
    let turn = start(&profile, request(&dir))?;
    assert_eq!(next(&turn)?, ChatEvent::Started { session_id: None });
    // The entire frame must be parsed before the first delta is sent. It
    // produces more than 128 chunks, so pause here before draining the rest.
    let mut received = String::new();
    let mut count = 0;
    loop {
        match next(&turn)? {
            ChatEvent::TextDelta(text) => {
                if count == 0 {
                    std::thread::sleep(Duration::from_millis(50));
                }
                assert!(text.len() <= 8192);
                received.push_str(&text);
                count += 1;
            }
            ChatEvent::Completed { .. } => break,
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(count > 128);
    assert_eq!(received.as_bytes(), answer.as_bytes());
    Ok(())
}

#[test]
fn codex_cache_is_sorted_filtered_and_uses_only_top_level_config() -> io::Result<()> {
    use ThinkingEffort::{High, Low, XHigh};
    let dir = TempDir::new()?;
    assert_eq!(codex::catalog(&dir.0), crate::DiscoveredCatalog::default());
    let file = dir.0.join("config.toml");
    fs::write(
        &file,
        "# model = \"ignore\"\n model = \"two\" # active\n[profiles.test]\nmodel='nested'",
    )?;
    fs::write(
        dir.0.join("models_cache.json"),
        r#"{"models":[
        {"slug":"hidden","priority":0,"visibility":"hide"},
        {"slug":"last","priority":9,"service_tiers":[{"name":"Fast"}]},
        {"slug":"two","display_name":"Second","priority":2,"visibility":"list",
         "supported_reasoning_levels":[{"effort":"low"},{"effort":"max"},{"effort":"high"},{"effort":"ultra"},{"effort":"persistent"},{"effort":"xhigh"}],
         "default_reasoning_level":"high","additional_speed_tiers":["fast"]},
        {"slug":"three","priority":2,"service_tiers":[{"id":"priority"}]},
        {"slug":"one","priority":1,"default_reasoning_level":"max"},
        {"slug":"four","priority":3,"service_tiers":[{"id":"fast"}]},
        {"priority":-1},null
    ]}"#,
    )?;
    let found = codex::catalog(&dir.0);
    assert_eq!(found.default_model.as_deref(), Some("two"));
    assert_eq!(
        found
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["one", "two", "three", "four", "last"]
    );
    assert_eq!(found.models[0].display_name, "one");
    assert_eq!(found.models[0].default_effort, None);
    assert!(!found.models[0].supports_fast_mode);
    assert!(found.models[1..].iter().all(|m| m.supports_fast_mode));
    assert_eq!(found.models[1].supported_efforts, [Low, High, XHigh]);
    assert_eq!(found.models[1].default_effort, Some(High));
    assert_eq!(found.models[1].display_name, "Second");
    fs::write(&file, "[profiles.test]\nmodel = 'nested'")?;
    fs::write(dir.0.join("models_cache.json"), "{invalid")?;
    assert_eq!(codex::catalog(&dir.0), crate::DiscoveredCatalog::default());
    Ok(())
}

#[test]
fn agy_catalog_uses_tab_separated_stdout_only_and_skips_disabled_programs() -> io::Result<()> {
    let dir = TempDir::new()?;
    let data = "Fetching available models...\r\n bad id\tIgnored\nalpha-high\tAlpha 1 \r\nalpha-high\tDuplicate\nbeta\t乙\n";
    let expected = agy::catalog(data);
    assert_eq!(expected.models.len(), 2);
    assert_eq!(expected.models[0].display_name, "Alpha 1");
    assert_eq!(
        expected.models[0].default_effort,
        Some(ThinkingEffort::High)
    );
    assert_eq!(expected.models[1].default_effort, None);
    assert_eq!(expected.models[1].supported_efforts, EFFORTS);
    assert!(!expected.models[0].supports_fast_mode);
    fs::write(dir.0.join("catalog"), data)?;
    let code = if cfg!(windows) {
        "if not \"%~1\"==\"models\" exit /b 1\necho ran>marker\necho phantom\tIgnored 1>&2\ntype catalog"
    } else {
        "test \"$1\" = models || exit 1\necho ran > marker\necho 'phantom\tIgnored' >&2\ncat catalog"
    };
    let registry = HarnessRegistry::with_builtins();
    let mut p = AgyHarness.default_profile();
    p.executable_path = script(&dir, code)?.executable_path;
    p.working_dir = Some(dir.0.clone());
    p.enabled = false;
    assert_eq!(
        registry.discover_catalog(&p),
        crate::DiscoveredCatalog::default()
    );
    assert!(!dir.0.join("marker").try_exists()?);
    p.enabled = true;
    assert_eq!(registry.discover_catalog(&p), expected);
    assert!(dir.0.join("marker").try_exists()?);
    Ok(())
}

fn cordis_fixture(dir: &TempDir) -> io::Result<()> {
    for profile in ["desktop", "headless"] {
        fs::create_dir_all(dir.0.join("profiles").join(profile))?;
    }
    fs::write(
        dir.0.join("profiles/desktop/cordis.patch.yml"),
        r#"
- id: agent-default-model
  name: "@deepseek-ai/dsh-agent-default-model"
  config:
    provider: previous
    model: old
- id: llm-pi-ai
  name: '@deepseek-ai/dsh-llm-pi-ai'
  config:
    providers:
      local:
        displayName: 本地模型
        api: openai-completions
        apiKeyEnv: TEST_REF
        apiKey: NEVER_COPY_THIS
        baseURL: http://localhost:8080/v1
        headers:
          Authorization: NEVER_COPY_THIS
        models:
          - id: choice
            name: 'Model A'
            reasoningEfforts:
              low: low
              medium: null
              high: high
              xhigh: custom
          - id: other
      shared:
        models:
          - id: small
            name: Old label
"#,
    )?;
    fs::write(
        dir.0.join("profiles/headless/cordis.patch.yml"),
        r#"
- id: agent-default-model
  config:
    provider: native
    model: "base" # active
- id: llm-pi-ai
  config:
    providers:
      shared:
        models:
          - id: small
            name: New label
            reasoningEfforts:
              high: high
"#,
    )
}

#[test]
fn dsh_merges_user_sources_and_only_projects_safe_provider_fields() -> io::Result<()> {
    let dir = TempDir::new()?;
    cordis_fixture(&dir)?;
    let mut profile = DshHarness.default_profile();
    profile.executable_path = Some(dir.0.join("missing"));
    let catalog = dsh::catalog_at(&profile, Some(&dir.0));
    assert_eq!(catalog.default_model.as_deref(), Some("native/base"));
    assert_eq!(
        catalog
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["native/base", "local/choice", "local/other", "shared/small"]
    );
    assert_eq!(catalog.models[0].display_name, "base (native)");
    assert_eq!(catalog.models[1].display_name, "Model A (本地模型)");
    assert_eq!(
        catalog.models[1].supported_efforts,
        [
            ThinkingEffort::Low,
            ThinkingEffort::High,
            ThinkingEffort::XHigh
        ]
    );
    assert_eq!(catalog.models[3].display_name, "New label (shared)");
    let mut req = request(&dir);
    profile.extra_args = vec!["two words".into()];
    req.session_id = Some("saved".into());
    for (selected, provider, include) in [
        ("choice", "local", true),
        ("shared/small", "shared", false),
        ("plain", "native", false),
    ] {
        let mut cmd = std::process::Command::new("fixture");
        req.model = selected.into();
        let guard =
            dsh::configure(&mut cmd, &profile, &req, Some(&dir.0)).map_err(io::Error::other)?;
        let args = cmd.get_args().collect::<Vec<_>>();
        assert_eq!(args[..3], ["--profile", "headless", "--patch"]);
        assert_eq!(
            args[4..],
            ["--json", "--session-id", "saved", "two words", "-"]
        );
        let path = PathBuf::from(args[3]);
        let data = fs::read_to_string(&path)?;
        assert!(data.contains(&format!("provider: \"{provider}\"")));
        assert_eq!(data.contains("id: llm-pi-ai"), include);
        if include {
            assert!(data.contains("TEST_REF") && data.contains("reasoningEffort: xhigh"));
            assert!(
                !data.contains("NEVER_COPY_THIS")
                    && !data.contains("headers")
                    && !data.contains("shared")
            );
        }
        drop(guard);
        assert!(!path.try_exists()?);
    }
    for file in ["desktop", "headless"] {
        fs::write(
            dir.0.join("profiles").join(file).join("cordis.patch.yml"),
            "---\n- id: agent-default-model\n  config:\n    model: \"oops\n  : ]\n - id: llm-pi-ai\n",
        )?;
    }
    assert!(dsh::catalog_at(&profile, Some(&dir.0)).models.is_empty());
    Ok(())
}

#[test]
fn dsh_overlay_lives_until_exit_failure_or_cancellation() -> io::Result<()> {
    for mode in ["exit", "failure", "cancel"] {
        let dir = TempDir::new()?;
        #[cfg(windows)]
        let code = r#"if not "%~3"=="--patch" exit /b 3
if not "%~5"=="--json" exit /b 4
set /p q=
echo %~4>path
type "%~4">copy
echo {"type":"thinking","text":"ready"}
:wait
if not exist proceed goto wait
if exist fail exit /b 7
echo {"type":"final","text":"done"}"#;
        #[cfg(unix)]
        let code = r#"test "$3" = --patch && test "$5" = --json || exit 3
cat >/dev/null
echo "$4" >path
cat "$4" >copy
echo '{"type":"thinking","text":"ready"}'
while [ ! -f proceed ]; do sleep 0.01; done
if [ -f fail ]; then exit 7; fi
echo '{"type":"final","text":"done"}'"#;
        let mut profile = DshHarness.default_profile();
        profile.executable_path = script(&dir, code)?.executable_path;
        profile.default_model = "test-provider/test-choice".into();
        let mut req = request(&dir);
        req.model.clear();
        let turn = start(&profile, req)?;
        assert!(matches!(next(&turn)?, ChatEvent::Started { .. }));
        assert_eq!(next(&turn)?, ChatEvent::ThinkingDelta("ready".into()));
        let path = PathBuf::from(fs::read_to_string(dir.0.join("path"))?.trim());
        assert!(path.try_exists()?);
        let data = fs::read_to_string(dir.0.join("copy"))?;
        assert!(
            data.contains("provider: \"test-provider\"") && data.contains("model: \"test-choice\"")
        );
        if mode == "cancel" {
            turn.cancel();
            assert_eq!(next(&turn)?, ChatEvent::Cancelled);
        } else {
            if mode == "failure" {
                fs::write(dir.0.join("fail"), [])?;
            }
            fs::write(dir.0.join("proceed"), [])?;
            if mode == "failure" {
                assert!(matches!(next(&turn)?, ChatEvent::Failed(_)));
            } else {
                assert_eq!(next(&turn)?, ChatEvent::TextDelta("done".into()));
                assert!(matches!(next(&turn)?, ChatEvent::Completed { .. }));
            }
        }
        assert!(!path.try_exists()?, "temporary patch survived {mode}");
    }
    Ok(())
}

#[test]
fn dsh_composed_default_is_only_requested_when_missing() -> io::Result<()> {
    let dir = TempDir::new()?;
    let code = if cfg!(windows) {
        "if not \"%~1 %~2 %~3\"==\"--profile headless --dump-config\" exit /b 1\necho ran>marker\ntype catalog"
    } else {
        "test \"$1 $2 $3\" = '--profile headless --dump-config' || exit 1\necho ran>marker\ncat catalog"
    };
    let mut profile = DshHarness.default_profile();
    profile.executable_path = script(&dir, code)?.executable_path;
    profile.working_dir = Some(dir.0.clone());
    let dump = format!(
        "# {}\n- id: agent-default-model\n  config:\n    provider: from-cli\n    model: fallback\n",
        "a".repeat(10_000)
    );
    fs::write(dir.0.join("catalog"), dump)?;
    let result = dsh::catalog_at(&profile, Some(&dir.0));
    assert_eq!(result.default_model.as_deref(), Some("from-cli/fallback"));
    let marker = dir.0.join("marker");
    fs::remove_file(&marker)?;
    cordis_fixture(&dir)?;
    assert_eq!(
        dsh::catalog_at(&profile, Some(&dir.0))
            .default_model
            .as_deref(),
        Some("native/base")
    );
    assert!(!marker.try_exists()?);
    let mut req = request(&dir);
    req.model.clear();
    let mut cmd = std::process::Command::new("fixture");
    assert!(
        dsh::configure(&mut cmd, &profile, &req, Some(&dir.0))
            .map_err(io::Error::other)?
            .is_none()
    );
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        ["--profile", "headless", "--json", "-"]
    );
    Ok(())
}

#[test]
fn custom_model_is_a_single_explicit_argument_without_an_invented_flag() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut profile = CustomHarness.default_profile();
    assert_eq!(
        HarnessRegistry::with_builtins().discover_catalog(&profile),
        crate::DiscoveredCatalog::default()
    );
    profile.extra_args = vec!["choose".into(), "{model}".into()];
    let mut req = request(&dir);
    req.model = "local model".into();
    let mut cmd = std::process::Command::new("fixture");
    custom::configure(&mut cmd, &profile, &req).map_err(io::Error::other)?;
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        ["choose", "local model"]
    );
    Ok(())
}
