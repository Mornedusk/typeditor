//! A single owner reaps the launcher and terminates its entire process tree.
use std::process::Child;
#[cfg(unix)]
use std::{io, process::Command};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Group;
#[cfg(windows)]
pub(super) use windows::spawn;

pub(super) struct Process {
    pub child: Child,
    group: Option<Group>,
}

impl Drop for Process {
    fn drop(&mut self) {
        drop(self.group.take());
        // Includes the suspended launcher on Windows job assignment failure.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
struct Group(i32);

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        // SAFETY: process_group(0) assigns a private group with PGID = child PID.
        unsafe { kill(-self.0, 9) };
    }
}

#[cfg(unix)]
pub(super) fn spawn(command: &mut Command) -> io::Result<Process> {
    use std::os::unix::process::CommandExt;
    let child = command.process_group(0).spawn()?;
    Ok(Process {
        group: Some(Group(child.id() as i32)),
        child,
    })
}
