use super::ProcessTree;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);
const ROLE: &str = "TYPEDITOR_PROCESS_FIXTURE";
const READY: &str = "typeditor-process: ready";

fn fixture(role: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "tests::normal_exit_without_deadline",
            "--nocapture",
        ])
        .env(ROLE, role);
    command
}

#[test]
fn normal_exit_without_deadline() {
    match env::var(ROLE).as_deref() {
        Ok("exit") => {}
        Ok("launcher") => {
            let mut command = fixture("holder");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            let descendant = command
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            // The descendant outlives this launcher and inherits its pipes.
            drop(descendant);
        }
        Ok("holder") => {
            println!("{READY}");
            io::stdout().flush().unwrap();
            eprintln!("{READY}");
            // Bound fixture lifetime even if process cleanup is broken.
            let end = Instant::now() + TIMEOUT * 3;
            while let Some(remaining) = end.checked_duration_since(Instant::now()) {
                thread::park_timeout(remaining);
            }
            panic!("pipe holder outlived its test");
        }
        Err(env::VarError::NotPresent) => {
            let mut process = ProcessTree::spawn(
                fixture("exit").stdout(Stdio::null()).stderr(Stdio::null()),
                None,
            )
            .unwrap();
            assert!(wait_bounded(&mut process.child).success());
        }
        role => panic!("unexpected fixture role: {role:?}"),
    }
}

fn spawn(role: &str) -> ProcessTree {
    ProcessTree::spawn(
        fixture(role)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
        Some(Instant::now() + TIMEOUT),
    )
    .unwrap()
}

fn wait_bounded(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "launcher did not exit");
        thread::park_timeout(Duration::from_millis(1));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PipeEvent {
    Ready,
    Eof,
}

fn pipe_events(pipe: impl Read + Send + 'static) -> Receiver<PipeEvent> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            if line.unwrap().ends_with(READY) && sender.send(PipeEvent::Ready).is_err() {
                return;
            }
        }
        // A disconnected receiver means the test already stopped observing.
        drop(sender.send(PipeEvent::Eof));
    });
    receiver
}

fn expect_event(pipe: &Receiver<PipeEvent>, expected: PipeEvent) {
    assert_eq!(pipe.recv_timeout(TIMEOUT).unwrap(), expected);
}

#[test]
fn expired_deadline_precedes_launch() {
    // This program cannot be launched. With no deadline the OS reports a
    // launch error. An expired deadline must take precedence over that error.
    let mut command = Command::new("");
    let Err(error) = ProcessTree::spawn(&mut command, None) else {
        panic!("empty program name unexpectedly launched");
    };
    assert_ne!(error.kind(), io::ErrorKind::TimedOut);
    let Err(error) = ProcessTree::spawn(&mut command, Some(Instant::now())) else {
        panic!("expired deadline unexpectedly allowed launch");
    };
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn terminate_kills_direct_child_and_keeps_it_waitable() {
    let mut process = spawn("holder");
    let stdout = pipe_events(process.child.stdout.take().unwrap());
    expect_event(&stdout, PipeEvent::Ready);
    assert!(process.child.try_wait().unwrap().is_none());
    process.terminate_descendants();
    process.terminate_descendants();
    // Windows job-close termination can give the launcher a zero exit code.
    let status = wait_bounded(&mut process.child);
    assert_eq!(process.child.wait().unwrap(), status);
    expect_event(&stdout, PipeEvent::Eof);
}

#[test]
fn drop_kills_and_reaps_direct_child() {
    let mut process = spawn("holder");
    let stdout = pipe_events(process.child.stdout.take().unwrap());
    expect_event(&stdout, PipeEvent::Ready);

    #[cfg(unix)]
    let pid = process.child.id() as i32;
    #[cfg(windows)]
    let handle = {
        use std::os::windows::io::AsHandle;
        process.child.as_handle().try_clone_to_owned().unwrap()
    };

    drop(process);

    #[cfg(unix)]
    {
        const WNOHANG: i32 = 1;
        const ECHILD: i32 = 10;
        unsafe extern "C" {
            fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        }
        // SAFETY: this is the launched PID, a null status discards the status,
        // and WNOHANG makes the observation nonblocking.
        assert_eq!(unsafe { waitpid(pid, std::ptr::null_mut(), WNOHANG) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(ECHILD));
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, RawHandle};
        const WAIT_OBJECT_0: u32 = 0;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
        }
        // SAFETY: the duplicate is a live process handle with wait access,
        // and a zero timeout checks its signaled state without blocking.
        assert_eq!(
            unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) },
            WAIT_OBJECT_0
        );
    }
    expect_event(&stdout, PipeEvent::Eof);
}

fn exited_launcher() -> (ProcessTree, Receiver<PipeEvent>, Receiver<PipeEvent>) {
    let mut process = spawn("launcher");
    let stdout = pipe_events(process.child.stdout.take().unwrap());
    let stderr = pipe_events(process.child.stderr.take().unwrap());
    expect_event(&stdout, PipeEvent::Ready);
    expect_event(&stderr, PipeEvent::Ready);
    assert!(wait_bounded(&mut process.child).success());
    assert_eq!(stdout.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(stderr.try_recv(), Err(TryRecvError::Empty));
    (process, stdout, stderr)
}

#[test]
fn terminate_releases_descendant_pipes_after_launcher_exit() {
    let (mut process, stdout, stderr) = exited_launcher();
    process.terminate_descendants();
    process.terminate_descendants();
    expect_event(&stdout, PipeEvent::Eof);
    expect_event(&stderr, PipeEvent::Eof);
    assert!(process.child.wait().unwrap().success());
}

#[test]
fn drop_releases_descendant_pipes_after_launcher_exit() {
    let (process, stdout, stderr) = exited_launcher();
    drop(process);
    expect_event(&stdout, PipeEvent::Eof);
    expect_event(&stderr, PipeEvent::Eof);
}
