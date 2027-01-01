//! Localized UI text for typed harness outcomes and built-in protocol labels.

use std::borrow::Cow;
use typeditor_ai::{
    AiError, ApprovalAction, ApprovalTitle, ChoiceLabel, ConfigName, InstallationSource, ProbeCode,
};

pub(in crate::shell) fn error(english: bool, value: AiError) -> Cow<'static, str> {
    let (en, zh) = match value {
        AiError::Disabled => ("Harness is disabled", "AI 助手已停用"),
        AiError::UnknownAdapter => ("Unknown harness adapter", "未知的助手适配器"),
        AiError::UnsupportedProtocol => ("Unsupported harness protocol", "不支持此助手协议"),
        AiError::ExecutableNotFound => ("Harness executable not found", "找不到助手可执行文件"),
        AiError::InvalidProjectRoot => ("Invalid project root", "项目根目录无效"),
        AiError::InvalidWorkingDirectory => ("Invalid working directory", "工作目录无效"),
        AiError::ThreadSpawn => ("Could not start the session worker", "无法启动会话工作线程"),
        AiError::QueueFull => ("Session command queue is full", "会话命令队列已满"),
        AiError::Disconnected => ("Session disconnected", "会话已断开"),
        AiError::Communication => ("Harness communication failed", "与助手通信失败"),
        AiError::InvalidResponse => ("Invalid harness response", "助手响应无效"),
        AiError::ProcessExit(None) => (
            "Harness exited without a status code",
            "助手退出，未提供状态码",
        ),
        AiError::InputUnavailable => ("Harness input is unavailable", "助手输入不可用"),
        AiError::OutputClosed => ("Harness output closed", "助手输出已关闭"),
        AiError::ProcessSpawn => ("Could not start the harness process", "无法启动助手进程"),
        AiError::TooManyRequests => ("Too many pending harness requests", "待处理的助手请求过多"),
        AiError::InvalidProjectEncoding => (
            "Project path is not valid UTF-8",
            "项目路径不是有效的 UTF-8",
        ),
        AiError::FrameTooLarge => (
            "Harness message exceeds the size limit",
            "助手消息超出大小限制",
        ),
        AiError::UnsupportedCommand => ("Unsupported session command", "不支持此会话命令"),
        AiError::TurnBusy => ("A turn is already active", "已有一轮对话正在进行"),
        AiError::InvalidUtf8 => (
            "Harness output is not valid UTF-8",
            "助手输出不是有效的 UTF-8",
        ),
        AiError::TooManyTools => ("Too many tool calls", "工具调用过多"),
        AiError::TooManyEarlyUpdates => (
            "Too many updates before session initialization",
            "会话初始化前收到的更新过多",
        ),
        AiError::ResumeUnsupported => (
            "The harness does not support resuming sessions",
            "此助手不支持恢复会话",
        ),
        AiError::InitializationFailed => ("Could not initialize the session", "无法初始化会话"),
        AiError::SwitchFailed => ("Could not switch sessions", "无法切换会话"),
        AiError::ApprovalExpired => ("The approval request has expired", "审批请求已过期"),
        AiError::QuestionExpired => ("The question has expired", "问题已过期"),
        AiError::SwitchBusy => (
            "Wait until the session is idle before switching",
            "请等待会话空闲后再切换",
        ),
        AiError::NotReady => ("Session is not ready", "会话尚未就绪"),
        AiError::UnknownOption => ("Unknown configuration option", "未知的配置选项"),
        AiError::TurnFailed => ("Turn failed", "本轮对话失败"),
        AiError::ConfigRejected => (
            "The harness rejected the configuration change",
            "助手拒绝了配置更改",
        ),
        AiError::RequestFailed => ("Harness request failed", "助手请求失败"),
        AiError::TurnStartFailed => ("Could not start the turn", "无法开始本轮对话"),
        AiError::PeerError => ("The harness reported an error", "助手报告了错误"),
        AiError::ProcessExit(Some(code)) => {
            return if english {
                format!("Harness exited with code {code}").into()
            } else {
                format!("助手退出，状态码为 {code}").into()
            };
        }
    };
    (if english { en } else { zh }).into()
}

pub(in crate::shell) fn probe(english: bool, value: ProbeCode) -> Cow<'static, str> {
    let (en, zh) = match value {
        ProbeCode::Disabled => ("Harness is disabled", "AI 助手已停用"),
        ProbeCode::UnknownAdapter => ("Unknown harness adapter", "未知的助手适配器"),
        ProbeCode::ExecutableNotFound => ("Harness executable not found", "找不到助手可执行文件"),
        ProbeCode::EmptyPath => ("Executable path is empty", "可执行文件路径为空"),
        ProbeCode::PathIsDirectory => ("Executable path is a directory", "可执行文件路径指向目录"),
        ProbeCode::NotExecutable => ("File is not executable", "文件不可执行"),
        ProbeCode::InvalidWorkingDirectory => ("Invalid working directory", "工作目录无效"),
        ProbeCode::UnresolvedPath => (
            "Could not resolve the executable path",
            "无法解析可执行文件路径",
        ),
        ProbeCode::HelpAvailable => (
            "Harness help is available, version unknown",
            "可获取助手帮助，版本未知",
        ),
        ProbeCode::Available => ("Harness is available", "助手可用"),
        ProbeCode::Timeout => ("Harness probe timed out", "助手检测超时"),
        ProbeCode::PermissionDenied => ("Permission denied", "权限不足"),
        ProbeCode::Io => (
            "Harness probe encountered an I/O error",
            "检测助手时发生 I/O 错误",
        ),
        ProbeCode::Exit(None) => (
            "Harness probe exited without a status code",
            "助手检测进程退出，未提供状态码",
        ),
        ProbeCode::Exit(Some(code)) => {
            return if english {
                format!("Harness probe exited with code {code}").into()
            } else {
                format!("助手检测进程退出，状态码为 {code}").into()
            };
        }
    };
    (if english { en } else { zh }).into()
}

pub(in crate::shell) fn installation_source(
    english: bool,
    value: InstallationSource,
) -> &'static str {
    let (en, zh) = match value {
        InstallationSource::Path => ("PATH", "PATH"),
        InstallationSource::CommonLocation => ("Common install location", "常见安装位置"),
    };
    if english { en } else { zh }
}

pub(in crate::shell) fn config_name(english: bool, value: &ConfigName) -> &str {
    let (en, zh) = match value {
        ConfigName::Model => ("Model", "模型"),
        ConfigName::ThoughtLevel => ("Thinking effort", "推理强度"),
        ConfigName::FastMode => ("Fast mode", "快速模式"),
        ConfigName::Mode => ("Mode", "模式"),
        ConfigName::Peer(text) => return text,
    };
    if english { en } else { zh }
}

pub(in crate::shell) fn choice_label(english: bool, value: &ChoiceLabel) -> &str {
    let (en, zh) = match value {
        ChoiceLabel::Standard => ("Standard", "标准"),
        ChoiceLabel::Fast => ("Fast", "快速"),
        ChoiceLabel::Peer(text) => return text,
    };
    if english { en } else { zh }
}

pub(in crate::shell) fn approval_title(english: bool, value: &ApprovalTitle) -> &str {
    let (en, zh) = match value {
        ApprovalTitle::Command => ("Command approval", "命令审批"),
        ApprovalTitle::FileChange => ("File change approval", "文件更改审批"),
        ApprovalTitle::Permission => ("Grant permissions for this turn", "授予本轮对话权限"),
        ApprovalTitle::Peer(text) => return text,
    };
    if english { en } else { zh }
}

pub(in crate::shell) fn approval_action(english: bool, value: &ApprovalAction) -> &str {
    let (en, zh) = match value {
        ApprovalAction::Allow => ("Allow", "允许"),
        ApprovalAction::Deny => ("Deny", "拒绝"),
        ApprovalAction::Peer(text) => return text,
    };
    if english { en } else { zh }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn built_in_text_uses_the_active_locale() {
        assert_eq!(
            error(true, AiError::QueueFull),
            "Session command queue is full"
        );
        assert_eq!(error(false, AiError::QueueFull), "会话命令队列已满");
        assert_eq!(
            error(true, AiError::ProcessExit(Some(23))),
            "Harness exited with code 23"
        );
        assert_eq!(
            error(false, AiError::ProcessExit(None)),
            "助手退出，未提供状态码"
        );
        assert_eq!(
            probe(false, ProbeCode::Exit(Some(-2))),
            "助手检测进程退出，状态码为 -2"
        );
        assert_eq!(
            probe(true, ProbeCode::Exit(None)),
            "Harness probe exited without a status code"
        );
        assert_eq!(
            installation_source(true, InstallationSource::CommonLocation),
            "Common install location"
        );
        assert_eq!(
            installation_source(false, InstallationSource::CommonLocation),
            "常见安装位置"
        );
        assert_eq!(config_name(false, &ConfigName::FastMode), "快速模式");
        assert_eq!(choice_label(false, &ChoiceLabel::Standard), "标准");
        assert_eq!(
            approval_title(false, &ApprovalTitle::FileChange),
            "文件更改审批"
        );
        assert_eq!(approval_action(false, &ApprovalAction::Deny), "拒绝");
    }

    #[::core::prelude::v1::test]
    fn peer_text_is_preserved_in_both_locales() {
        for english in [false, true] {
            for text in ["", " \t", " Standard 模型\n"] {
                assert_eq!(config_name(english, &ConfigName::Peer(text.into())), text);
                assert_eq!(choice_label(english, &ChoiceLabel::Peer(text.into())), text);
                assert_eq!(
                    approval_title(english, &ApprovalTitle::Peer(text.into())),
                    text
                );
                assert_eq!(
                    approval_action(english, &ApprovalAction::Peer(text.into())),
                    text
                );
            }
        }
    }
}
