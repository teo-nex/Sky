//! Poll engine I/O through the deadline, including after the direct CLI exits.
use super::{Capture, OUT_LIMIT, Output};
use std::io::{self, PipeReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
fn nonblocking(fd: &impl std::os::fd::AsFd) -> io::Result<()> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    Ok(fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?)
}

struct OutputPipe {
    pipe: PipeReader,
    bytes: Vec<u8>,
    eof: bool,
}

impl OutputPipe {
    fn new() -> io::Result<(Self, Stdio)> {
        let (reader, writer) = io::pipe()?;
        #[cfg(unix)]
        nonblocking(&reader)?;
        Ok((
            Self {
                pipe: reader,
                bytes: Vec::new(),
                eof: false,
            },
            writer.into(),
        ))
    }

    fn drain(&mut self) -> io::Result<bool> {
        if self.eof {
            return Ok(false);
        }
        let mut buf = [0; 32 * 1024];
        #[cfg(windows)]
        let buf = {
            let Some(available) = pipe_available(&self.pipe)? else {
                self.eof = true;
                return Ok(false);
            };
            if available == 0 {
                return Ok(false);
            }
            let len = available.min(buf.len());
            &mut buf[..len]
        };
        #[cfg(unix)]
        let buf = &mut buf[..];
        match self.pipe.read(buf) {
            Ok(0) => {
                self.eof = true;
                Ok(false)
            }
            Ok(n) => {
                self.bytes.extend_from_slice(&buf[..n]);
                Ok(true)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(windows)]
fn pipe_available(pipe: &PipeReader) -> io::Result<Option<usize>> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr::null_mut};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn PeekNamedPipe(
            pipe: *mut c_void,
            buf: *mut c_void,
            len: u32,
            read: *mut u32,
            available: *mut u32,
            left: *mut u32,
        ) -> i32;
    }
    let mut available = 0;
    // This thread is the sole reader. Only read bytes already in the pipe.
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    } != 0
    {
        return Ok(Some(available as usize));
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(109 | 232 | 233) => Ok(None), // broken, closing or disconnected pipe
        _ => Err(error),
    }
}

#[cfg(unix)]
struct Input<'a> {
    pipe: Option<io::PipeWriter>,
    remaining: &'a [u8],
}

#[cfg(unix)]
impl<'a> Input<'a> {
    fn new(input: Option<(&'a [u8], &Path)>) -> io::Result<(Self, Stdio)> {
        let remaining = input.map_or(&[][..], |(data, _)| data);
        if remaining.is_empty() {
            return Ok((
                Self {
                    pipe: None,
                    remaining,
                },
                Stdio::null(),
            ));
        }
        let (reader, writer) = io::pipe()?;
        nonblocking(&writer)?;
        Ok((
            Self {
                pipe: Some(writer),
                remaining,
            },
            reader.into(),
        ))
    }
    fn pump(&mut self) -> io::Result<bool> {
        let Some(writer) = &mut self.pipe else {
            return Ok(false);
        };
        match writer.write(&self.remaining[..self.remaining.len().min(32 * 1024)]) {
            Ok(n) => {
                self.remaining = &self.remaining[n..];
                if self.remaining.is_empty() {
                    self.pipe = None;
                }
                Ok(n > 0)
            }
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                self.pipe = None;
                Ok(false)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
    fn complete(&mut self) -> io::Result<bool> {
        Ok(self.remaining.is_empty())
    }
}

// Anonymous Windows pipe writes can block until a reader drains the pipe.
// Redirect the bounded archive from the private CLI home instead. The OS
// removes the file when its last handle closes, even if the run is cancelled.
#[cfg(windows)]
struct Input {
    file: Option<(std::fs::File, u64)>,
}

#[cfg(windows)]
impl Input {
    fn new(input: Option<(&[u8], &Path)>) -> io::Result<(Self, Stdio)> {
        use std::{io::Seek, os::windows::fs::OpenOptionsExt};
        let Some((bytes, home)) = input.filter(|(bytes, _)| !bytes.is_empty()) else {
            return Ok((Self { file: None }, Stdio::null()));
        };
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE)
            .open(home.join("stdin.tar"))?;
        file.write_all(bytes)?;
        file.rewind()?;
        let stdin = file.try_clone()?.into();
        Ok((
            Self {
                file: Some((file, bytes.len() as u64)),
            },
            stdin,
        ))
    }
    fn pump(&mut self) -> io::Result<bool> {
        Ok(false)
    }
    fn complete(&mut self) -> io::Result<bool> {
        use std::io::Seek;
        match self.file.as_mut() {
            Some((file, len)) => Ok(file.stream_position()? == *len),
            None => Ok(true),
        }
    }
}

pub(super) fn capture(
    mut cmd: Command,
    args: &[String],
    archive: Option<(&[u8], &Path)>,
    end: Instant,
    cancel: &AtomicBool,
) -> Result<Capture, String> {
    let active = || {
        if cancel.load(Ordering::Relaxed) {
            Err("CANCELLED")
        } else if Instant::now() >= end {
            Err("ROW_TIMEOUT")
        } else {
            Ok(())
        }
    };
    active()?;
    let (mut input, stdin) = Input::new(archive).map_err(|_| "Cannot open OCI input")?;
    let (mut out, stdout) = OutputPipe::new().map_err(|_| "Cannot open OCI stdout")?;
    let (mut err, stderr) = OutputPipe::new().map_err(|_| "Cannot open OCI stderr")?;
    active()?;
    let mut child = cmd
        .args(args)
        .stdin(stdin)
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .map_err(|_| "Cannot start OCI CLI")?;
    drop(cmd); // Only child-side handles may keep these pipes open.
    let mut status = None;
    let result = (|| loop {
        let wrote = if status.is_none() {
            input.pump().map_err(|_| "Cannot write OCI stdin")?
        } else {
            false
        };
        let read_out = out.drain().map_err(|_| "Cannot read OCI stdout")?;
        let read_err = err.drain().map_err(|_| "Cannot read OCI stderr")?;
        if out.bytes.len() + err.bytes.len() > OUT_LIMIT {
            return Err("OUTPUT_LIMIT".into());
        }
        if status.is_none() {
            status = child
                .try_wait()
                .map_err(|_| "Cannot wait for OCI process")?;
        }
        if let Some(status) = status.filter(|_| out.eof && err.eof) {
            if status.success() && !input.complete().map_err(|_| "Cannot check OCI stdin")? {
                return Err("Incomplete OCI input".into());
            }
            return Ok(Capture::Exited(Output {
                status,
                out: out.bytes,
                err: err.bytes,
            }));
        }
        if active().is_err() {
            return Ok(Capture::Expired {
                out: out.bytes,
                err: err.bytes,
            });
        }
        if !(wrote || read_out || read_err) {
            std::thread::sleep(
                Duration::from_millis(5).min(end.saturating_duration_since(Instant::now())),
            );
        }
    })();
    if status.is_none() {
        let _ = child.kill();
        // A non-responsive OS process may outlive its deadline. Its waiter
        // owns no captured pipes or archive buffer.
        if child.try_wait().ok().flatten().is_none() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &str = "container_engine::capture_io::tests::pipe_fixture";

    fn fixture(mode: &str, home: &Path) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", FIXTURE, "--nocapture"])
            .env("SKY_TEST_OCI_PIPE", mode)
            .env("SKY_TEST_OCI_PIPE_HOME", home);
        cmd
    }

    #[test]
    fn pipe_fixture() {
        let Ok(mode) = std::env::var("SKY_TEST_OCI_PIPE") else {
            return;
        };
        let home = std::path::PathBuf::from(std::env::var_os("SKY_TEST_OCI_PIPE_HOME").unwrap());
        match mode.as_str() {
            "inherit" => {
                let _child = fixture("hold", &home).spawn().unwrap();
                println!("capture stdout");
                eprintln!("capture stderr");
            }
            "hold" => {
                let end = Instant::now() + Duration::from_secs(8);
                while home.exists() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            "input" => {
                let mut bytes = Vec::new();
                io::stdin().read_to_end(&mut bytes).unwrap();
                assert!(bytes.iter().all(|&b| b == 42));
                println!("read {} bytes", bytes.len());
            }
            _ => panic!("unexpected fixture mode"),
        }
    }

    #[test]
    fn deadline_covers_inherited_pipes_after_cli_exit() {
        let home = std::env::temp_dir().join(format!("sky-oci-held-pipe-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let start = Instant::now();
        let result = capture(
            fixture("inherit", &home),
            &[],
            None,
            start + Duration::from_secs(1),
            &AtomicBool::new(false),
        );
        std::fs::remove_dir(&home).unwrap(); // release the fixture grandchild
        let Capture::Expired { out, err } = result.unwrap() else {
            panic!("expected capture expiry")
        };
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(String::from_utf8_lossy(&out).contains("capture stdout"));
        assert!(String::from_utf8_lossy(&err).contains("capture stderr"));
    }

    #[test]
    fn complete_input_exceeds_pipe_capacity() {
        let home =
            std::env::temp_dir().join(format!("sky-oci-archive-input-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let bytes = vec![42; 256 * 1024];
        let result = capture(
            fixture("input", &home),
            &[],
            Some((&bytes, &home)),
            Instant::now() + Duration::from_secs(8),
            &AtomicBool::new(false),
        );
        std::fs::remove_dir(&home).unwrap();
        let Capture::Exited(output) = result.unwrap() else {
            panic!("unexpected expiry")
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.err)
        );
        assert!(String::from_utf8_lossy(&output.out).contains("read 262144 bytes"));
    }
}
