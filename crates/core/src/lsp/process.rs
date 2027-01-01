use std::{io, process::Command};

pub(super) use typeditor_process::ProcessTree as Process;

pub(super) fn spawn(command: &mut Command) -> io::Result<Process> {
    Process::spawn(command, None)
}
