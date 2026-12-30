use super::{Instant, Process, remaining};
use std::{
    io::{self, Read},
    os::unix::process::CommandExt,
    process::Command,
};

pub(in crate::adapters) use std::os::fd::AsRawFd as Pipe;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(target_os = "linux")]
type Nfds = std::ffi::c_ulong;
#[cfg(not(target_os = "linux"))]
type Nfds = u32;

unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
    fn poll(fds: *mut PollFd, count: Nfds, timeout: i32) -> i32;
}

pub(super) struct Group(i32);

impl Drop for Group {
    fn drop(&mut self) {
        const SIGKILL: i32 = 9;
        // SAFETY: process_group(0) establishes a dedicated group whose
        // positive PGID is the child's PID. ESRCH means it is already empty.
        unsafe { kill(-self.0, SIGKILL) };
    }
}

pub(super) fn spawn(command: &mut Command, deadline: Instant) -> io::Result<Process> {
    remaining(deadline)?;
    let child = command.process_group(0).spawn()?;
    Ok(Process {
        group: Some(Group(child.id() as i32)),
        child,
    })
}

pub(in crate::adapters) fn read_ready(
    pipe: &mut (impl Pipe + Read),
    buf: &mut [u8],
) -> io::Result<usize> {
    const POLLIN: i16 = 1;
    let mut fd = PollFd {
        fd: pipe.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    };
    // SAFETY: one live pollfd, timeout zero. We hold the only reader, so
    // readiness cannot be consumed by a concurrent read.
    if unsafe { poll(&mut fd, 1, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if fd.revents & POLLIN == 0 {
        return Ok(0);
    }
    pipe.read(buf)
}
