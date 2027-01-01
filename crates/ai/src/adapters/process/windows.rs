use std::{
    io::{self, Read},
    os::windows::io::RawHandle,
    ptr::null_mut,
};

pub(in crate::adapters) use std::os::windows::io::AsRawHandle as Pipe;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn PeekNamedPipe(
        pipe: RawHandle,
        buffer: *mut u8,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        remaining: *mut u32,
    ) -> i32;
}

pub(in crate::adapters) fn read_ready(
    pipe: &mut (impl Pipe + Read),
    buf: &mut [u8],
) -> io::Result<usize> {
    let mut available = 0;
    // SAFETY: the pipe is live, the count is writable, and no payload is
    // requested. This probe owns the only reader, so no bytes can be stolen.
    let ok = unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Ok(0);
        }
        return Err(error);
    }
    let count = buf.len().min(available as usize);
    if count == 0 {
        return Ok(0);
    }
    pipe.read(&mut buf[..count])
}
