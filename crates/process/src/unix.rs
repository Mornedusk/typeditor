use super::{ProcessTree, check_deadline, report_cleanup_error};
use std::{io, os::unix::process::CommandExt, process::Command, time::Instant};

const SIGKILL: i32 = 9;
const ESRCH: i32 = 3;

unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

pub(super) struct Group(i32);

impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: process_group(0) gave the launcher a dedicated group whose
        // positive PGID is its PID. A negative PID selects that process group.
        if unsafe { kill(-self.0, SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ESRCH) {
                report_cleanup_error(format_args!(
                    "failed to terminate process group {}: {error}",
                    self.0
                ));
            }
        }
    }
}

pub(super) fn spawn(command: &mut Command, deadline: Option<Instant>) -> io::Result<ProcessTree> {
    let child = command.process_group(0).spawn()?;
    let process = ProcessTree {
        group: Some(Group(child.id() as i32)),
        child,
    };
    check_deadline(deadline)?;
    Ok(process)
}
