//! Start suspended so the launcher cannot create children before assignment.
use super::{Instant, Process, remaining};
use std::{
    io::{self, Read},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        process::{ChildExt, CommandExt},
    },
    process::Command,
    ptr::{null, null_mut},
};

pub(in crate::adapters) use std::os::windows::io::AsRawHandle as Pipe;
pub(super) type Group = OwnedHandle;

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

// JOBOBJECT_EXTENDED_LIMIT_INFORMATION. Keep the nested struct: its
// alignment and the SIZE_T fields depend on the target pointer width.
#[repr(C)]
#[derive(Default)]
struct BasicLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    min_working_set: usize,
    max_working_set: usize,
    active_processes: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    basic: BasicLimits,
    io_counters: [u64; 6],
    process_memory: usize,
    job_memory: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const (), name: *const u16) -> RawHandle;
    fn SetInformationJobObject(
        job: RawHandle,
        class: i32,
        info: *const ExtendedLimits,
        size: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    fn ResumeThread(thread: RawHandle) -> u32;
    fn PeekNamedPipe(
        pipe: RawHandle,
        buffer: *mut u8,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        remaining: *mut u32,
    ) -> i32;
}

fn job() -> io::Result<OwnedHandle> {
    // SAFETY: both optional arguments are null. The anonymous job handle
    // is non-inheritable, and ownership transfers to OwnedHandle exactly once.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW returned a new non-null kernel handle above.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = ExtendedLimits::default();
    limits.basic.flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the class matches the live repr(C) buffer and its byte size.
    let ok = unsafe {
        SetInformationJobObject(
            raw,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &limits,
            size_of::<ExtendedLimits>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

pub(super) fn spawn(command: &mut Command, deadline: Instant) -> io::Result<Process> {
    let job = job()?;
    let handle = job.as_raw_handle();
    remaining(deadline)?;
    let process = Process {
        child: command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?,
        group: Some(job),
    };
    // SAFETY: process owns both live handles. On failure its destructor
    // kills and reaps the still-suspended launcher.
    if unsafe { AssignProcessToJobObject(handle, process.child.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Process creation may itself have exhausted the budget.
    remaining(deadline)?;
    // SAFETY: the primary thread belongs to the suspended child above.
    if unsafe { ResumeThread(process.child.main_thread_handle().as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    Ok(process)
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
