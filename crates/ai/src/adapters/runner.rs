//! One subprocess and one streamed response per turn. No in-process tool loop.
mod events;
mod rpc;

use super::{
    probe,
    process::{self, Process, platform},
};
use crate::{
    ChatEvent, ChatTurnRequest, HarnessAdapter, HarnessProfile, RunningTurn, ThinkingEffort,
};
use std::{
    fmt::Write as _,
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};

/// Chosen by the adapter, never inferred from stdout. Multiple CLIs use
/// the same stdin format while exposing incompatible output formats.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputCodec {
    RawText,
    CodexJsonl,
    DshJsonl,
    AgyStreamJson,
    CustomStreamJson,
    AcpRpc,
    AppServerRpc,
}

const QUEUE_CAPACITY: usize = 128;
const RETRY: Duration = Duration::from_millis(10);

// Only static, local diagnostics reach the UI. Never format an I/O error
// or a child-supplied message, even during the initial RPC handshake.
#[derive(Debug)]
struct TurnError(&'static str);

type TurnResult<T> = Result<T, TurnError>;

impl From<io::ErrorKind> for TurnError {
    fn from(kind: io::ErrorKind) -> Self {
        Self(match kind {
            io::ErrorKind::TimedOut => "助手通信超时。",
            io::ErrorKind::BrokenPipe => "助手通信已中断。",
            io::ErrorKind::InvalidData => "助手协议数据无效。",
            _ => "助手通信失败。",
        })
    }
}

impl From<io::Error> for TurnError {
    fn from(error: io::Error) -> Self {
        error.kind().into()
    }
}

/// The single producer stops draining OS pipes when the UI falls behind.
/// No sender clone may keep a turn alive after its owner goes away.
struct EventSink {
    tx: SyncSender<ChatEvent>,
    cancel: Arc<AtomicBool>,
}

impl EventSink {
    fn channel() -> (Self, RunningTurn) {
        let (tx, events) = mpsc::sync_channel(QUEUE_CAPACITY);
        let cancel = Arc::new(AtomicBool::new(false));
        let turn = RunningTurn::new(events, cancel.clone());
        (Self { tx, cancel }, turn)
    }

    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || Arc::strong_count(&self.cancel) == 1
    }

    fn send(&self, mut event: ChatEvent) -> io::Result<()> {
        loop {
            if self.stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            match self.tx.try_send(event) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err(io::ErrorKind::BrokenPipe.into()),
                Err(TrySendError::Full(backlog)) => event = backlog,
            }
            thread::sleep(RETRY);
        }
    }

    fn finish(&self, result: TurnResult<ChatEvent>) {
        let terminal = result.unwrap_or_else(|e| ChatEvent::Failed(e.0.into()));
        if self.send(terminal).is_ok() || !self.cancel.load(Ordering::SeqCst) {
            return;
        }
        // The process tree and scoped writer are already gone. Give an active
        // receiver time to free a slot, but never strand a thread on a full
        // queue after cancellation if the receiver has stopped reading.
        for _ in 0..10 {
            match self.tx.try_send(ChatEvent::Cancelled) {
                Err(TrySendError::Full(_)) => thread::sleep(RETRY),
                _ => return,
            }
        }
    }
}

pub(super) fn effort(level: ThinkingEffort) -> &'static str {
    match level {
        ThinkingEffort::Low => "low",
        ThinkingEffort::Medium => "medium",
        ThinkingEffort::High => "high",
        ThinkingEffort::XHigh => "xhigh",
    }
}

pub(super) fn selected_model<'a>(
    profile: &'a HarnessProfile,
    request: &'a ChatTurnRequest,
) -> &'a str {
    if request.model.is_empty() {
        &profile.default_model
    } else {
        &request.model
    }
}

pub(super) fn model(cmd: &mut Command, profile: &HarnessProfile, request: &ChatTurnRequest) {
    let name = selected_model(profile, request);
    if !name.is_empty() {
        cmd.arg("--model").arg(name);
    }
}

pub(super) fn prompt(request: &ChatTurnRequest) -> String {
    let mut text = request.prompt.clone();
    for item in &request.contexts {
        let _ = write!(text, "\n\n引用 · {}", item.label);
        if let Some(path) = &item.path {
            let _ = write!(text, " · {}", path.display());
        }
        if let Some((start, end)) = item.line_range {
            let _ = write!(text, ":L{start}-{end}");
        }
        if !item.content.is_empty() {
            let _ = write!(text, "\n「{}」", item.content);
        }
    }
    text
}

pub(super) fn start<G: Send + 'static>(
    adapter: &dyn HarnessAdapter,
    profile: &HarnessProfile,
    request: ChatTurnRequest,
    codec: OutputCodec,
    configure: impl FnOnce(&mut Command, &HarnessProfile, &ChatTurnRequest) -> Result<G, String>,
) -> Result<RunningTurn, String> {
    if !profile.enabled {
        return Err("助手已禁用，未启动程序。".into());
    }
    if !adapter
        .capabilities()
        .supported_protocols
        .contains(&profile.protocol)
    {
        return Err("此助手不支持所选协议。".into());
    }
    let path =
        probe::resolve_executable(adapter, profile).ok_or("找不到可执行文件，或没有执行权限。")?;
    let cwd = profile
        .working_dir
        .as_ref()
        .unwrap_or(&request.project_root);
    if !cwd.is_dir() {
        return Err("工作目录不存在或不是目录。".into());
    }
    let cwd = std::path::absolute(cwd).map_err(|_| "无法解析工作目录。")?;
    let mut cmd = Command::new(path);
    // An adapter may own resources (e.g. a temporary configuration) until
    // its entire process tree has exited. Launch errors also drop this guard.
    let resources = configure(&mut cmd, profile, &request)?;
    cmd.current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let process = process::spawn(&mut cmd, Instant::now() + Duration::from_secs(15))
        .map_err(|_| "无法启动助手。")?;
    let (sink, turn) = EventSink::channel();
    thread::Builder::new()
        .name("harness-turn".into())
        .spawn(move || {
            let result = run(process, codec, request, &cwd, &sink);
            drop(resources);
            sink.finish(result);
        })
        .map_err(|_| "无法启动助手工作线程。")?;
    Ok(turn)
}

fn run(
    mut process: Process,
    codec: OutputCodec,
    request: ChatTurnRequest,
    cwd: &Path,
    sink: &EventSink,
) -> TurnResult<ChatEvent> {
    let mut input = process
        .child
        .stdin
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)?;
    sink.send(ChatEvent::Started {
        session_id: request.session_id.clone(),
    })?;
    // One initialize, initialized, session open and prompt at most.
    let (feed, messages) = mpsc::sync_channel::<String>(4);
    let rpc = rpc::Session::start(codec, &request, cwd, feed)?;
    let mut output = events::Stream::new(sink, codec, request.session_id);
    // A CLI may stop reading stdin while filling stdout. Keep the writer
    // scoped, and destroy the process tree before joining it on every path.
    thread::scope(|scope| {
        let writer = thread::Builder::new()
            .name("harness-stdin".into())
            .spawn_scoped(scope, move || {
                for message in messages {
                    input.write_all(message.as_bytes())?;
                    input.flush()?;
                }
                io::Result::Ok(())
            })?;
        let result = pump(process, rpc, &mut output);
        let written = writer.join().map_err(|_| TurnError("助手输入线程异常。"))?;
        if matches!(result, Ok(ChatEvent::Completed { .. })) {
            written?;
        }
        result
    })
}

fn pump(
    mut process: Process,
    mut rpc: Option<rpc::Session>,
    output: &mut events::Stream<'_>,
) -> TurnResult<ChatEvent> {
    let mut out = process
        .child
        .stdout
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)?;
    let mut buf = [0; 8192];
    let mut status = None;
    let mut running = Some(process);
    loop {
        if output.stopped() {
            return Ok(ChatEvent::Cancelled);
        }
        if let Some(child) = &mut running {
            status = child.child.try_wait()?;
            if status.is_some() {
                running.take();
            }
        }
        let m = platform::read_ready(&mut out, &mut buf)?;
        if m > 0 && status.is_none_or(|exit| exit.success()) {
            output.push(&buf[..m], &mut rpc)?;
            if rpc.as_ref().is_some_and(|s| s.done) && running.is_some() {
                return output.finish();
            }
        }
        if m > 0 {
            continue;
        }
        output.flush_text()?;
        if let Some(exit) = status {
            if !exit.success() {
                return Ok(ChatEvent::Failed(match exit.code() {
                    Some(code) => format!("助手异常退出（退出码 {code}）。"),
                    None => "助手进程异常终止。".into(),
                }));
            }
            output.flush(&mut rpc)?;
            if rpc.is_some_and(|s| !s.done) {
                return Err(TurnError("助手已退出，协议响应不完整。"));
            }
            return output.finish();
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_event_queue_can_be_cancelled_without_draining_a_single_slot() -> io::Result<()> {
        let (sink, turn) = EventSink::channel();
        for index in 0..128 {
            sink.send(ChatEvent::TextDelta(index.to_string()))?;
        }
        let (ready, saturated) = mpsc::sync_channel(0);
        let (done, stopped) = mpsc::sync_channel(0);
        let worker = thread::spawn(move || {
            let overflow = ChatEvent::TextDelta("129".into());
            let Err(TrySendError::Full(event)) = sink.tx.try_send(overflow) else {
                panic!("producer exceeded the 128-event limit");
            };
            if ready.send(()).is_err() {
                return;
            }
            let result = sink.send(event);
            assert_eq!(
                result.err().map(|e| e.kind()),
                Some(io::ErrorKind::Interrupted)
            );
            sink.finish(Ok(ChatEvent::Cancelled));
            let _ = done.send(());
        });
        let timeout = Duration::from_secs(2);
        saturated.recv_timeout(timeout).map_err(io::Error::other)?;
        assert_eq!(
            stopped.recv_timeout(3 * RETRY),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        turn.cancel();
        stopped.recv_timeout(timeout).map_err(io::Error::other)?;
        worker
            .join()
            .map_err(|_| io::Error::other("sender panic"))?;
        let backlog = turn.events.try_iter().collect::<Vec<_>>();
        assert_eq!(backlog.len(), 128);
        for (index, event) in backlog.into_iter().enumerate() {
            assert_eq!(event, ChatEvent::TextDelta(index.to_string()));
        }
        Ok(())
    }

    #[test]
    fn adjacent_deltas_merge_without_crossing_tool_events() -> TurnResult<()> {
        let (sink, turn) = EventSink::channel();
        let mut output = events::Stream::new(&sink, OutputCodec::CustomStreamJson, None);
        output.push(
            br#"{"type":"text","text":"a"}
{"type":"text","text":"b"}
{"type":"tool","name":"lookup"}
{"type":"text","text":"c"}
{"type":"text","text":"d"}
"#,
            &mut None,
        )?;
        let terminal = output.finish();
        sink.finish(terminal);
        assert_eq!(
            turn.events.try_iter().collect::<Vec<_>>(),
            [
                ChatEvent::TextDelta("ab".into()),
                ChatEvent::ToolActivity {
                    call_id: None,
                    done: false,
                    name: "lookup".into(),
                    detail: String::new()
                },
                ChatEvent::TextDelta("cd".into()),
                ChatEvent::Completed { session_id: None },
            ]
        );
        Ok(())
    }

    #[test]
    fn raw_utf8_carries_only_the_unfinished_codepoint_and_rejects_incomplete_eof() -> TurnResult<()>
    {
        let (sink, turn) = EventSink::channel();
        let mut output = events::Stream::new(&sink, OutputCodec::RawText, None);
        let body = "字🧭\0\r\n{123}\u{feff}";
        for b in body.bytes() {
            output.push(&[b], &mut None)?;
        }
        output.flush_text()?;
        let text = turn
            .events
            .try_iter()
            .map(|event| match event {
                ChatEvent::TextDelta(text) => text,
                other => panic!("unexpected {other:?}"),
            })
            .collect::<String>();
        assert_eq!(text, body);
        output.push(&[0xf0, 0x9f], &mut None)?;
        assert!(output.flush(&mut None).is_err());
        Ok(())
    }
}
