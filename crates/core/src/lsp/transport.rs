use super::process::{self, Process};
use crossbeam_channel::{Receiver, Sender, bounded};
use serde_json::Value;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
};

fn read(reader: &mut impl BufRead) -> io::Result<Value> {
    const HEADER: u64 = 8192;
    const MAX_BODY: usize = 32 * 1024 * 1024;
    let mut header = reader.by_ref().take(HEADER);
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if header.read_line(&mut line)? == 0 || !line.ends_with('\n') {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Tinymist closed the stream or exceeded the header limit",
            ));
        }
        if line.trim().is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').ok_or(io::ErrorKind::InvalidData)?;
        if key.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| io::ErrorKind::InvalidData)?,
            );
        }
    }
    let mut bytes = vec![
        0;
        length
            .filter(|&n| n <= MAX_BODY)
            .ok_or(io::ErrorKind::InvalidData)?
    ];
    reader.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn write(writer: &mut impl Write, value: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    write!(writer, "Content-Length: {}\r\n\r\n", bytes.len())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

pub(super) struct Transport {
    pub incoming: Receiver<io::Result<Value>>,
    pub outgoing: Sender<Value>,
}

pub(super) fn start(path: &Path, root: &Path) -> io::Result<(Process, Transport)> {
    let mut process = process::spawn(
        Command::new(path)
            .arg("lsp")
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )?;
    let stdout = process
        .child
        .stdout
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)?;
    let mut stdin = process
        .child
        .stdin
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)?;
    let (events, incoming) = bounded(64);
    let (outgoing, frames) = bounded(128);
    let errors = events.clone();
    thread::Builder::new()
        .name("tinymist-write".into())
        .spawn(move || {
            for frame in frames {
                if let Err(e) = write(&mut stdin, &frame) {
                    let _ = errors.send(Err(e));
                    break;
                }
            }
        })?;
    thread::Builder::new()
        .name("tinymist-read".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let frame = read(&mut reader);
                let failed = frame.is_err();
                if events.send(frame).is_err() || failed {
                    break;
                }
            }
        })?;
    Ok((process, Transport { incoming, outgoing }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn split_frames_and_bounded_header() {
        let mut bytes = vec![];
        let msg = json!({"text":"中😃"});
        write(&mut bytes, &msg).unwrap();
        bytes.extend_from_slice(b"content-length: 2\r\nContent-Type: application/json\r\n\r\n{}");
        let mut reader = BufReader::with_capacity(1, bytes.as_slice());
        assert_eq!(read(&mut reader).unwrap(), msg);
        assert_eq!(read(&mut reader).unwrap(), json!({}));
        assert!(read(&mut reader).is_err());
        for bad in [
            "Content-Length: 4000000000\r\n\r\n",
            "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            "Content-Length: 4\r\n\r\n{}",
        ] {
            assert!(read(&mut bad.as_bytes()).is_err());
        }
    }
}
