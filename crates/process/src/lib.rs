//! Owns a launcher and its operating-system process group or job.

use std::{
    fmt,
    io::{self, Write},
    process::{Child, Command},
    time::Instant,
};

#[cfg(unix)]
#[path = "unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

/// Owns the launcher and its process group or job until cleanup.
///
/// On Unix, call [`Self::terminate_descendants`] or drop the tree promptly
/// after reaping the launcher. Once the group is empty and the launcher has
/// been reaped, the OS can reuse the group ID. Do not retain a stale group ID.
pub struct ProcessTree {
    pub child: Child,
    group: Option<platform::Group>,
}

impl ProcessTree {
    /// Starts a launcher with an optional deadline for process creation.
    pub fn spawn(command: &mut Command, deadline: Option<Instant>) -> io::Result<Self> {
        check_deadline(deadline)?;
        platform::spawn(command, deadline)
    }

    /// Terminates the group or job once, including the launcher if still
    /// running. The launcher and its pipes remain available for reading
    /// and waiting.
    pub fn terminate_descendants(&mut self) {
        drop(self.group.take());
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.terminate_descendants();
        // Also covers a suspended launcher that never joined the Windows job.
        if let Err(error) = self.child.kill()
            && !matches!(self.child.try_wait(), Ok(Some(_)))
        {
            report_cleanup_error(format_args!(
                "failed to terminate launcher {}: {error}",
                self.child.id()
            ));
        }
        if let Err(error) = self.child.wait() {
            report_cleanup_error(format_args!(
                "failed to reap launcher {}: {error}",
                self.child.id()
            ));
        }
    }
}

fn report_cleanup_error(message: fmt::Arguments<'_>) {
    if let Err(stderr_error) = writeln!(io::stderr().lock(), "{message}") {
        // An unavailable diagnostic stream must never interrupt cleanup.
        drop(stderr_error);
    }
}

fn check_deadline(deadline: Option<Instant>) -> io::Result<()> {
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
