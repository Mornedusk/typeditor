use super::*;
use crate::{HarnessCapabilities, ProtocolKind};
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
            supports_acp: false,
            supports_thinking_effort: false,
            supported_efforts: vec![],
            supports_fast_mode: false,
            default_models: vec!["test-model".into()],
        }
    }
    fn default_profile(&self) -> HarnessProfile {
        profile_for(self, true)
    }
    fn detect(&self) -> Option<DetectedInstallation> {
        None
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
    assert_eq!(
        registry.detect_all(),
        [("test-adapter".into(), None), ("custom".into(), None)]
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
    let report = registry.probe_profile(&profile);
    assert!(!report.available && report.resolved_path.is_none() && report.version.is_none());
    assert!(report.message.contains("已禁用"));
    assert_eq!(CustomHarness.probe(&profile), report);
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
            (
                "codex",
                "Codex",
                "harness-codex",
                ProtocolKind::AppServerJsonl
            ),
            ("dsh", "DSH", "harness-dsh", ProtocolKind::Acp),
            ("agy", "Antigravity (AGY)", "harness-agy", ProtocolKind::Acp),
            (
                "custom",
                "自定义 Harness",
                "harness-custom",
                ProtocolKind::Acp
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
        assert!(caps.supports_fast_mode && caps.supports_thinking_effort);
        assert!(caps.supported_efforts.contains(&profile.effort));
        assert_eq!(profile.default_model, caps.default_models[0]);
    }
    assert_eq!(
        CodexHarness.capabilities().supported_efforts,
        [Low, Medium, High, XHigh]
    );
    assert_eq!(
        DshHarness.capabilities().supported_efforts,
        [Low, Medium, High]
    );
    assert_eq!(
        AgyHarness.capabilities().supported_efforts,
        [Low, Medium, High, XHigh]
    );
    assert_eq!(
        CodexHarness.capabilities().default_models,
        ["gpt-5.4", "gpt-5.3-codex", "o3"]
    );
    assert_eq!(DshHarness.capabilities().default_models, ["default"]);
    assert_eq!(
        AgyHarness.capabilities().default_models,
        ["gemini-4-neon", "gemini-3.5-pro", "gemini-3.5-flash"]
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
