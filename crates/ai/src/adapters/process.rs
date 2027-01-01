//! Nonblocking reads from probe output pipes.

#[cfg(unix)]
#[path = "process/unix.rs"]
pub(super) mod platform;
#[cfg(windows)]
#[path = "process/windows.rs"]
pub(super) mod platform;
