//! Shared ownership and nonblocking reads for both probes and chat.
use std::{
    io,
    process::{Child, Command},
    time::Instant,
};

#[cfg(unix)]
#[path = "process/unix.rs"]
pub(super) mod platform;
#[cfg(windows)]
#[path = "process/windows.rs"]
pub(super) mod platform;

/// The group and direct child have exactly one owner on every return path.
/// Release the group even after a successful exit: launchers can leave
/// descendants holding copies of both write ends.
pub(super) struct Process {
    pub(super) child: Child,
    group: Option<platform::Group>,
}

impl Process {
    pub(super) fn terminate_descendants(&mut self) {
        drop(self.group.take());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.terminate_descendants();
        // Also covers a suspended Windows process whose job assignment failed.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn spawn(command: &mut Command, deadline: Instant) -> io::Result<Process> {
    platform::spawn(command, deadline)
}

fn remaining(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}
