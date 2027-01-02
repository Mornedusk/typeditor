//! Custom scripts alone get raw, byte-faithful UTF-8 streams.
use super::{
    Cmd, Command, Dispatch, Event, Fault, Output, Pipes, Result, Ui, compose, with_process,
};
use crate::{AiError, SessionCapabilities};

pub(super) fn run(cmd: &mut Command, ui: &mut Ui, name: String) -> Result<()> {
    ui.emit(Event::Connected {
        session_id: String::new(),
        agent_name: name,
        capabilities: SessionCapabilities {
            supports_cancel: true,
            supports_steer: false,
            ..Default::default()
        },
    })?;
    loop {
        let Dispatch::Command(command) = ui.step(None, false)? else {
            continue;
        };
        match command {
            Cmd::SendPrompt {
                prompt,
                prior_context,
                contexts,
                quotes,
                images,
            } => {
                if !images.is_empty() {
                    ui.emit(Event::Error(AiError::ImagesUnsupported))?;
                    continue;
                }
                let body = compose(prompt, prior_context, contexts, quotes);
                match with_process(cmd, ui.pid.clone(), ui.dropped.clone(), |pipes| {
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
            Cmd::CancelTurn => {}
            Cmd::SteerTurn { .. } => ui.emit(Event::SteerRejected(AiError::UnsupportedCommand))?,
            cmd => ui.rejected(cmd, AiError::UnsupportedCommand)?,
        }
    }
}

fn turn(mut pipes: Pipes, ui: &mut Ui, body: String) -> Result<()> {
    pipes.write(body.into_bytes())?;
    drop(pipes.input.take());
    let mut pending = Vec::new();
    loop {
        let bytes = match ui.step(Some(&mut pipes), true)? {
            Dispatch::Command(Cmd::CancelTurn) => return Ok(()),
            Dispatch::Command(Cmd::SteerTurn { .. }) => {
                ui.emit(Event::SteerRejected(AiError::UnsupportedCommand))?;
                continue;
            }
            Dispatch::Command(Cmd::SendPrompt { images, .. }) if !images.is_empty() => {
                ui.command_error(None, AiError::ImagesUnsupported)?;
                continue;
            }
            Dispatch::Command(cmd) => {
                ui.rejected(cmd, AiError::TurnBusy)?;
                continue;
            }
            Dispatch::Output(Output::Eof) => {
                if !pending.is_empty() {
                    return Err(Fault::Local(AiError::InvalidUtf8));
                }
                pipes.eof()?;
                continue;
            }
            Dispatch::Output(Output::ReadFailed | Output::WriteFailed) => {
                return Err(Fault::Local(AiError::Communication));
            }
            Dispatch::Output(Output::Bytes(bytes)) => bytes,
            Dispatch::Timer => continue,
        };
        let invalid = Fault::Local(AiError::InvalidUtf8);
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
