use std::io::{self, Read};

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
    fn poll(fds: *mut PollFd, count: Nfds, timeout: i32) -> i32;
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
