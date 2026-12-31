//! Custom scripts alone get raw, byte-faithful UTF-8 streams.
use super::{Cmd, Command, Event, Fault, Pipes, Result, Ui, compose, with_process};
use crate::SessionCapabilities;

pub(super) fn run(cmd: &mut Command, ui: &mut Ui, name: String) -> Result<()> {
    ui.emit(Event::Connected {
        session_id: String::new(),
        agent_name: name,
        capabilities: SessionCapabilities {
            supports_cancel: true,
            ..Default::default()
        },
    })?;
    loop {
        let command = match ui.next()? {
            Some(c) => c,
            None => ui.incoming.recv().map_err(|_| Fault::Stop)?,
        };
        match command {
            Cmd::SendPrompt {
                prompt,
                prior_context,
                contexts,
                quotes,
            } => {
                let body = compose(prompt, prior_context, contexts, quotes);
                match with_process(cmd, ui.pid.clone(), |pipes| {
                    ui.emit(Event::TurnStarted { turn_id: None })?;
                    turn(pipes, ui, body)
                }) {
                    Ok(()) => ui.emit(Event::TurnCancelled)?,
                    Err(Fault::Exit(status)) if status.success() => {
                        ui.emit(Event::TurnCompleted { session_id: None })?
                    }
                    Err(error) => ui.report(error)?,
                }
            }
            Cmd::Shutdown => return Err(Fault::Stop),
            Cmd::CancelTurn => {
                ui.flag.store(false, std::sync::atomic::Ordering::SeqCst);
            }
            cmd => ui.rejected(cmd, "自定义脚本不支持此操作。")?,
        }
    }
}

fn turn(mut pipes: Pipes, ui: &mut Ui, body: String) -> Result<()> {
    pipes.write(body.into_bytes())?;
    pipes.input.take();
    let mut pending = Vec::new();
    loop {
        match ui.next()? {
            Some(Cmd::CancelTurn) => return Ok(()),
            Some(cmd) => ui.rejected(cmd, "请等待脚本执行完成。")?,
            None => {}
        }
        let Some(bytes) = pipes.read()? else {
            ui.flush()?;
            continue;
        };
        let invalid = Fault::Local("脚本未返回有效的 UTF-8 文本。");
        if bytes.is_empty() {
            return Err(if pending.is_empty() {
                pipes.closed()
            } else {
                invalid
            });
        }
        pending.extend_from_slice(&bytes);
        let n = match std::str::from_utf8(&pending) {
            Ok(text) => text.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => return Err(invalid),
        };
        ui.delta(
            std::str::from_utf8(&pending[..n]).map_err(|_| invalid)?,
            false,
        )?;
        pending.drain(..n);
    }
}
