//! Localized UI text for typed harness outcomes and built-in protocol labels.

use std::borrow::Cow;
use typeditor_ai::{
    AiError, ApprovalAction, ApprovalTitle, ChoiceLabel, ConfigName, InstallationSource, ProbeCode,
};
use typeditor_theme::contracts::{TextKey as K, Translator};

pub(in crate::shell) fn error(tr: &dyn Translator, value: AiError) -> Cow<'_, str> {
    let key = match value {
        AiError::Disabled => K::AiDisabled,
        AiError::UnknownAdapter => K::AiUnknownAdapter,
        AiError::UnsupportedProtocol => K::AiUnsupportedProtocol,
        AiError::ExecutableNotFound => K::AiExecutableNotFound,
        AiError::InvalidProjectRoot => K::AiInvalidProjectRoot,
        AiError::InvalidWorkingDirectory => K::AiInvalidWorkingDirectory,
        AiError::ThreadSpawn => K::AiThreadSpawn,
        AiError::QueueFull => K::AiQueueFull,
        AiError::Disconnected => K::AiDisconnected,
        AiError::Communication => K::AiCommunication,
        AiError::InvalidResponse => K::AiInvalidResponse,
        AiError::ProcessExit(None) => K::AiProcessExit,
        AiError::InputUnavailable => K::AiInputUnavailable,
        AiError::OutputClosed => K::AiOutputClosed,
        AiError::ProcessSpawn => K::AiProcessSpawn,
        AiError::TooManyRequests => K::AiTooManyRequests,
        AiError::InvalidProjectEncoding => K::AiInvalidProjectEncoding,
        AiError::FrameTooLarge => K::AiFrameTooLarge,
        AiError::UnsupportedCommand => K::AiUnsupportedCommand,
        AiError::ImagesUnsupported => K::ChatImagesUnsupported,
        AiError::InvalidImage => K::ChatInvalidImage,
        AiError::TurnBusy => K::AiTurnBusy,
        AiError::TurnNotActive => K::ChatTurnNotActive,
        AiError::InvalidUtf8 => K::AiInvalidUtf8,
        AiError::TooManyTools => K::AiTooManyTools,
        AiError::TooManyEarlyUpdates => K::AiTooManyEarlyUpdates,
        AiError::ResumeUnsupported => K::AiResumeUnsupported,
        AiError::InitializationFailed => K::AiInitializationFailed,
        AiError::SwitchFailed => K::AiSwitchFailed,
        AiError::ApprovalExpired => K::AiApprovalExpired,
        AiError::QuestionExpired => K::AiQuestionExpired,
        AiError::SwitchBusy => K::AiSwitchBusy,
        AiError::NotReady => K::AiNotReady,
        AiError::UnknownOption => K::AiUnknownOption,
        AiError::TurnFailed => K::AiTurnFailed,
        AiError::ConfigRejected => K::AiConfigRejected,
        AiError::RequestFailed => K::AiRequestFailed,
        AiError::TurnStartFailed => K::AiTurnStartFailed,
        AiError::PeerError => K::AiPeerError,
        AiError::ProcessExit(Some(code)) => {
            return tr
                .text(K::AiProcessExitCode)
                .replace("{code}", &code.to_string())
                .into();
        }
    };
    tr.text(key).into()
}

pub(in crate::shell) fn probe(tr: &dyn Translator, value: ProbeCode) -> Cow<'_, str> {
    let key = match value {
        ProbeCode::Disabled => K::AiDisabled,
        ProbeCode::UnknownAdapter => K::AiUnknownAdapter,
        ProbeCode::ExecutableNotFound => K::AiExecutableNotFound,
        ProbeCode::EmptyPath => K::AiProbeEmptyPath,
        ProbeCode::PathIsDirectory => K::AiProbePathIsDirectory,
        ProbeCode::NotExecutable => K::AiProbeNotExecutable,
        ProbeCode::InvalidWorkingDirectory => K::AiInvalidWorkingDirectory,
        ProbeCode::UnresolvedPath => K::AiProbeUnresolvedPath,
        ProbeCode::HelpAvailable => K::AiProbeHelpAvailable,
        ProbeCode::Available => K::AiProbeAvailable,
        ProbeCode::Timeout => K::AiProbeTimeout,
        ProbeCode::PermissionDenied => K::AiProbePermissionDenied,
        ProbeCode::Io => K::AiProbeIo,
        ProbeCode::Exit(None) => K::AiProbeExit,
        ProbeCode::Exit(Some(code)) => {
            return tr
                .text(K::AiProbeExitCode)
                .replace("{code}", &code.to_string())
                .into();
        }
    };
    tr.text(key).into()
}

pub(in crate::shell) fn installation_source(
    tr: &dyn Translator,
    value: InstallationSource,
) -> &str {
    tr.text(match value {
        InstallationSource::Path => K::AiInstallationSourcePath,
        InstallationSource::CommonLocation => K::AiInstallationSourceCommonLocation,
    })
}

pub(in crate::shell) fn config_name<'a>(tr: &'a dyn Translator, value: &'a ConfigName) -> &'a str {
    tr.text(match value {
        ConfigName::Model => K::Model,
        ConfigName::ThoughtLevel => K::AiConfigNameThoughtLevel,
        ConfigName::FastMode => K::AiConfigNameFastMode,
        ConfigName::Mode => K::AiConfigNameMode,
        ConfigName::Peer(text) => return text,
    })
}

pub(in crate::shell) fn choice_label<'a>(
    tr: &'a dyn Translator,
    value: &'a ChoiceLabel,
) -> &'a str {
    tr.text(match value {
        ChoiceLabel::Standard => K::AiChoiceLabelStandard,
        ChoiceLabel::Fast => K::AiChoiceLabelFast,
        ChoiceLabel::Peer(text) => return text,
    })
}

pub(in crate::shell) fn approval_title<'a>(
    tr: &'a dyn Translator,
    value: &'a ApprovalTitle,
) -> &'a str {
    tr.text(match value {
        ApprovalTitle::Command => K::AiApprovalTitleCommand,
        ApprovalTitle::FileChange => K::AiApprovalTitleFileChange,
        ApprovalTitle::Permission => K::AiApprovalTitlePermission,
        ApprovalTitle::Peer(text) => return text,
    })
}

pub(in crate::shell) fn approval_action<'a>(
    tr: &'a dyn Translator,
    value: &'a ApprovalAction,
) -> &'a str {
    tr.text(match value {
        ApprovalAction::Allow => K::AiApprovalActionAllow,
        ApprovalAction::Deny => K::AiApprovalActionDeny,
        ApprovalAction::Peer(text) => return text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use typeditor_theme::contracts::{I18nBundle, Locale};

    #[::core::prelude::v1::test]
    fn built_in_text_uses_the_active_locale() {
        let en = I18nBundle::builtin(Locale::EnUs);
        let zh = I18nBundle::default();
        assert_eq!(
            error(&en, AiError::QueueFull),
            "Session command queue is full"
        );
        assert_eq!(error(&zh, AiError::QueueFull), "会话命令队列已满");
        assert_eq!(
            error(&en, AiError::ProcessExit(Some(23))),
            "Harness exited with code 23"
        );
        assert_eq!(
            error(&zh, AiError::ProcessExit(None)),
            "助手退出，未提供状态码"
        );
        assert_eq!(
            probe(&zh, ProbeCode::Exit(Some(-2))),
            "助手检测进程退出，状态码为 -2"
        );
        assert_eq!(
            probe(&en, ProbeCode::Exit(None)),
            "Harness probe exited without a status code"
        );
        assert_eq!(
            installation_source(&en, InstallationSource::CommonLocation),
            "Common install location"
        );
        assert_eq!(
            installation_source(&zh, InstallationSource::CommonLocation),
            "常见安装位置"
        );
        assert_eq!(config_name(&zh, &ConfigName::FastMode), "快速模式");
        assert_eq!(choice_label(&zh, &ChoiceLabel::Standard), "标准");
        assert_eq!(
            approval_title(&zh, &ApprovalTitle::FileChange),
            "文件更改审批"
        );
        assert_eq!(approval_action(&zh, &ApprovalAction::Deny), "拒绝");
    }

    #[::core::prelude::v1::test]
    fn image_attachment_and_steering_errors_use_the_active_locale() {
        let en = I18nBundle::builtin(Locale::EnUs);
        let zh = I18nBundle::builtin(Locale::ZhCn);
        for (value, english, chinese) in [
            (
                AiError::ImagesUnsupported,
                "The current harness does not support image attachments",
                "当前助手不支持图片附件",
            ),
            (
                AiError::InvalidImage,
                "Image is invalid or too large. Use a PNG, JPEG, GIF, or WebP image up to 10 MiB.",
                "图片无效或过大。请使用不超过 10 MiB 的 PNG、JPEG、GIF 或 WebP 图片。",
            ),
            (
                AiError::TurnNotActive,
                "There is no active turn to steer",
                "当前没有可追加输入的对话轮次",
            ),
        ] {
            assert_eq!(error(&en, value), english);
            assert_eq!(error(&zh, value), chinese);
        }
    }

    #[::core::prelude::v1::test]
    fn overrides_apply_to_built_in_labels_and_signed_exit_codes() {
        let tr = I18nBundle::with_overrides(
            Locale::EnUs,
            r#"{
                "AiDisabled": "Adapter paused",
                "AiProcessExitCode": "{code}: adapter exited",
                "AiProbeExitCode": "{code}: probe exited",
                "Model": "Engine",
                "AiChoiceLabelFast": "Quick",
                "AiApprovalTitleCommand": "Confirm command",
                "AiApprovalActionAllow": "Proceed",
                "AiInstallationSourcePath": "Environment path"
            }"#,
        )
        .unwrap();

        assert_eq!(error(&tr, AiError::Disabled), "Adapter paused");
        assert_eq!(probe(&tr, ProbeCode::Disabled), "Adapter paused");
        assert_eq!(
            error(&tr, AiError::ProcessExit(Some(i32::MIN))),
            "-2147483648: adapter exited"
        );
        assert_eq!(probe(&tr, ProbeCode::Exit(Some(-2))), "-2: probe exited");
        assert_eq!(config_name(&tr, &ConfigName::Model), "Engine");
        assert_eq!(choice_label(&tr, &ChoiceLabel::Fast), "Quick");
        assert_eq!(
            approval_title(&tr, &ApprovalTitle::Command),
            "Confirm command"
        );
        assert_eq!(approval_action(&tr, &ApprovalAction::Allow), "Proceed");
        assert_eq!(
            installation_source(&tr, InstallationSource::Path),
            "Environment path"
        );
    }

    #[::core::prelude::v1::test]
    fn peer_text_is_preserved_in_both_locales() {
        for tr in [I18nBundle::default(), I18nBundle::builtin(Locale::EnUs)] {
            for text in ["", " \t", " Standard 模型\n"] {
                assert_eq!(config_name(&tr, &ConfigName::Peer(text.into())), text);
                assert_eq!(choice_label(&tr, &ChoiceLabel::Peer(text.into())), text);
                assert_eq!(approval_title(&tr, &ApprovalTitle::Peer(text.into())), text);
                assert_eq!(
                    approval_action(&tr, &ApprovalAction::Peer(text.into())),
                    text
                );
            }
        }
    }
}
