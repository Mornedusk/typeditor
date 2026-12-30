use super::{probe, profile_for, runner};
use crate::{
    ChatTurnRequest, DetectedInstallation, DiscoveredCatalog, HarnessAdapter, HarnessCapabilities,
    HarnessProfile, ProbeReport, ProtocolKind, RunningTurn,
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

mod cordis;

fn home() -> Option<PathBuf> {
    probe::harness_home("DSH_HOME", ".dsh")
}

#[derive(Debug, Default)]
pub struct DshHarness;

impl HarnessAdapter for DshHarness {
    fn id(&self) -> &'static str {
        "dsh"
    }

    fn display_name(&self) -> &'static str {
        "DSH"
    }

    fn icon_id(&self) -> &'static str {
        "harness-dsh"
    }

    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Cli
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            supported_protocols: vec![self.protocol()],
            supports_acp: false,
            supports_thinking_effort: true,
            supported_efforts: super::EFFORTS.to_vec(),
            supports_model_selection: true,
            supports_fast_mode: false,
        }
    }

    fn default_profile(&self) -> HarnessProfile {
        profile_for(self, true)
    }

    fn detect(&self) -> Option<DetectedInstallation> {
        probe::detect(
            &["dsh"],
            [
                #[cfg(windows)]
                probe::under("LOCALAPPDATA", "Programs/dsh/dsh.exe"),
                #[cfg(windows)]
                probe::under("LOCALAPPDATA", "dsh/dsh.exe"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".dsh/bin/dsh.exe"),
                #[cfg(windows)]
                probe::under("USERPROFILE", ".local/bin/dsh.exe"),
                #[cfg(windows)]
                probe::under(
                    "LOCALAPPDATA",
                    "Programs/DeepSeek Harness/resources/runtime/cli/bin/dsh.cmd",
                ),
                #[cfg(unix)]
                probe::under("HOME", ".local/bin/dsh"),
                #[cfg(target_os = "macos")]
                Some("/Applications/DSH.app/Contents/MacOS/dsh".into()),
            ],
        )
    }

    fn probe(&self, profile: &HarnessProfile) -> ProbeReport {
        probe::check(self, profile, probe::Check::VersionOrHelp)
    }

    fn discover_catalog(&self, profile: &HarnessProfile) -> DiscoveredCatalog {
        catalog_at(profile, home().as_deref())
    }

    fn start_turn(
        &self,
        profile: &HarnessProfile,
        request: ChatTurnRequest,
    ) -> Result<RunningTurn, String> {
        runner::start(
            self,
            profile,
            request,
            runner::OutputCodec::DshJsonl,
            |cmd, profile, request| configure(cmd, profile, request, home().as_deref()),
        )
    }
}

pub(super) fn catalog_at(profile: &HarnessProfile, home: Option<&Path>) -> DiscoveredCatalog {
    if !profile.enabled {
        return DiscoveredCatalog::default();
    }
    let mut settings = cordis::Settings::load(home);
    if settings.default.is_none()
        && let Some(output) = probe::catalog_stdout(
            &DshHarness,
            profile,
            &["--profile", "headless", "--dump-config"],
        )
    {
        settings.read_default(&output);
    }
    settings.catalog()
}

pub(super) struct Overlay(PathBuf);

impl Overlay {
    fn create(yaml: &str) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let dir = std::env::temp_dir();
        for _ in 0..64 {
            let path = dir.join(format!(
                "typeditor-dsh-{}-{}.yml",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = match options.open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let guard = Self(path);
            let write = file.write_all(yaml.as_bytes());
            drop(file);
            write?;
            return Ok(guard);
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) fn configure(
    cmd: &mut Command,
    profile: &HarnessProfile,
    request: &ChatTurnRequest,
    home: Option<&Path>,
) -> Result<Option<Overlay>, String> {
    cmd.args(["--profile", "headless"]);
    let model = runner::selected_model(profile, request);
    let overlay = if model.trim().is_empty() {
        None
    } else {
        let yaml = cordis::Settings::load(home).overlay(model, request.effort)?;
        let guard = Overlay::create(&yaml)
            .map_err(|e| format!("无法创建 DSH 临时配置（{}）。", e.kind()))?;
        cmd.arg("--patch").arg(&guard.0);
        Some(guard)
    };
    cmd.arg("--json");
    if let Some(session) = &request.session_id {
        cmd.arg("--session-id").arg(session);
    }
    cmd.args(&profile.extra_args).arg("-");
    Ok(overlay)
}
