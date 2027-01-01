use super::{ProcessTree, check_deadline};
use std::{
    io,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        process::{ChildExt, CommandExt},
    },
    process::Command,
    ptr::null,
    time::Instant,
};

pub(super) type Group = OwnedHandle;

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

// JOBOBJECT_EXTENDED_LIMIT_INFORMATION contains pointer-width SIZE_T fields
// and embeds JOBOBJECT_BASIC_LIMIT_INFORMATION with its trailing padding.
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
}

fn job() -> io::Result<Group> {
    // SAFETY: null attributes create a noninheritable handle and a null name
    // creates an anonymous job. Neither pointer is dereferenced.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call returned a new owned kernel handle.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let limits = ExtendedLimits {
        basic: BasicLimits {
            flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            ..BasicLimits::default()
        },
        ..ExtendedLimits::default()
    };
    // SAFETY: the handle is live, and the initialized repr(C) buffer and its
    // byte size match the requested information class.
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &limits,
            size_of::<ExtendedLimits>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

pub(super) fn spawn(command: &mut Command, deadline: Option<Instant>) -> io::Result<ProcessTree> {
    let job = job()?;
    let handle = job.as_raw_handle();
    check_deadline(deadline)?;
    let process = ProcessTree {
        child: command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?,
        group: Some(job),
    };
    check_deadline(deadline)?;
    // SAFETY: both handles are live and owned by process. The primary thread
    // remains suspended so no descendants can escape before assignment.
    if unsafe { AssignProcessToJobObject(handle, process.child.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    check_deadline(deadline)?;
    // SAFETY: the live thread handle belongs to the just-assigned launcher
    // and its initial suspension was requested at creation.
    if unsafe { ResumeThread(process.child.main_thread_handle().as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    Ok(process)
}
