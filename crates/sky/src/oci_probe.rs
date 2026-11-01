// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0
#[derive(Debug,Clone,Copy,PartialEq,Eq)] pub enum CaptureStatus {Completed,Cancelled,TimedOut,OutputLimit,IoError,Uncertain}
pub struct Capture {
 pub status:CaptureStatus,pub stdout:Vec<u8>,pub stderr:Vec<u8>,pub exit_code:Option<i32>,
 pub child_reaped:bool,pub pipes_closed:bool,pub output_complete:bool,
 pub signals_before_reap:u32,pub signals_after_reap:u32,pub wall_seconds:f64,
 pub unreaped_child:Option<std::process::Child>,pub scope_cleanup_verified:bool
}
pub(crate) fn pending_capture(child:std::process::Child,start:std::time::Instant)->Capture {
 Capture {
  status: CaptureStatus::Uncertain,
  stdout: Vec::<u8>::default(),
  stderr: Vec::<u8>::default(),
  exit_code: None,
  child_reaped: false,
  pipes_closed: false,
  output_complete: false,
  signals_before_reap: 0,
  signals_after_reap: 0,
  wall_seconds: start.elapsed().as_secs_f64(),
  unreaped_child: Some(child),
  scope_cleanup_verified: false,
 }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadEvent {
    Data,
    Idle,
    Eof,
    Interrupted,
    Overflow,
    IoError,
}

pub(crate) struct PipeState<R> {
    pub(crate) reader: Option<R>,
    pub(crate) buf: Vec<u8>,
    pub(crate) eof: bool,
}

impl<R: std::io::Read> PipeState<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader: Some(reader),
            buf: Vec::with_capacity(4096),
            eof: false,
        }
    }

    pub(crate) fn poll_read(&mut self) -> ReadEvent {
        if self.buf.len() > 65536 || self.buf.capacity() > 65536 {
            return ReadEvent::IoError;
        }
        if self.eof {
            return ReadEvent::Eof;
        }
        let reader = match self.reader.as_mut() {
            Some(r) => r,
            None => return ReadEvent::IoError,
        };

        let mut stack = [0u8; 4096];
        let n = match reader.read(&mut stack) {
            Ok(n) => n,
            Err(e) => match e.kind() {
                std::io::ErrorKind::WouldBlock => return ReadEvent::Idle,
                std::io::ErrorKind::Interrupted => return ReadEvent::Interrupted,
                _ => return ReadEvent::IoError,
            },
        };

        if n == 0 {
            self.eof = true;
            return ReadEvent::Eof;
        }

        if n > 4096 {
            return ReadEvent::IoError;
        }

        let current_len = self.buf.len();
        let remaining = 65536 - current_len;
        let allowed = std::cmp::min(n, remaining);
        let new_len = current_len + allowed;

        if self.buf.capacity() < new_len {
            if self.buf.try_reserve_exact(allowed).is_err() {
                return ReadEvent::IoError;
            }
        }

        self.buf.extend_from_slice(&stack[..allowed]);

        if n > remaining {
            ReadEvent::Overflow
        } else {
            ReadEvent::Data
        }
    }

    pub(crate) fn close(&mut self) -> bool {
        self.reader.take();
        self.reader.is_none()
    }
}
pub(crate) fn valid_home(home: &std::path::Path) -> bool {
    let raw = home.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.len() > 4096 {
        return false;
    }

    let s = match home.to_str() {
        Some(val) => val,
        None => return false,
    };

    for ch in s.chars() {
        if ch.is_control() {
            return false;
        }
    }

    let s_bytes = s.as_bytes();
    if s_bytes[0] != b'/' || s_bytes.len() <= 1 || s_bytes[s_bytes.len() - 1] == b'/' {
        return false;
    }

    for seg in s[1..].split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
    }

    if !home.is_absolute() {
        return false;
    }

    let mut has_normal = false;
    for comp in home.components() {
        match comp {
            std::path::Component::RootDir => {}
            std::path::Component::Normal(_) => {
                has_normal = true;
            }
            _ => return false,
        }
    }

    has_normal
}

pub(crate) fn set_nonblocking(fd: std::ffi::c_int) -> Result<(), ()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        unsafe extern "C" {
            fn fcntl(fd: std::ffi::c_int, cmd: std::ffi::c_int, ...) -> std::ffi::c_int;
        }

        const F_GETFL: std::ffi::c_int = 3;
        const F_SETFL: std::ffi::c_int = 4;

        #[cfg(target_os = "macos")]
        const O_NONBLOCK: std::ffi::c_int = 4;
        #[cfg(target_os = "linux")]
        const O_NONBLOCK: std::ffi::c_int = 2048;

        let flags = unsafe { fcntl(fd, F_GETFL) };
        if flags < 0 {
            return Err(());
        }

        let res = unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) };
        if res < 0 {
            return Err(());
        }

        Ok(())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = fd;
        Err(())
    }
}
// Sky by NEXCORE
// Created by Teo
// Copyright(c)2026Teo
// MPL-2.0
pub(crate) fn collect_child(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Capture {
    let start = std::time::Instant::now();

    if timeout.is_zero() || timeout > std::time::Duration::from_secs(55) {
        return pending_capture(child, start);
    }
    if child.stdin.is_some() || child.stdout.is_none() || child.stderr.is_none() {
        return pending_capture(child, start);
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        return pending_capture(child, start);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        let stdout_fd = match child.stdout.as_ref() {
            Some(out) => out.as_raw_fd(),
            None => return pending_capture(child, start),
        };
        let stderr_fd = match child.stderr.as_ref() {
            Some(err) => err.as_raw_fd(),
            None => return pending_capture(child, start),
        };

        if set_nonblocking(stdout_fd).is_err() || set_nonblocking(stderr_fd).is_err() {
            return pending_capture(child, start);
        }

        let stdout_handle = match child.stdout.take() {
            Some(h) => h,
            None => return pending_capture(child, start),
        };
        let stderr_handle = match child.stderr.take() {
            Some(h) => h,
            None => return pending_capture(child, start),
        };

        let mut stdout_pipe = PipeState::new(stdout_handle);
        let mut stderr_pipe = PipeState::new(stderr_handle);

        let normal_deadline = start + timeout;
        let mut held_child: Option<std::process::Child> = Some(child);
        let mut child_reaped = false;
        let mut exit_code: Option<i32> = None;
        let mut signals_before_reap: u32 = 0;
        let mut first_cause: Option<CaptureStatus> = None;
        let mut cleanup_deadline: Option<std::time::Instant> = None;
        let mut uncertain_ownership = false;

        let mut poll_exit = |hc: &mut Option<std::process::Child>,
                             cr: &mut bool,
                             ec: &mut Option<i32>,
                             uo: &mut bool,
                             cd: &mut Option<std::time::Instant>| {
            if *uo || *cr {
                return;
            }
            if let Some(c) = hc.as_mut() {
                match c.try_wait() {
                    Ok(Some(status)) => {
                        *cr = true;
                        *ec = status.code();
                        *hc = None;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        *uo = true;
                        if cd.is_none() {
                            *cd = Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                    }
                }
            }
        };

        let mut kill_if_needed = |hc: &mut Option<std::process::Child>,
                                  cr: &mut bool,
                                  ec: &mut Option<i32>,
                                  uo: &mut bool,
                                  cd: &mut Option<std::time::Instant>,
                                  sbr: &mut u32| {
            if *uo || *cr || *sbr >= 1 {
                return;
            }
            if let Some(c) = hc.as_mut() {
                match c.try_wait() {
                    Ok(Some(status)) => {
                        *cr = true;
                        *ec = status.code();
                        *hc = None;
                    }
                    Ok(None) => {
                        *sbr += 1;
                        let _ = c.kill();
                    }
                    Err(_) => {
                        *uo = true;
                        if cd.is_none() {
                            *cd = Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                    }
                }
            }
        };

        loop {
            let now = std::time::Instant::now();

            if cleanup_deadline.is_none() {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    if first_cause.is_none() {
                        first_cause = Some(CaptureStatus::Cancelled);
                    }
                } else if now >= normal_deadline {
                    if first_cause.is_none() {
                        first_cause = Some(CaptureStatus::TimedOut);
                    }
                }
            }

            if first_cause.is_some() && cleanup_deadline.is_none() {
                cleanup_deadline = Some(now + std::time::Duration::from_millis(250));
                kill_if_needed(
                    &mut held_child,
                    &mut child_reaped,
                    &mut exit_code,
                    &mut uncertain_ownership,
                    &mut cleanup_deadline,
                    &mut signals_before_reap,
                );
            }

            if let Some(dl) = cleanup_deadline {
                if (child_reaped && stdout_pipe.eof && stderr_pipe.eof) || (now >= dl) {
                    break;
                }
            } else if child_reaped && stdout_pipe.eof && stderr_pipe.eof {
                break;
            }

            poll_exit(
                &mut held_child,
                &mut child_reaped,
                &mut exit_code,
                &mut uncertain_ownership,
                &mut cleanup_deadline,
            );

            let mut had_progress = false;

            if !stdout_pipe.eof {
                match stdout_pipe.poll_read() {
                    ReadEvent::Data => {
                        had_progress = true;
                    }
                    ReadEvent::Eof => {
                        had_progress = true;
                    }
                    ReadEvent::Overflow => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::OutputLimit);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::IoError => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::IoError);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::Idle | ReadEvent::Interrupted => {}
                }
            }

            if !stderr_pipe.eof {
                match stderr_pipe.poll_read() {
                    ReadEvent::Data => {
                        had_progress = true;
                    }
                    ReadEvent::Eof => {
                        had_progress = true;
                    }
                    ReadEvent::Overflow => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::OutputLimit);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::IoError => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::IoError);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::Idle | ReadEvent::Interrupted => {}
                }
            }

            if let Some(dl) = cleanup_deadline {
                if (child_reaped && stdout_pipe.eof && stderr_pipe.eof)
                    || (std::time::Instant::now() >= dl)
                {
                    break;
                }
            } else if child_reaped && stdout_pipe.eof && stderr_pipe.eof {
                break;
            }

            if !had_progress {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        let stdout_closed = stdout_pipe.close();
        let stderr_closed = stderr_pipe.close();
        let pipes_closed = stdout_closed && stderr_closed;

        let status = if uncertain_ownership || !child_reaped {
            CaptureStatus::Uncertain
        } else if let Some(cause) = first_cause {
            cause
        } else if stdout_pipe.eof && stderr_pipe.eof {
            CaptureStatus::Completed
        } else {
            CaptureStatus::Uncertain
        };

        let output_complete = status == CaptureStatus::Completed
            && child_reaped
            && stdout_pipe.eof
            && stderr_pipe.eof
            && first_cause.is_none();

        Capture {
            status,
            stdout: stdout_pipe.buf,
            stderr: stderr_pipe.buf,
            exit_code,
            child_reaped,
            pipes_closed,
            output_complete,
            signals_before_reap,
            signals_after_reap: 0,
            wall_seconds: start.elapsed().as_secs_f64(),
            unreaped_child: held_child,
            scope_cleanup_verified: false,
        }
    }
}
pub fn machine_state_probe(
    plan: &crate::oci_roles::Plan,
    home: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (plan, home, cancel);
        return Err("INVALID_PROBE");
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let home_len = home.as_os_str().as_encoded_bytes().len();
        if !(1..=4096).contains(&home_len) {
            return Err("INVALID_PROBE");
        }
        let argv = plan.argv();
        if argv.len() != 6 {
            return Err("INVALID_PROBE");
        }
        for arg in argv.iter().take(6) {
            let len = arg.as_bytes().len();
            if !(1..=1024).contains(&len) {
                return Err("INVALID_PROBE");
            }
        }
        let timeout_secs = plan.timeout_seconds();
        if !(1..=55).contains(&timeout_secs) {
            return Err("INVALID_PROBE");
        }
        if !valid_home(home) {
            return Err("INVALID_PROBE");
        }
        if plan.role() != "machine-state" {
            return Err("INVALID_PROBE");
        }
        const EXPECTED_ARGV: [&str; 6] = [
            "/opt/homebrew/bin/podman",
            "machine",
            "inspect",
            "sky-m3b",
            "--format",
            "{{.State}}",
        ];
        for (actual, &expected) in argv.iter().zip(EXPECTED_ARGV.iter()) {
            if actual.as_str() != expected {
                return Err("INVALID_PROBE");
            }
        }
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("CANCELLED");
        }
        let mut cmd = std::process::Command::new("/opt/homebrew/bin/podman");
        cmd.args(["machine", "inspect", "sky-m3b", "--format", "{{.State}}"]);
        cmd.env_clear();
        cmd.env("HOME", home);
        cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        cmd.env("LANG", "C");
        cmd.current_dir(home);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        let child = cmd.spawn().map_err(|_| "SPAWN_FAILED")?;
        let timeout = std::time::Duration::from_secs(timeout_secs);
        Ok(collect_child(child, timeout, cancel))
    }
}
pub fn read_only_probe(
    plan: &crate::oci_roles::Plan,
    home: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (plan, home, cancel);
        return Err("INVALID_PROBE");
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let home_len = home.as_os_str().as_encoded_bytes().len();
        if !(1..=4096).contains(&home_len) {
            return Err("INVALID_PROBE");
        }
        let argv = plan.argv();
        if !(1..=9).contains(&argv.len()) {
            return Err("INVALID_PROBE");
        }
        let mut total_len: usize = 0;
        for arg in argv {
            let len = arg.as_bytes().len();
            if !(1..=1024).contains(&len) {
                return Err("INVALID_PROBE");
            }
            match total_len.checked_add(len) {
                Some(next) if next <= 8192 => total_len = next,
                _ => return Err("INVALID_PROBE"),
            }
        }
        let timeout_secs = plan.timeout_seconds();
        if !(1..=55).contains(&timeout_secs) {
            return Err("INVALID_PROBE");
        }
        if !valid_home(home) {
            return Err("INVALID_PROBE");
        }
        let role = plan.role();
        if role == "machine-state" {
            return machine_state_probe(plan, home, cancel);
        }
        let is_valid = match role {
            "rootless-info" => {
                const EXPECTED: &[&str] = &[
                    "/opt/homebrew/bin/podman",
                    "--remote",
                    "--connection",
                    "sky-m3b",
                    "info",
                    "--format",
                    "{{.Host.Security.Rootless}}",
                ];
                argv.len() == EXPECTED.len()
                    && argv.iter().zip(EXPECTED.iter()).all(|(a, &e)| a.as_str() == e)
            }
            "list-containers" => {
                const EXPECTED: &[&str] = &[
                    "/opt/homebrew/bin/podman",
                    "--remote",
                    "--connection",
                    "sky-m3b",
                    "ps",
                    "-a",
                    "--no-trunc",
                    "--format",
                    "{{.ID}}",
                ];
                argv.len() == EXPECTED.len()
                    && argv.iter().zip(EXPECTED.iter()).all(|(a, &e)| a.as_str() == e)
            }
            "image-exists" | "image-inspect" => {
                let subcmd = if role == "image-exists" { "exists" } else { "inspect" };
                let expected_prefix: &[&str] = &[
                    "/opt/homebrew/bin/podman",
                    "--remote",
                    "--connection",
                    "sky-m3b",
                    "image",
                    subcmd,
                ];
                if argv.len() != 7 {
                    false
                } else if !argv[..6].iter().zip(expected_prefix.iter()).all(|(a, &e)| a.as_str() == e) {
                    false
                } else {
                    let image = argv[6].as_bytes();
                    let prefix: &[u8] = if image.starts_with(b"docker.io/library/rust@sha256:") {
                        b"docker.io/library/rust@sha256:"
                    } else if image.starts_with(b"docker.io/library/python@sha256:") {
                        b"docker.io/library/python@sha256:"
                    } else {
                        b"docker.io/library/node@sha256:"
                    };
                    if image.len() == prefix.len() + 64 && image.starts_with(prefix) {
                        image[prefix.len()..].iter().all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    } else {
                        false
                    }
                }
            }
            _ => false,
        };
        if !is_valid {
            return Err("INVALID_PROBE");
        }
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("CANCELLED");
        }
        let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
        let mut cmd = podman_command(home, &args, cancel)?;
        cmd.env_clear();
        cmd.env("HOME", home.as_os_str());
        cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        cmd.env("LANG", "C");
        cmd.current_dir(home);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        let child = cmd.spawn().map_err(|_| "SPAWN_FAILED")?;
        let timeout = std::time::Duration::from_secs(timeout_secs);
        Ok(collect_child(child, timeout, cancel))
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestRole {
    BootId,
    UserUid,
    UserGid,
    VirtiofsMounts,
    CanonicalStage,
    StageIdentity,
    NoUsers,
    NoPrivate,
    NoVarFolders,
    MountInfo,
}

fn guest_command(home: &std::path::Path, args: &[&str], cancel: &std::sync::atomic::AtomicBool)
    -> Result<std::process::Command, &'static str> {
    #[cfg(target_os = "macos")]
    { crate::guest_transport::command(home, args, cancel) }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (home, cancel);
        let mut command = std::process::Command::new("/opt/homebrew/bin/podman");
        command.args(["machine", "ssh", "sky-m3b"]).args(args);
        Ok(command)
    }
}

fn podman_command(home: &std::path::Path, args: &[&str], cancel: &std::sync::atomic::AtomicBool)
    -> Result<std::process::Command, &'static str> {
    #[cfg(target_os = "macos")]
    { crate::guest_transport::podman_command(home, args, cancel) }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (home, cancel);
        let mut command = std::process::Command::new("/opt/homebrew/bin/podman");
        command.args(args);
        Ok(command)
    }
}

fn collect_guest(child: std::process::Child, cancel: &std::sync::atomic::AtomicBool) -> Capture {
    let capture = collect_child(child, std::time::Duration::from_secs(8), cancel);
    #[cfg(target_os = "macos")]
    crate::guest_transport::observe(&capture);
    capture
}

pub fn guest_probe(
    home: &std::path::Path,
    role: GuestRole,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (home, role, cancel);
        return Err("INVALID_PROBE");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let home_len = home.as_os_str().as_encoded_bytes().len();
        if home_len < 1 || home_len > 4096 {
            return Err("INVALID_PROBE");
        }

        if !valid_home(home) {
            return Err("INVALID_PROBE");
        }

        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("CANCELLED");
        }

        let role_args: &[&str] = match role {
            GuestRole::BootId => &["cat", "/proc/sys/kernel/random/boot_id"],
            GuestRole::UserUid => &["id", "-u"],
            GuestRole::UserGid => &["id", "-g"],
            GuestRole::VirtiofsMounts => &["findmnt", "-t", "virtiofs", "-o", "SOURCE,TARGET,FSTYPE", "-n"],
            GuestRole::CanonicalStage => &["readlink", "-f", "/home/core/sky-stage"],
            GuestRole::StageIdentity => &["stat", "--format=%d:%i:%u:%g:%a:%F", "/home/core/sky-stage", "/var/home/core/sky-stage"],
            GuestRole::NoUsers => &["test", "!", "-e", "/Users"],
            GuestRole::NoPrivate => &["test", "!", "-e", "/private"],
            GuestRole::NoVarFolders => &["test", "!", "-e", "/var/folders"],
            GuestRole::MountInfo => &["cat", "/proc/self/mountinfo"],
        };

        let mut cmd = guest_command(home, role_args, cancel)?;
        cmd.env_clear();
        cmd.env("HOME", home.as_os_str());
        cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        cmd.env("LANG", "C");
        cmd.current_dir(home);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return Err("SPAWN_FAILED"),
        };

        Ok(collect_guest(child, cancel))
    }
}



pub const CONTAINER_PROBE_BOUNDS: &str = "CONTAINER_PROBE_BOUNDS";
pub const INVALID_CONTAINER_PROBE: &str = "INVALID_CONTAINER_PROBE";

pub fn probe_container_spec(
    home: &std::path::Path,
    cid: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    let home_bytes = home.as_os_str().as_encoded_bytes();
    let home_len = home_bytes.len();
    let cid_len = cid.len();

    if !(1..=4096).contains(&home_len) || !(1..=64).contains(&cid_len) {
        return Err(CONTAINER_PROBE_BOUNDS);
    }

    if !valid_home(home) || home_bytes.contains(&b'\\') {
        return Err(INVALID_CONTAINER_PROBE);
    }

    let cid_bytes = cid.as_bytes();
    if cid_bytes.len() != 64 || !cid_bytes.iter().all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(INVALID_CONTAINER_PROBE);
    }

    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("CANCELLED");
    }

    #[cfg(target_os = "macos")]
    {
        let mut guest_path = String::with_capacity(75 + 64 + 21);
        guest_path.push_str("/var/home/core/.local/share/containers/storage/overlay-containers/");
        guest_path.push_str(cid);
        guest_path.push_str("/userdata/config.json");

        let mut cmd = guest_command(home, &["cat", &guest_path], cancel)?;
        cmd.env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LANG", "C")
            .current_dir(home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let child = cmd.spawn().map_err(|_| "SPAWN_FAILED")?;
        Ok(collect_guest(child, cancel))
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(INVALID_CONTAINER_PROBE)
    }
}


pub const INSPECT_PROBE_BOUNDS: &str = "INSPECT_PROBE_BOUNDS";
pub const INVALID_INSPECT_PROBE: &str = "INVALID_INSPECT_PROBE";

pub fn probe_container_inspect(
    home: &std::path::Path,
    cid: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    let home_bytes = home.as_os_str().as_encoded_bytes();
    let home_len = home_bytes.len();
    let cid_len = cid.len();

    if !(1..=4096).contains(&home_len) || !(1..=64).contains(&cid_len) {
        return Err(INSPECT_PROBE_BOUNDS);
    }

    if !valid_home(home) || home_bytes.contains(&b'\\') {
        return Err(INVALID_INSPECT_PROBE);
    }

    if cid_len != 64 || !cid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(INVALID_INSPECT_PROBE);
    }

    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("CANCELLED");
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = podman_command(home, &["--remote", "--connection", "sky-m3b", "container", "inspect", cid], cancel)?;
        cmd.env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LANG", "C")
            .current_dir(home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(_) => return Err("SPAWN_FAILED"),
        };

        Ok(collect_child(child, std::time::Duration::from_secs(8), cancel))
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(INVALID_INSPECT_PROBE)
    }
}

// Sky by NEXCORE
// Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct GateCapture {
    pub(crate) capture: Capture,
    pub(crate) barrier_calls: u8,
    pub(crate) gate_write_attempts: u8,
    pub(crate) gate_released: bool,
}

/// Native owned stdin-gate mechanics for gated child execution.
///
/// LIMITATION AND CALLER DUTY:
/// `before_release` is a TRUSTED, independently reviewed, bounded, non-panicking
/// native host barrier callback. This function cannot forcibly time-bound arbitrary
/// Rust callbacks or interrupt them if they block indefinitely. The caller holds
/// strict responsibility to ensure `before_release` completes within bounded time
/// and does not panic or leak execution control.
pub(crate) fn collect_gated_child<F>(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    nonce: &str,
    cancel: &std::sync::atomic::AtomicBool,
    before_release: F,
) -> GateCapture
where
    F: FnOnce() -> Result<(), &'static str>,
{
    let gate_start = std::time::Instant::now();
    let mut barrier_calls: u8 = 0;
    let mut gate_write_attempts: u8 = 0;
    let mut gate_released = false;

    macro_rules! gate_return_uncertain {
        ($c:expr) => {
            return GateCapture {
                capture: pending_capture($c, gate_start),
                barrier_calls,
                gate_write_attempts,
                gate_released,
            }
        };
    }

    macro_rules! gate_settle_refusal {
        ($mut_child:expr, $refusal_cause:expr) => {{
            let _ = $mut_child.stdin.take();
            if $mut_child.stdout.is_some() && $mut_child.stderr.is_some() {
                let local_cancel = std::sync::atomic::AtomicBool::new(true);
                let cleanup_timeout = std::time::Duration::from_millis(250);
                let mut settled = collect_child($mut_child, cleanup_timeout, &local_cancel);
                settled.wall_seconds = gate_start.elapsed().as_secs_f64();
                if settled.status != CaptureStatus::Uncertain && settled.unreaped_child.is_none() {
                    settled.status = $refusal_cause;
                }
                return GateCapture {
                    capture: settled,
                    barrier_calls,
                    gate_write_attempts,
                    gate_released,
                };
            } else {
                gate_return_uncertain!($mut_child);
            }
        }};
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = child.stdin.take();
        gate_return_uncertain!(child);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let min_bound = std::time::Duration::ZERO;
        let max_bound = std::time::Duration::from_secs(55);
        if timeout <= min_bound || timeout > max_bound {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if nonce.len() != 32 {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        let nonce_bytes = nonce.as_bytes();
        let mut token_buf = [0u8; 33];
        let mut idx = 0;
        while idx < 32 {
            let b = nonce_bytes[idx];
            if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            token_buf[idx] = b;
            idx += 1;
        }
        token_buf[32] = b'\n';

        if child.stdin.is_none() || child.stdout.is_none() || child.stderr.is_none() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            gate_settle_refusal!(child, CaptureStatus::Cancelled);
        }

        match child.try_wait() {
            Err(_) => {
                let _ = child.stdin.take();
                gate_return_uncertain!(child);
            }
            Ok(Some(_)) => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            Ok(None) => {}
        }

        let stdin_pipe = match child.stdin.as_mut() {
            Some(s) => s,
            None => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
        };

        let fd = {
            use std::os::fd::AsRawFd;
            stdin_pipe.as_raw_fd()
        };

        if set_nonblocking(fd).is_err() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if gate_start.elapsed() >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        barrier_calls = 1;
        let barrier_res = before_release();
        if barrier_res.is_err() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            gate_settle_refusal!(child, CaptureStatus::Cancelled);
        }

        if gate_start.elapsed() >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        match child.try_wait() {
            Err(_) => {
                let _ = child.stdin.take();
                gate_return_uncertain!(child);
            }
            Ok(Some(_)) => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            Ok(None) => {}
        }

        let write_res = {
            use std::io::Write;
            match child.stdin.as_mut() {
                Some(s) => {
                    gate_write_attempts = 1;
                    s.write(&token_buf)
                }
                None => {
                    gate_settle_refusal!(child, CaptureStatus::IoError);
                }
            }
        };

        let _ = child.stdin.take();

        match write_res {
            Ok(33) => {
                gate_released = true;
            }
            _ => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
        }

        let elapsed = gate_start.elapsed();
        if elapsed >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        let remaining = timeout - elapsed;
        let delegated_timeout = if remaining > std::time::Duration::from_secs(55) {
            std::time::Duration::from_secs(55)
        } else if remaining.is_zero() {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        } else {
            remaining
        };

        let mut collected = collect_child(child, delegated_timeout, cancel);
        collected.wall_seconds = gate_start.elapsed().as_secs_f64();

        GateCapture {
            capture: collected,
            barrier_calls,
            gate_write_attempts,
            gate_released,
        }
    }
}
// Sky by NEXCORE · Created by Teo
// Copyright 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) const NATIVE_ATTACH_BOUNDS: &str = "NATIVE_ATTACH_BOUNDS";
pub(crate) const INVALID_NATIVE_ATTACH: &str = "INVALID_NATIVE_ATTACH";
pub(crate) const STALE_NATIVE_ATTACH: &str = "STALE_NATIVE_ATTACH";
pub(crate) const CANCELLED: &str = "CANCELLED";
pub(crate) const UNSUPPORTED_PLATFORM: &str = "UNSUPPORTED_PLATFORM";

pub(crate) struct NativeAttachRequest<'a> {
    pub(crate) home: &'a std::path::Path,
    pub(crate) context: &'a crate::oci_roles::Context<'a>,
    pub(crate) initialized_expected: &'a crate::oci_vm::OciInitExpected<'a>,
    pub(crate) spec_expected: &'a crate::oci_vm::OciSpecExpected<'a>,
    pub(crate) cid: &'a str,
    pub(crate) argv: &'a [&'a str],
    pub(crate) collector_timeout: std::time::Duration,
    pub(crate) image_capture: &'a Capture,
    pub(crate) initialized_capture: &'a Capture,
    pub(crate) original_spec_capture: &'a Capture,
    pub(crate) original_boot_capture: &'a Capture,
    pub(crate) initialized: &'a crate::oci_vm::OciInitSnapshot,
    pub(crate) original_spec: &'a crate::oci_vm::OciSpecSnapshot,
    pub(crate) stored: &'a crate::oci_vm::StoredSnapshot,
    pub(crate) connected: &'a crate::oci_vm::ConnectedSnapshot,
    pub(crate) host: &'a crate::oci_vm::HostSnapshot,
    pub(crate) cancel: &'a std::sync::atomic::AtomicBool,
}

fn check_argv_bounds(argv: &[&str]) -> Result<(), &'static str> {
    if argv.is_empty() || argv.len() > 32 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let mut sum: usize = 0;
    for arg in argv {
        if arg.is_empty() || arg.len() > 1024 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        sum = sum.checked_add(arg.len()).ok_or(NATIVE_ATTACH_BOUNDS)?;
    }
    if sum > 8192 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    Ok(())
}

fn check_context_bounds(context: &crate::oci_roles::Context<'_>) -> Result<(), &'static str> {
    if context.podman.is_empty()
        || context.podman.len() > 4096
        || context.host_stage.is_empty()
        || context.host_stage.len() > 4096
        || context.image.is_empty()
        || context.image.len() > 128
        || context.configured_stage.is_empty()
        || context.configured_stage.len() > 128
        || context.canonical_stage.is_empty()
        || context.canonical_stage.len() > 128
        || context.machine.is_empty()
        || context.machine.len() > 64
        || context.connection.is_empty()
        || context.connection.len() > 64
        || context.platform_digest.is_empty()
        || context.platform_digest.len() > 80
        || context.share_tag.is_empty()
        || context.share_tag.len() > 64
        || context.nonce.is_empty()
        || context.nonce.len() > 64
        || context.contract_digest.is_empty()
        || context.contract_digest.len() > 80
        || context.revision.is_empty()
        || context.revision.len() > 80
        || context.check_id.is_empty()
        || context.check_id.len() > 64
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let fields = [
        context.podman,
        context.host_stage,
        context.image,
        context.configured_stage,
        context.canonical_stage,
        context.machine,
        context.connection,
        context.platform_digest,
        context.share_tag,
        context.nonce,
        context.contract_digest,
        context.revision,
        context.check_id,
    ];

    let mut total: usize = 0;
    for f in fields {
        total = total.checked_add(f.len()).ok_or(NATIVE_ATTACH_BOUNDS)?;
    }
    if total > 16384 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    Ok(())
}

fn check_capture_bounds(c: &Capture) -> Result<(), &'static str> {
    if c.stdout.len() > 65536 || c.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    Ok(())
}

fn check_capture_metadata(c: &Capture) -> Result<(), &'static str> {
    if c.status != CaptureStatus::Completed {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if c.exit_code != Some(0) {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if !c.child_reaped || !c.pipes_closed || !c.output_complete {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if c.unreaped_child.is_some() {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if c.signals_before_reap != 0 || c.signals_after_reap != 0 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if c.scope_cleanup_verified {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if !c.stderr.is_empty() {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if !c.wall_seconds.is_finite() || c.wall_seconds < 0.0 || c.wall_seconds > 10.0 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if c.stdout.is_empty() {
        return Err(INVALID_NATIVE_ATTACH);
    }
    Ok(())
}

fn check_boot_uuid(stdout: &[u8]) -> Result<(), &'static str> {
    let bytes = if stdout.len() == 37 {
        if stdout[36] != b'\n' {
            return Err(INVALID_NATIVE_ATTACH);
        }
        &stdout[..36]
    } else if stdout.len() == 36 {
        stdout
    } else {
        return Err(INVALID_NATIVE_ATTACH);
    };

    for (i, &b) in bytes.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if b != b'-' {
                return Err(INVALID_NATIVE_ATTACH);
            }
        } else if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(INVALID_NATIVE_ATTACH);
        }
    }
    Ok(())
}

pub(crate) fn native_attach_preflight(
    request: &NativeAttachRequest<'_>,
) -> Result<crate::oci_vm::HostSnapshot, &'static str> {
    #[cfg(not(target_os = "macos"))]
    {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_raw = request.home.as_os_str().as_encoded_bytes();
    if home_raw.is_empty() || home_raw.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.cid.is_empty() || request.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;

    if request.spec_expected.cid.is_empty()
        || request.spec_expected.cid.len() > 64
        || request.spec_expected.nonce.is_empty()
        || request.spec_expected.nonce.len() > 32
        || request.spec_expected.seccomp_digest.is_empty()
        || request.spec_expected.seccomp_digest.len() > 64
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.initialized_expected.cid.is_empty()
        || request.initialized_expected.cid.len() > 64
        || request.initialized_expected.nonce.is_empty()
        || request.initialized_expected.nonce.len() > 32
        || request.initialized_expected.contract_digest.is_empty()
        || request.initialized_expected.contract_digest.len() > 64
        || request.initialized_expected.revision.is_empty()
        || request.initialized_expected.revision.len() > 64
        || request.initialized_expected.check_id.is_empty()
        || request.initialized_expected.check_id.len() > 64
        || request.initialized_expected.image.is_empty()
        || request.initialized_expected.image.len() > 128
        || request.initialized_expected.platform_digest.is_empty()
        || request.initialized_expected.platform_digest.len() > 71
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_argv_bounds(request.argv)?;
    check_argv_bounds(request.spec_expected.argv)?;
    check_argv_bounds(request.initialized_expected.argv)?;

    check_capture_bounds(request.image_capture)?;
    check_capture_bounds(request.initialized_capture)?;
    check_capture_bounds(request.original_spec_capture)?;
    check_capture_bounds(request.original_boot_capture)?;

    if request.original_boot_capture.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if !valid_home(request.home) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    check_capture_metadata(request.image_capture)?;
    check_capture_metadata(request.initialized_capture)?;
    check_capture_metadata(request.original_spec_capture)?;
    check_capture_metadata(request.original_boot_capture)?;

    check_boot_uuid(&request.original_boot_capture.stdout)?;

    if request.collector_timeout.subsec_nanos() != 0 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    let collector_secs = request.collector_timeout.as_secs();
    if !(35..=55).contains(&collector_secs) {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if collector_secs > request.context.timeout_seconds {
        return Err(INVALID_NATIVE_ATTACH);
    }

    if request.cid != request.spec_expected.cid
        || request.cid != request.initialized_expected.cid
        || request.context.nonce != request.spec_expected.nonce
        || request.context.nonce != request.initialized_expected.nonce
        || request.argv != request.spec_expected.argv
        || request.argv != request.initialized_expected.argv
        || request.initialized_expected.contract_digest != request.context.contract_digest
        || request.initialized_expected.revision != request.context.revision
        || request.initialized_expected.check_id != request.context.check_id
        || request.initialized_expected.image != request.context.image
        || request.initialized_expected.platform_digest != request.context.platform_digest
        || request.initialized_expected.timeout_seconds != request.context.timeout_seconds
    {
        return Err(INVALID_NATIVE_ATTACH);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    crate::oci_roles::plan(
        request.context,
        crate::oci_roles::Role::Create { argv: request.argv },
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    crate::oci_roles::plan(
        request.context,
        crate::oci_roles::Role::StartAttach { cid: request.cid },
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    let validated_spec = crate::oci_vm::validate_oci_spec(
        request.original_spec_capture,
        request.spec_expected,
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    if !validated_spec.same_boundary(request.original_spec) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    let validated_init = crate::oci_vm::validate_initialized_container(
        request.image_capture,
        request.initialized_capture,
        &validated_spec,
        request.initialized_expected,
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    if !validated_init.same_boundary(request.initialized) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    let host_expected = crate::oci_vm::HostExpected {
        host_stage: std::path::Path::new(request.context.host_stage),
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
        host_gid: request.context.host_gid,
    };

    let fresh_host = crate::oci_vm::read_host_constraints(request.home, &host_expected)
        .map_err(|_| INVALID_NATIVE_ATTACH)?;

    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    Ok(fresh_host)
}
// Sky by NEXCORE · Created by Teo
// Copyright 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) const INVALID_NATIVE_BARRIER: &str = "INVALID_NATIVE_BARRIER";

pub(crate) fn native_attach_barrier_validate(
    request: &NativeAttachRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
    running: &Capture,
    current_spec: &Capture,
    current_boot: &Capture,
) -> Result<crate::oci_vm::OciRunningSnapshot, &'static str> {
    let home_raw = request.home.as_os_str().as_encoded_bytes();
    if home_raw.is_empty() || home_raw.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.cid.is_empty() || request.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;

    if request.spec_expected.cid.is_empty()
        || request.spec_expected.cid.len() > 64
        || request.spec_expected.nonce.is_empty()
        || request.spec_expected.nonce.len() > 32
        || request.spec_expected.seccomp_digest.is_empty()
        || request.spec_expected.seccomp_digest.len() > 64
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.initialized_expected.cid.is_empty()
        || request.initialized_expected.cid.len() > 64
        || request.initialized_expected.nonce.is_empty()
        || request.initialized_expected.nonce.len() > 32
        || request.initialized_expected.contract_digest.is_empty()
        || request.initialized_expected.contract_digest.len() > 64
        || request.initialized_expected.revision.is_empty()
        || request.initialized_expected.revision.len() > 64
        || request.initialized_expected.check_id.is_empty()
        || request.initialized_expected.check_id.len() > 64
        || request.initialized_expected.image.is_empty()
        || request.initialized_expected.image.len() > 128
        || request.initialized_expected.platform_digest.is_empty()
        || request.initialized_expected.platform_digest.len() > 71
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_argv_bounds(request.argv)?;
    check_argv_bounds(request.spec_expected.argv)?;
    check_argv_bounds(request.initialized_expected.argv)?;

    check_capture_bounds(request.image_capture)?;
    check_capture_bounds(request.initialized_capture)?;
    check_capture_bounds(request.original_spec_capture)?;
    check_capture_bounds(request.original_boot_capture)?;
    check_capture_bounds(running)?;
    check_capture_bounds(current_spec)?;
    check_capture_bounds(current_boot)?;

    if request.original_boot_capture.stdout.len() > 37 || current_boot.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_capture_metadata(running).map_err(|_| INVALID_NATIVE_BARRIER)?;
    check_capture_metadata(current_spec).map_err(|_| INVALID_NATIVE_BARRIER)?;
    check_capture_metadata(current_boot).map_err(|_| INVALID_NATIVE_BARRIER)?;

    check_boot_uuid(&request.original_boot_capture.stdout).map_err(|_| INVALID_NATIVE_BARRIER)?;
    check_boot_uuid(&current_boot.stdout).map_err(|_| INVALID_NATIVE_BARRIER)?;

    let orig_uuid = if request.original_boot_capture.stdout.len() == 37 {
        &request.original_boot_capture.stdout[..36]
    } else {
        &request.original_boot_capture.stdout[..]
    };
    let curr_uuid = if current_boot.stdout.len() == 37 {
        &current_boot.stdout[..36]
    } else {
        &current_boot.stdout[..]
    };
    if orig_uuid != curr_uuid {
        return Err(INVALID_NATIVE_BARRIER);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    let preflight_fresh_host = native_attach_preflight(request)?;

    preflight_fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    let validated_current_spec = crate::oci_vm::validate_oci_spec(
        current_spec,
        request.spec_expected,
    ).map_err(|_| INVALID_NATIVE_BARRIER)?;

    if !validated_current_spec.same_boundary(request.original_spec) {
        return Err(INVALID_NATIVE_BARRIER);
    }

    let running_snapshot = crate::oci_vm::validate_running_container(
        request.initialized,
        request.initialized_capture,
        running,
        &validated_current_spec,
    ).map_err(|_| INVALID_NATIVE_BARRIER)?;

    preflight_fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    Ok(running_snapshot)
}
// Sky by NEXCORE · Created by Teo
// Copyright 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) fn collect_child_with_budget(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Capture {
    let start = std::time::Instant::now();

    if timeout.is_zero() || timeout > std::time::Duration::from_secs(3600) {
        return pending_capture(child, start);
    }
    if child.stdin.is_some() || child.stdout.is_none() || child.stderr.is_none() {
        return pending_capture(child, start);
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        return pending_capture(child, start);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        let stdout_fd = match child.stdout.as_ref() {
            Some(out) => out.as_raw_fd(),
            None => return pending_capture(child, start),
        };
        let stderr_fd = match child.stderr.as_ref() {
            Some(err) => err.as_raw_fd(),
            None => return pending_capture(child, start),
        };

        if set_nonblocking(stdout_fd).is_err() || set_nonblocking(stderr_fd).is_err() {
            return pending_capture(child, start);
        }

        let stdout_handle = match child.stdout.take() {
            Some(h) => h,
            None => return pending_capture(child, start),
        };
        let stderr_handle = match child.stderr.take() {
            Some(h) => h,
            None => return pending_capture(child, start),
        };

        let mut stdout_pipe = PipeState::new(stdout_handle);
        let mut stderr_pipe = PipeState::new(stderr_handle);

        let normal_deadline = start + timeout;
        let mut held_child: Option<std::process::Child> = Some(child);
        let mut child_reaped = false;
        let mut exit_code: Option<i32> = None;
        let mut signals_before_reap: u32 = 0;
        let mut first_cause: Option<CaptureStatus> = None;
        let mut cleanup_deadline: Option<std::time::Instant> = None;
        let mut uncertain_ownership = false;

        let mut poll_exit = |hc: &mut Option<std::process::Child>,
                             cr: &mut bool,
                             ec: &mut Option<i32>,
                             uo: &mut bool,
                             cd: &mut Option<std::time::Instant>| {
            if *uo || *cr {
                return;
            }
            if let Some(c) = hc.as_mut() {
                match c.try_wait() {
                    Ok(Some(status)) => {
                        *cr = true;
                        *ec = status.code();
                        *hc = None;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        *uo = true;
                        if cd.is_none() {
                            *cd = Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                    }
                }
            }
        };

        let mut kill_if_needed = |hc: &mut Option<std::process::Child>,
                                  cr: &mut bool,
                                  ec: &mut Option<i32>,
                                  uo: &mut bool,
                                  cd: &mut Option<std::time::Instant>,
                                  sbr: &mut u32| {
            if *uo || *cr || *sbr >= 1 {
                return;
            }
            if let Some(c) = hc.as_mut() {
                match c.try_wait() {
                    Ok(Some(status)) => {
                        *cr = true;
                        *ec = status.code();
                        *hc = None;
                    }
                    Ok(None) => {
                        *sbr += 1;
                        let _ = c.kill();
                    }
                    Err(_) => {
                        *uo = true;
                        if cd.is_none() {
                            *cd = Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                    }
                }
            }
        };

        loop {
            let now = std::time::Instant::now();

            if cleanup_deadline.is_none() {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    if first_cause.is_none() {
                        first_cause = Some(CaptureStatus::Cancelled);
                    }
                } else if now >= normal_deadline {
                    if first_cause.is_none() {
                        first_cause = Some(CaptureStatus::TimedOut);
                    }
                }
            }

            if first_cause.is_some() && cleanup_deadline.is_none() {
                cleanup_deadline = Some(now + std::time::Duration::from_millis(250));
                kill_if_needed(
                    &mut held_child,
                    &mut child_reaped,
                    &mut exit_code,
                    &mut uncertain_ownership,
                    &mut cleanup_deadline,
                    &mut signals_before_reap,
                );
            }

            if let Some(dl) = cleanup_deadline {
                if (child_reaped && stdout_pipe.eof && stderr_pipe.eof) || (now >= dl) {
                    break;
                }
            } else if child_reaped && stdout_pipe.eof && stderr_pipe.eof {
                break;
            }

            poll_exit(
                &mut held_child,
                &mut child_reaped,
                &mut exit_code,
                &mut uncertain_ownership,
                &mut cleanup_deadline,
            );

            let mut had_progress = false;

            if !stdout_pipe.eof {
                match stdout_pipe.poll_read() {
                    ReadEvent::Data => {
                        had_progress = true;
                    }
                    ReadEvent::Eof => {
                        had_progress = true;
                    }
                    ReadEvent::Overflow => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::OutputLimit);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::IoError => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::IoError);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::Idle | ReadEvent::Interrupted => {}
                }
            }

            if !stderr_pipe.eof {
                match stderr_pipe.poll_read() {
                    ReadEvent::Data => {
                        had_progress = true;
                    }
                    ReadEvent::Eof => {
                        had_progress = true;
                    }
                    ReadEvent::Overflow => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::OutputLimit);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::IoError => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::IoError);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline =
                                Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::Idle | ReadEvent::Interrupted => {}
                }
            }

            if let Some(dl) = cleanup_deadline {
                if (child_reaped && stdout_pipe.eof && stderr_pipe.eof)
                    || (std::time::Instant::now() >= dl)
                {
                    break;
                }
            } else if child_reaped && stdout_pipe.eof && stderr_pipe.eof {
                break;
            }

            if !had_progress {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        let stdout_closed = stdout_pipe.close();
        let stderr_closed = stderr_pipe.close();
        let pipes_closed = stdout_closed && stderr_closed;

        let status = if uncertain_ownership || !child_reaped {
            CaptureStatus::Uncertain
        } else if let Some(cause) = first_cause {
            cause
        } else if stdout_pipe.eof && stderr_pipe.eof {
            CaptureStatus::Completed
        } else {
            CaptureStatus::Uncertain
        };

        let output_complete = status == CaptureStatus::Completed
            && child_reaped
            && stdout_pipe.eof
            && stderr_pipe.eof
            && first_cause.is_none();

        Capture {
            status,
            stdout: stdout_pipe.buf,
            stderr: stderr_pipe.buf,
            exit_code,
            child_reaped,
            pipes_closed,
            output_complete,
            signals_before_reap,
            signals_after_reap: 0,
            wall_seconds: start.elapsed().as_secs_f64(),
            unreaped_child: held_child,
            scope_cleanup_verified: false,
        }
    }
}
pub(crate) fn collect_gated_child_with_budget<F>(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    nonce: &str,
    cancel: &std::sync::atomic::AtomicBool,
    before_release: F,
) -> GateCapture
where
    F: FnOnce() -> Result<(), &'static str>,
{
    let gate_start = std::time::Instant::now();
    let mut barrier_calls: u8 = 0;
    let mut gate_write_attempts: u8 = 0;
    let mut gate_released = false;

    macro_rules! gate_return_uncertain {
        ($c:expr) => {
            return GateCapture {
                capture: pending_capture($c, gate_start),
                barrier_calls,
                gate_write_attempts,
                gate_released,
            }
        };
    }

    macro_rules! gate_settle_refusal {
        ($mut_child:expr, $refusal_cause:expr) => {{
            let _ = $mut_child.stdin.take();
            if $mut_child.stdout.is_some() && $mut_child.stderr.is_some() {
                let local_cancel = std::sync::atomic::AtomicBool::new(true);
                let cleanup_timeout = std::time::Duration::from_millis(250);
                let mut settled = collect_child_with_budget($mut_child, cleanup_timeout, &local_cancel);
                settled.wall_seconds = gate_start.elapsed().as_secs_f64();
                if settled.status != CaptureStatus::Uncertain && settled.unreaped_child.is_none() {
                    settled.status = $refusal_cause;
                }
                return GateCapture {
                    capture: settled,
                    barrier_calls,
                    gate_write_attempts,
                    gate_released,
                };
            } else {
                gate_return_uncertain!($mut_child);
            }
        }};
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = child.stdin.take();
        gate_return_uncertain!(child);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let min_bound = std::time::Duration::ZERO;
        let max_bound = std::time::Duration::from_secs(3600);
        if timeout <= min_bound || timeout > max_bound {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if nonce.len() != 32 {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        let nonce_bytes = nonce.as_bytes();
        let mut token_buf = [0u8; 33];
        let mut idx = 0;
        while idx < 32 {
            let b = nonce_bytes[idx];
            if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            token_buf[idx] = b;
            idx += 1;
        }
        token_buf[32] = b'\n';

        if child.stdin.is_none() || child.stdout.is_none() || child.stderr.is_none() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            gate_settle_refusal!(child, CaptureStatus::Cancelled);
        }

        match child.try_wait() {
            Err(_) => {
                let _ = child.stdin.take();
                gate_return_uncertain!(child);
            }
            Ok(Some(_)) => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            Ok(None) => {}
        }

        let stdin_pipe = match child.stdin.as_mut() {
            Some(s) => s,
            None => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
        };

        let fd = {
            use std::os::fd::AsRawFd;
            stdin_pipe.as_raw_fd()
        };

        if set_nonblocking(fd).is_err() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if gate_start.elapsed() >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        barrier_calls = 1;
        let barrier_res = before_release();
        if barrier_res.is_err() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            gate_settle_refusal!(child, CaptureStatus::Cancelled);
        }

        if gate_start.elapsed() >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        match child.try_wait() {
            Err(_) => {
                let _ = child.stdin.take();
                gate_return_uncertain!(child);
            }
            Ok(Some(_)) => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            Ok(None) => {}
        }

        let write_res = {
            use std::io::Write;
            match child.stdin.as_mut() {
                Some(s) => {
                    gate_write_attempts = 1;
                    s.write(&token_buf)
                }
                None => {
                    gate_settle_refusal!(child, CaptureStatus::IoError);
                }
            }
        };

        let _ = child.stdin.take();

        match write_res {
            Ok(33) => {
                gate_released = true;
            }
            _ => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
        }

        let elapsed = gate_start.elapsed();
        if elapsed >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        let remaining = timeout - elapsed;
        let delegated_timeout = if remaining > std::time::Duration::from_secs(3600) {
            std::time::Duration::from_secs(3600)
        } else if remaining.is_zero() {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        } else {
            remaining
        };

        let mut collected = collect_child_with_budget(child, delegated_timeout, cancel);
        collected.wall_seconds = gate_start.elapsed().as_secs_f64();

        GateCapture {
            capture: collected,
            barrier_calls,
            gate_write_attempts,
            gate_released,
        }
    }
}

// Sky by NEXCORE · Created by Teo
// Copyright 2026 Teo
// SPDX-License-Identifier: MPL-2.0

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) const NATIVE_ATTACH_INSPECTION_SLOTS: usize = 16;
pub(crate) const NATIVE_OBSERVATION_SETTLEMENT_SLOTS: usize =
    21 + NATIVE_ATTACH_INSPECTION_SLOTS;

#[cfg(test)]
#[path = "../tests/startup_wait_cases/mod.rs"]
mod startup_wait_tests;

pub(crate) struct NativeAttachCapture {
    pub(crate) gate: GateCapture,
    pub(crate) inspections: [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS],
    pub(crate) spec_capture: Option<Capture>,
    pub(crate) boot_capture: Option<Capture>,
    pub(crate) running: Option<crate::oci_vm::OciRunningSnapshot>,
    pub(crate) fresh_host: crate::oci_vm::HostSnapshot,
    pub(crate) barrier_error: Option<&'static str>,
}

pub(crate) fn native_attach_collect(
    request: &NativeAttachRequest<'_>,
) -> Result<NativeAttachCapture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let fresh_host: crate::oci_vm::HostSnapshot = native_attach_preflight(request)?;
    let plan = crate::oci_roles::plan(
        request.context,
        crate::oci_roles::Role::StartAttach { cid: request.cid },
    )?;
    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;
    if request.cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(CANCELLED);
    }
    let started = std::time::Instant::now();
    let deadline: std::time::Instant = match started.checked_add(request.collector_timeout) {
        Some(deadline) => deadline,
        None => return Err(INVALID_NATIVE_ATTACH),
    };
    let args: Vec<&str> = plan.argv().iter().skip(1).map(String::as_str).collect();
    let mut command = podman_command(request.home, &args, request.cancel)?;
    command
        .env_clear()
        .env("HOME", request.home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .current_dir(request.home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return Err(INVALID_NATIVE_ATTACH),
    };
    let remaining: std::time::Duration =
        deadline.saturating_duration_since(std::time::Instant::now());
    let mut inspections: [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS] = std::array::from_fn(|_| None);
    let mut spec_capture: Option<Capture> = None;
    let mut boot_capture: Option<Capture> = None;
    let mut running: Option<crate::oci_vm::OciRunningSnapshot> = None;
    let mut barrier_error: Option<&'static str> = None;
    let nonce: &str = &request.context.nonce;
    let gate = collect_gated_child(
        child,
        remaining,
        nonce,
        request.cancel,
        || match native_attach_barrier_collect(
            request,
            &fresh_host,
            &mut inspections,
            &mut spec_capture,
            &mut boot_capture,
            &mut running,
            deadline,
        ) {
            Ok(()) => Ok(()),
            Err(reason) => {
                barrier_error = Some(reason);
                Err(reason)
            }
        },
    );
    Ok(NativeAttachCapture {
        gate,
        inspections,
        spec_capture,
        boot_capture,
        running,
        fresh_host,
        barrier_error,
    })
}
// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

fn cancellable_poll_delay(
    cancel: &std::sync::atomic::AtomicBool,
    deadline: std::time::Instant,
    delay: std::time::Duration,
) -> Result<(), &'static str> {
    let target = match std::time::Instant::now().checked_add(delay) {
        Some(t) => t,
        None => return Err(CANCELLED),
    };
    if target > deadline {
        return Err(CANCELLED);
    }
    while std::time::Instant::now() < target {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        let chunk = std::time::Duration::from_millis(5)
            .min(target.saturating_duration_since(std::time::Instant::now()));
        std::thread::sleep(chunk);
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }
    Ok(())
}

fn poll_attach_running_inspect<F>(
    request: &NativeAttachRequest<'_>,
    inspections: &mut [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS],
    deadline: std::time::Instant,
    validate_initialized: F,
) -> Result<(usize, crate::oci_vm::OciRunningSnapshot), &'static str>
where
    F: Fn(&Capture) -> Result<crate::oci_vm::OciInitSnapshot, &'static str>,
{
    poll_attach_inspections(
        inspections,
        request.cancel,
        deadline,
        || probe_container_inspect(request.home, request.cid, request.cancel),
        |inspect| crate::oci_vm::validate_running_container(
            request.initialized,
            request.initialized_capture,
            inspect,
            request.original_spec,
        ),
        |inspect| match validate_initialized(inspect) {
            Ok(snapshot) => snapshot.same_boundary(request.initialized),
            Err(_) => false,
        },
    )
}

// This core only observes the already-started container; it cannot start or execute it.
fn poll_attach_inspections<P, R, I, T>(
    inspections: &mut [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS],
    cancel: &std::sync::atomic::AtomicBool,
    deadline: std::time::Instant,
    mut probe: P,
    validate_running: R,
    admit_initialized: I,
) -> Result<(usize, T), &'static str>
where
    P: FnMut() -> Result<Capture, &'static str>,
    R: Fn(&Capture) -> Result<T, &'static str>,
    I: Fn(&Capture) -> bool,
{
    fn barrier_budget(
        cancel: &std::sync::atomic::AtomicBool,
        deadline: std::time::Instant,
        minimum: std::time::Duration,
    ) -> Result<(), &'static str> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        if deadline.saturating_duration_since(std::time::Instant::now()) < minimum {
            return Err(CANCELLED);
        }
        Ok(())
    }

    let mut backoff = std::time::Duration::from_millis(25);
    for idx in 0..NATIVE_ATTACH_INSPECTION_SLOTS {
        let min_budget = if idx == 0 {
            std::time::Duration::from_millis(34000)
        } else {
            std::time::Duration::from_millis(25750)
        };
        barrier_budget(cancel, deadline, min_budget)?;
        inspections[idx] = Some(probe()?);
        barrier_budget(cancel, deadline, std::time::Duration::from_millis(1000))?;
        let inspect_ref = match inspections[idx].as_ref() {
            Some(actual) => actual,
            None => return Err(INVALID_NATIVE_ATTACH),
        };
        check_capture_bounds(inspect_ref)?;
        check_capture_metadata(inspect_ref)?;

        match validate_running(inspect_ref) {
            Ok(snapshot) => return Ok((idx, snapshot)),
            Err(first_error) => {
                if !admit_initialized(inspect_ref) {
                    return Err(first_error);
                }
                if idx + 1 < NATIVE_ATTACH_INSPECTION_SLOTS {
                    cancellable_poll_delay(cancel, deadline, backoff)?;
                    backoff = (backoff * 2).min(std::time::Duration::from_millis(200));
                } else {
                    return Err(first_error);
                }
            }
        }
    }
    Err(INVALID_NATIVE_ATTACH)
}

// Native attach barrier collection. Nominal synchronous budgets: every probe
// 8250 ms, 1000 ms execution reserve. Each actual capture is stored into its
// caller-owned slot before any validation, so on every error the observations
// stay in the slots and only the scalar error is returned.
pub(crate) fn native_attach_barrier_collect(
    request: &NativeAttachRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
    inspections: &mut [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS],
    spec_capture: &mut Option<Capture>,
    boot_capture: &mut Option<Capture>,
    running: &mut Option<crate::oci_vm::OciRunningSnapshot>,
    deadline: std::time::Instant,
) -> Result<(), &'static str> {
    fn barrier_budget(
        cancel: &std::sync::atomic::AtomicBool,
        deadline: std::time::Instant,
        minimum: std::time::Duration,
    ) -> Result<(), &'static str> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        if deadline.saturating_duration_since(std::time::Instant::now()) < minimum {
            return Err(CANCELLED);
        }
        Ok(())
    }

    let (running_idx, retained_running) = poll_attach_running_inspect(
        request,
        inspections,
        deadline,
        |inspect_ref| {
            crate::oci_vm::validate_initialized_container(
                request.image_capture,
                inspect_ref,
                request.original_spec,
                request.initialized_expected,
            )
        },
    )?;
    let running_inspect = match inspections[running_idx].as_ref() {
        Some(actual) => actual,
        None => return Err(INVALID_NATIVE_ATTACH),
    };

    // Spec probe: 17500 ms must remain before probing.
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(17500))?;
    let spec_actual = probe_container_spec(request.home, request.cid, request.cancel)?;
    *spec_capture = Some(spec_actual);
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(1000))?;
    let actual_spec = match spec_capture.as_ref() {
        Some(actual) => actual,
        None => return Err(INVALID_NATIVE_ATTACH),
    };
    check_capture_bounds(actual_spec)?;
    check_capture_metadata(actual_spec)?;
    let spec_observed = crate::oci_vm::validate_oci_spec(actual_spec, request.spec_expected)?;
    if !spec_observed.same_boundary(request.original_spec) {
        return Err(STALE_NATIVE_ATTACH);
    }

    // Boot probe: 9250 ms must remain before probing.
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(9250))?;
    let boot_actual = guest_probe(request.home, GuestRole::BootId, request.cancel)?;
    *boot_capture = Some(boot_actual);
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(1000))?;
    let actual_boot = match boot_capture.as_ref() {
        Some(actual) => actual,
        None => return Err(INVALID_NATIVE_ATTACH),
    };

    let validated = native_attach_barrier_validate(
        request,
        fresh_host,
        running_inspect,
        actual_spec,
        actual_boot,
    )?;
    *running = Some(validated);

    // The probe-phase running snapshot stays retained through the barrier
    // flow; the barrier-validated snapshot above is the authoritative result.
    let _ = retained_running;

    // Final recheck immediately before Ok.
    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(1000))?;
    Ok(())
}

pub(crate) fn native_attach_preflight_with_budget(
    request: &NativeAttachRequest<'_>,
) -> Result<crate::oci_vm::HostSnapshot, &'static str> {
    #[cfg(not(target_os = "macos"))]
    {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_raw = request.home.as_os_str().as_encoded_bytes();
    if home_raw.is_empty() || home_raw.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.cid.is_empty() || request.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;

    if request.spec_expected.cid.is_empty()
        || request.spec_expected.cid.len() > 64
        || request.spec_expected.nonce.is_empty()
        || request.spec_expected.nonce.len() > 32
        || request.spec_expected.seccomp_digest.is_empty()
        || request.spec_expected.seccomp_digest.len() > 64
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.initialized_expected.cid.is_empty()
        || request.initialized_expected.cid.len() > 64
        || request.initialized_expected.nonce.is_empty()
        || request.initialized_expected.nonce.len() > 32
        || request.initialized_expected.contract_digest.is_empty()
        || request.initialized_expected.contract_digest.len() > 64
        || request.initialized_expected.revision.is_empty()
        || request.initialized_expected.revision.len() > 64
        || request.initialized_expected.check_id.is_empty()
        || request.initialized_expected.check_id.len() > 64
        || request.initialized_expected.image.is_empty()
        || request.initialized_expected.image.len() > 128
        || request.initialized_expected.platform_digest.is_empty()
        || request.initialized_expected.platform_digest.len() > 71
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_argv_bounds(request.argv)?;
    check_argv_bounds(request.spec_expected.argv)?;
    check_argv_bounds(request.initialized_expected.argv)?;

    check_capture_bounds(request.image_capture)?;
    check_capture_bounds(request.initialized_capture)?;
    check_capture_bounds(request.original_spec_capture)?;
    check_capture_bounds(request.original_boot_capture)?;

    if request.original_boot_capture.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if !valid_home(request.home) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    check_capture_metadata(request.image_capture)?;
    check_capture_metadata(request.initialized_capture)?;
    check_capture_metadata(request.original_spec_capture)?;
    check_capture_metadata(request.original_boot_capture)?;

    check_boot_uuid(&request.original_boot_capture.stdout)?;

    if request.collector_timeout.subsec_nanos() != 0 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    let collector_secs = request.collector_timeout.as_secs();
    if !(35..=3600).contains(&collector_secs) {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if collector_secs > request.context.timeout_seconds {
        return Err(INVALID_NATIVE_ATTACH);
    }

    if request.cid != request.spec_expected.cid
        || request.cid != request.initialized_expected.cid
        || request.context.nonce != request.spec_expected.nonce
        || request.context.nonce != request.initialized_expected.nonce
        || request.argv != request.spec_expected.argv
        || request.argv != request.initialized_expected.argv
        || request.initialized_expected.contract_digest != request.context.contract_digest
        || request.initialized_expected.revision != request.context.revision
        || request.initialized_expected.check_id != request.context.check_id
        || request.initialized_expected.image != request.context.image
        || request.initialized_expected.platform_digest != request.context.platform_digest
        || request.initialized_expected.timeout_seconds != request.context.timeout_seconds
    {
        return Err(INVALID_NATIVE_ATTACH);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::Create { argv: request.argv },
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::StartAttach { cid: request.cid },
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    let validated_spec = crate::oci_vm::validate_oci_spec(
        request.original_spec_capture,
        request.spec_expected,
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    if !validated_spec.same_boundary(request.original_spec) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    let validated_init = crate::oci_vm::validate_initialized_container_with_budget(
        request.image_capture,
        request.initialized_capture,
        &validated_spec,
        request.initialized_expected,
    ).map_err(|_| INVALID_NATIVE_ATTACH)?;

    if !validated_init.same_boundary(request.initialized) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    let host_expected = crate::oci_vm::HostExpected {
        host_stage: std::path::Path::new(request.context.host_stage),
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
        host_gid: request.context.host_gid,
    };

    let fresh_host = crate::oci_vm::read_host_constraints(request.home, &host_expected)
        .map_err(|_| INVALID_NATIVE_ATTACH)?;

    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    Ok(fresh_host)
}


pub(crate) fn native_attach_barrier_validate_with_budget(
    request: &NativeAttachRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
    running: &Capture,
    current_spec: &Capture,
    current_boot: &Capture,
) -> Result<crate::oci_vm::OciRunningSnapshot, &'static str> {
    let home_raw = request.home.as_os_str().as_encoded_bytes();
    if home_raw.is_empty() || home_raw.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.cid.is_empty() || request.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;

    if request.spec_expected.cid.is_empty()
        || request.spec_expected.cid.len() > 64
        || request.spec_expected.nonce.is_empty()
        || request.spec_expected.nonce.len() > 32
        || request.spec_expected.seccomp_digest.is_empty()
        || request.spec_expected.seccomp_digest.len() > 64
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.initialized_expected.cid.is_empty()
        || request.initialized_expected.cid.len() > 64
        || request.initialized_expected.nonce.is_empty()
        || request.initialized_expected.nonce.len() > 32
        || request.initialized_expected.contract_digest.is_empty()
        || request.initialized_expected.contract_digest.len() > 64
        || request.initialized_expected.revision.is_empty()
        || request.initialized_expected.revision.len() > 64
        || request.initialized_expected.check_id.is_empty()
        || request.initialized_expected.check_id.len() > 64
        || request.initialized_expected.image.is_empty()
        || request.initialized_expected.image.len() > 128
        || request.initialized_expected.platform_digest.is_empty()
        || request.initialized_expected.platform_digest.len() > 71
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_argv_bounds(request.argv)?;
    check_argv_bounds(request.spec_expected.argv)?;
    check_argv_bounds(request.initialized_expected.argv)?;

    check_capture_bounds(request.image_capture)?;
    check_capture_bounds(request.initialized_capture)?;
    check_capture_bounds(request.original_spec_capture)?;
    check_capture_bounds(request.original_boot_capture)?;
    check_capture_bounds(running)?;
    check_capture_bounds(current_spec)?;
    check_capture_bounds(current_boot)?;

    if request.original_boot_capture.stdout.len() > 37 || current_boot.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_capture_metadata(running).map_err(|_| INVALID_NATIVE_BARRIER)?;
    check_capture_metadata(current_spec).map_err(|_| INVALID_NATIVE_BARRIER)?;
    check_capture_metadata(current_boot).map_err(|_| INVALID_NATIVE_BARRIER)?;

    check_boot_uuid(&request.original_boot_capture.stdout).map_err(|_| INVALID_NATIVE_BARRIER)?;
    check_boot_uuid(&current_boot.stdout).map_err(|_| INVALID_NATIVE_BARRIER)?;

    let orig_uuid = if request.original_boot_capture.stdout.len() == 37 {
        &request.original_boot_capture.stdout[..36]
    } else {
        &request.original_boot_capture.stdout[..]
    };
    let curr_uuid = if current_boot.stdout.len() == 37 {
        &current_boot.stdout[..36]
    } else {
        &current_boot.stdout[..]
    };
    if orig_uuid != curr_uuid {
        return Err(INVALID_NATIVE_BARRIER);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    let preflight_fresh_host = native_attach_preflight_with_budget(request)?;

    preflight_fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    let validated_current_spec = crate::oci_vm::validate_oci_spec(
        current_spec,
        request.spec_expected,
    ).map_err(|_| INVALID_NATIVE_BARRIER)?;

    if !validated_current_spec.same_boundary(request.original_spec) {
        return Err(INVALID_NATIVE_BARRIER);
    }

    let running_snapshot = crate::oci_vm::validate_running_container(
        request.initialized,
        request.initialized_capture,
        running,
        &validated_current_spec,
    ).map_err(|_| INVALID_NATIVE_BARRIER)?;

    preflight_fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    Ok(running_snapshot)
}


pub(crate) fn native_attach_collect_with_budget(
    request: &NativeAttachRequest<'_>,
) -> Result<NativeAttachCapture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let fresh_host: crate::oci_vm::HostSnapshot = native_attach_preflight_with_budget(request)?;
    let plan = crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::StartAttach { cid: request.cid },
    )?;
    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;
    if request.cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(CANCELLED);
    }
    let started = std::time::Instant::now();
    let deadline: std::time::Instant = match started.checked_add(request.collector_timeout) {
        Some(deadline) => deadline,
        None => return Err(INVALID_NATIVE_ATTACH),
    };
    let args: Vec<&str> = plan.argv().iter().skip(1).map(String::as_str).collect();
    let mut command = podman_command(request.home, &args, request.cancel)?;
    command
        .env_clear()
        .env("HOME", request.home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .current_dir(request.home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return Err(INVALID_NATIVE_ATTACH),
    };
    let remaining: std::time::Duration =
        deadline.saturating_duration_since(std::time::Instant::now());
    let mut inspections: [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS] = std::array::from_fn(|_| None);
    let mut spec_capture: Option<Capture> = None;
    let mut boot_capture: Option<Capture> = None;
    let mut running: Option<crate::oci_vm::OciRunningSnapshot> = None;
    let mut barrier_error: Option<&'static str> = None;
    let nonce: &str = &request.context.nonce;
    let gate = collect_gated_child_with_budget(
        child,
        remaining,
        nonce,
        request.cancel,
        || match native_attach_barrier_collect_with_budget(
            request,
            &fresh_host,
            &mut inspections,
            &mut spec_capture,
            &mut boot_capture,
            &mut running,
            deadline,
        ) {
            Ok(()) => Ok(()),
            Err(reason) => {
                barrier_error = Some(reason);
                Err(reason)
            }
        },
    );
    Ok(NativeAttachCapture {
        gate,
        inspections,
        spec_capture,
        boot_capture,
        running,
        fresh_host,
        barrier_error,
    })
}


pub(crate) fn native_attach_barrier_collect_with_budget(
    request: &NativeAttachRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
    inspections: &mut [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS],
    spec_capture: &mut Option<Capture>,
    boot_capture: &mut Option<Capture>,
    running: &mut Option<crate::oci_vm::OciRunningSnapshot>,
    deadline: std::time::Instant,
) -> Result<(), &'static str> {
    fn barrier_budget(
        cancel: &std::sync::atomic::AtomicBool,
        deadline: std::time::Instant,
        minimum: std::time::Duration,
    ) -> Result<(), &'static str> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        if deadline.saturating_duration_since(std::time::Instant::now()) < minimum {
            return Err(CANCELLED);
        }
        Ok(())
    }

    let (running_idx, retained_running) = poll_attach_running_inspect(
        request,
        inspections,
        deadline,
        |inspect_ref| {
            crate::oci_vm::validate_initialized_container_with_budget(
                request.image_capture,
                inspect_ref,
                request.original_spec,
                request.initialized_expected,
            )
        },
    )?;
    let running_inspect = match inspections[running_idx].as_ref() {
        Some(actual) => actual,
        None => return Err(INVALID_NATIVE_ATTACH),
    };

    // Spec probe: 17500 ms must remain before probing.
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(17500))?;
    let spec_actual = probe_container_spec(request.home, request.cid, request.cancel)?;
    *spec_capture = Some(spec_actual);
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(1000))?;
    let actual_spec = match spec_capture.as_ref() {
        Some(actual) => actual,
        None => return Err(INVALID_NATIVE_ATTACH),
    };
    check_capture_bounds(actual_spec)?;
    check_capture_metadata(actual_spec)?;
    let spec_observed = crate::oci_vm::validate_oci_spec(actual_spec, request.spec_expected)?;
    if !spec_observed.same_boundary(request.original_spec) {
        return Err(STALE_NATIVE_ATTACH);
    }

    // Boot probe: 9250 ms must remain before probing.
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(9250))?;
    let boot_actual = guest_probe(request.home, GuestRole::BootId, request.cancel)?;
    *boot_capture = Some(boot_actual);
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(1000))?;
    let actual_boot = match boot_capture.as_ref() {
        Some(actual) => actual,
        None => return Err(INVALID_NATIVE_ATTACH),
    };

    let validated = native_attach_barrier_validate_with_budget(
        request,
        fresh_host,
        running_inspect,
        actual_spec,
        actual_boot,
    )?;
    *running = Some(validated);

    // The probe-phase running snapshot stays retained through the barrier
    // flow; the barrier-validated snapshot above is the authoritative result.
    let _ = retained_running;

    // Final recheck immediately before Ok.
    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;
    barrier_budget(request.cancel, deadline, std::time::Duration::from_millis(1000))?;
    Ok(())
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

const INVALID_NATIVE_SCOPE: &str = "INVALID_NATIVE_SCOPE";

fn validate_hex64_cid(cid: &str) -> Result<(), &'static str> {
    if cid.len() != 64 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    for &b in cid.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }
    Ok(())
}

fn check_cleanup_capture_base(c: &Capture) -> Result<(), &'static str> {
    if c.status != CaptureStatus::Completed {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !c.child_reaped || !c.pipes_closed || !c.output_complete {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if c.unreaped_child.is_some() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if c.signals_before_reap != 0 || c.signals_after_reap != 0 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if c.scope_cleanup_verified {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !c.stderr.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !c.wall_seconds.is_finite() || c.wall_seconds < 0.0 || c.wall_seconds > 10.0 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    Ok(())
}

pub(crate) struct NativeScopeBinding {
    cid: String,
    nonce: String,
    cgroup_path: String,
    boot_uuid: String,
    image_digest: [u8; 32],
    initialized_digest: [u8; 32],
    spec_digest: [u8; 32],
}

impl NativeScopeBinding {
    pub(crate) fn cid(&self) -> &str {
        &self.cid
    }

    pub(crate) fn cgroup_path(&self) -> &str {
        &self.cgroup_path
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) fn native_scope_bind(
    request: &NativeAttachRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
    running: &Capture,
    current_spec: &Capture,
    current_boot: &Capture,
) -> Result<NativeScopeBinding, &'static str> {
    let _running_snapshot = native_attach_barrier_validate_with_budget(
        request,
        fresh_host,
        running,
        current_spec,
        current_boot,
    )?;

    validate_hex64_cid(request.cid)?;

    let running_str = std::str::from_utf8(&running.stdout).map_err(|_| INVALID_NATIVE_SCOPE)?;
    let parsed_json = crate::json::parse(running_str).map_err(|_| INVALID_NATIVE_SCOPE)?;
    let arr = parsed_json.as_array().ok_or(INVALID_NATIVE_SCOPE)?;
    if arr.len() != 1 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let first_obj = &arr[0];
    let state_obj = first_obj.get("State").ok_or(INVALID_NATIVE_SCOPE)?;
    let cgroup_val = state_obj.get("CgroupPath").ok_or(INVALID_NATIVE_SCOPE)?;
    let cgroup_str = cgroup_val.as_str().ok_or(INVALID_NATIVE_SCOPE)?;

    let expected_cgroup = format!(
        "/user.slice/user-{uid}.slice/user@{uid}.service/user.slice/libpod-{cid}.scope",
        uid = request.context.guest_uid,
        cid = request.cid,
    );

    if cgroup_str != expected_cgroup {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let boot_stdout = &current_boot.stdout;
    let canonical_uuid_bytes = if boot_stdout.len() == 37 {
        &boot_stdout[..36]
    } else {
        &boot_stdout[..]
    };
    let boot_uuid_str =
        std::str::from_utf8(canonical_uuid_bytes).map_err(|_| INVALID_NATIVE_SCOPE)?;

    let image_digest = crate::sha256::digest(&request.image_capture.stdout);
    let initialized_digest = crate::sha256::digest(&request.initialized_capture.stdout);
    let spec_digest = crate::sha256::digest(&current_spec.stdout);

    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    Ok(NativeScopeBinding {
        cid: request.cid.to_string(),
        nonce: request.context.nonce.to_string(),
        cgroup_path: expected_cgroup,
        boot_uuid: boot_uuid_str.to_string(),
        image_digest,
        initialized_digest,
        spec_digest,
    })
}

pub(crate) fn native_scope_cleanup_validate(
    scope: &NativeScopeBinding,
    remove: &Capture,
    exists: &Capture,
    cgroup_absent: &Capture,
    boot_after: &Capture,
) -> Result<(), &'static str> {
    if remove.stdout.len() > 65536 || remove.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if exists.stdout.len() > 65536 || exists.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if cgroup_absent.stdout.len() > 65536 || cgroup_absent.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if boot_after.stdout.len() > 37 || boot_after.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_cleanup_capture_base(remove)?;
    check_cleanup_capture_base(exists)?;
    check_cleanup_capture_base(cgroup_absent)?;
    check_cleanup_capture_base(boot_after)?;

    if remove.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let remove_stdout = &remove.stdout;
    if remove_stdout.len() != 65 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if &remove_stdout[..64] != scope.cid.as_bytes() || remove_stdout[64] != b'\n' {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if exists.exit_code != Some(1) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !exists.stdout.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if cgroup_absent.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !cgroup_absent.stdout.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if boot_after.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    check_boot_uuid(&boot_after.stdout).map_err(|_| INVALID_NATIVE_SCOPE)?;

    let boot_bytes = if boot_after.stdout.len() == 37 {
        &boot_after.stdout[..36]
    } else {
        &boot_after.stdout[..]
    };

    if boot_bytes != scope.boot_uuid.as_bytes() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    Ok(())
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeOwnedAttachCapture {
    pub(crate) attach: NativeAttachCapture,
    pub(crate) scope: Option<NativeScopeBinding>,
}

pub(crate) fn native_owned_attach_collect(
    request: &NativeAttachRequest<'_>,
) -> Result<NativeOwnedAttachCapture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let fresh_host: crate::oci_vm::HostSnapshot = native_attach_preflight_with_budget(request)?;
    let plan = crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::StartAttach { cid: request.cid },
    )?;
    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;
    if request.cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(CANCELLED);
    }
    let started = std::time::Instant::now();
    let deadline: std::time::Instant = match started.checked_add(request.collector_timeout) {
        Some(deadline) => deadline,
        None => return Err(INVALID_NATIVE_ATTACH),
    };
    let args: Vec<&str> = plan.argv().iter().skip(1).map(String::as_str).collect();
    let mut command = podman_command(request.home, &args, request.cancel)?;
    command
        .env_clear()
        .env("HOME", request.home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .current_dir(request.home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return Err(INVALID_NATIVE_ATTACH),
    };
    let remaining: std::time::Duration =
        deadline.saturating_duration_since(std::time::Instant::now());
    let mut inspections: [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS] = std::array::from_fn(|_| None);
    let mut spec_capture: Option<Capture> = None;
    let mut boot_capture: Option<Capture> = None;
    let mut running: Option<crate::oci_vm::OciRunningSnapshot> = None;
    let mut barrier_error: Option<&'static str> = None;
    let mut scope: Option<NativeScopeBinding> = None;
    let nonce: &str = &request.context.nonce;
    let gate = collect_gated_child_with_budget(
        child,
        remaining,
        nonce,
        request.cancel,
        || {
            if let Err(reason) = native_attach_barrier_collect_with_budget(
                request,
                &fresh_host,
                &mut inspections,
                &mut spec_capture,
                &mut boot_capture,
                &mut running,
                deadline,
            ) {
                barrier_error = Some(reason);
                return Err(reason);
            }

            let actual_running: &Capture = inspections
                .iter()
                .rev()
                .find_map(|opt| opt.as_ref())
                .ok_or_else(|| {
                    barrier_error = Some(INVALID_NATIVE_SCOPE);
                    INVALID_NATIVE_SCOPE
                })?;

            let actual_spec: &Capture = match spec_capture.as_ref() {
                Some(cap) => cap,
                None => {
                    barrier_error = Some(INVALID_NATIVE_SCOPE);
                    return Err(INVALID_NATIVE_SCOPE);
                }
            };

            let actual_boot: &Capture = match boot_capture.as_ref() {
                Some(cap) => cap,
                None => {
                    barrier_error = Some(INVALID_NATIVE_SCOPE);
                    return Err(INVALID_NATIVE_SCOPE);
                }
            };

            let bound_scope = match native_scope_bind(
                request,
                &fresh_host,
                actual_running,
                actual_spec,
                actual_boot,
            ) {
                Ok(b) => b,
                Err(reason) => {
                    barrier_error = Some(reason);
                    return Err(reason);
                }
            };
            scope = Some(bound_scope);

            if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                barrier_error = Some(CANCELLED);
                return Err(CANCELLED);
            }

            if deadline.saturating_duration_since(std::time::Instant::now())
                < std::time::Duration::from_millis(1000)
            {
                barrier_error = Some(CANCELLED);
                return Err(CANCELLED);
            }

            Ok(())
        },
    );
    Ok(NativeOwnedAttachCapture {
        attach: NativeAttachCapture {
            gate,
            inspections,
            spec_capture,
            boot_capture,
            running,
            fresh_host,
            barrier_error,
        },
        scope,
    })
}
// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCleanupPreflight {
    fresh_host: crate::oci_vm::HostSnapshot,
    cgroup_target: String,
}

impl NativeCleanupPreflight {
    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) fn native_scope_cleanup_preflight(
    request: &NativeAttachRequest<'_>,
    scope: &NativeScopeBinding,
) -> Result<NativeCleanupPreflight, &'static str> {
    let home_raw = request.home.as_os_str().as_encoded_bytes();
    if home_raw.is_empty() || home_raw.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if !valid_home(request.home) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    if request.cid.is_empty() || request.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    validate_hex64_cid(request.cid)?;

    check_context_bounds(request.context)?;

    check_capture_bounds(request.image_capture)?;
    check_capture_bounds(request.initialized_capture)?;
    check_capture_bounds(request.original_spec_capture)?;
    check_capture_bounds(request.original_boot_capture)?;

    if request.original_boot_capture.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if scope.cid.is_empty() || scope.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if scope.nonce.is_empty() || scope.nonce.len() > 32 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if scope.boot_uuid.len() != 36 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if scope.cgroup_path.is_empty() || scope.cgroup_path.len() > 512 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.cid != scope.cid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if request.context.nonce != scope.nonce {
        return Err(INVALID_NATIVE_SCOPE);
    }

    check_boot_uuid(&request.original_boot_capture.stdout)?;

    let boot_stdout = &request.original_boot_capture.stdout;
    let canonical_uuid_bytes = if boot_stdout.len() == 37 {
        &boot_stdout[..36]
    } else {
        &boot_stdout[..]
    };
    let canonical_boot_uuid =
        std::str::from_utf8(canonical_uuid_bytes).map_err(|_| INVALID_NATIVE_SCOPE)?;
    if canonical_boot_uuid != scope.boot_uuid {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let image_digest = crate::sha256::digest(&request.image_capture.stdout);
    if image_digest != scope.image_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let initialized_digest = crate::sha256::digest(&request.initialized_capture.stdout);
    if initialized_digest != scope.initialized_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let spec_digest = crate::sha256::digest(&request.original_spec_capture.stdout);
    if spec_digest != scope.spec_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let expected_cgroup = format!(
        "/user.slice/user-{uid}.slice/user@{uid}.service/user.slice/libpod-{cid}.scope",
        uid = request.context.guest_uid,
        cid = request.cid,
    );

    if scope.cgroup_path != expected_cgroup {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let cgroup_target = format!("/sys/fs/cgroup{}", scope.cgroup_path);

    let cleanup_cancel = std::sync::atomic::AtomicBool::new(false);
    let cleanup_request = NativeAttachRequest {
        home: request.home,
        context: request.context,
        initialized_expected: request.initialized_expected,
        spec_expected: request.spec_expected,
        cid: request.cid,
        argv: request.argv,
        collector_timeout: request.collector_timeout,
        image_capture: request.image_capture,
        initialized_capture: request.initialized_capture,
        original_spec_capture: request.original_spec_capture,
        original_boot_capture: request.original_boot_capture,
        initialized: request.initialized,
        original_spec: request.original_spec,
        stored: request.stored,
        connected: request.connected,
        host: request.host,
        cancel: &cleanup_cancel,
    };

    let fresh_host = native_attach_preflight_with_budget(&cleanup_request)?;

    fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.stored.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.connected.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    request.host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    Ok(NativeCleanupPreflight {
        fresh_host,
        cgroup_target,
    })
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCleanupCapture {
    pub(crate) boot_before: Option<Capture>,
    pub(crate) remove: Option<Capture>,
    pub(crate) exists: Option<Capture>,
    pub(crate) cgroup_absent: Option<Capture>,
    pub(crate) boot_after: Option<Capture>,
    pub(crate) fresh_host: Option<crate::oci_vm::HostSnapshot>,
    pub(crate) cleanup_verified: bool,
    pub(crate) error: Option<&'static str>,
}

#[derive(Copy, Clone)]
enum FixedCleanupCmdRole<'a> {
    Remove,
    Exists,
    CgroupAbsent(&'a str),
}

fn execute_fixed_cleanup_command(
    home: &std::path::Path,
    cmd_role: FixedCleanupCmdRole<'_>,
    context: &crate::oci_roles::Context<'_>,
    cid: &str,
    local_cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (home, cmd_role, context, cid, local_cancel);
        return Err("INVALID_PROBE");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let home_len = home.as_os_str().as_encoded_bytes().len();
        if home_len < 1 || home_len > 4096 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        if !valid_home(home) {
            return Err(INVALID_NATIVE_ATTACH);
        }

        let exe = "/opt/homebrew/bin/podman";
        let mut cmd = match cmd_role {
            FixedCleanupCmdRole::Remove => {
                let plan = crate::oci_roles::plan_with_budget(
                    context,
                    crate::oci_roles::Role::Remove { cid },
                )?;
                let plan_argv = plan.argv();
                if plan_argv.is_empty() || plan_argv[0] != exe {
                    return Err(INVALID_NATIVE_SCOPE);
                }
                let args: Vec<&str> = plan_argv[1..].iter().map(String::as_str).collect();
                podman_command(home, &args, local_cancel)?
            }
            FixedCleanupCmdRole::Exists => {
                let plan = crate::oci_roles::plan_with_budget(
                    context,
                    crate::oci_roles::Role::Exists { cid },
                )?;
                let plan_argv = plan.argv();
                if plan_argv.is_empty() || plan_argv[0] != exe {
                    return Err(INVALID_NATIVE_SCOPE);
                }
                let args: Vec<&str> = plan_argv[1..].iter().map(String::as_str).collect();
                podman_command(home, &args, local_cancel)?
            }
            FixedCleanupCmdRole::CgroupAbsent(cgroup_target) => {
                guest_command(home, &["test", "!", "-e", cgroup_target], local_cancel)?
            }
        };

        cmd.env_clear();
        cmd.env("HOME", home.as_os_str());
        cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        cmd.env("LANG", "C");
        cmd.current_dir(home);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return Err("SPAWN_FAILED"),
        };

        let capture = collect_child(child, std::time::Duration::from_secs(8), local_cancel);
        #[cfg(target_os = "macos")]
        if matches!(cmd_role, FixedCleanupCmdRole::CgroupAbsent(_)) {
            crate::guest_transport::observe(&capture);
        }
        Ok(capture)
    }
}

pub(crate) fn native_scope_cleanup_collect(
    request: &NativeAttachRequest<'_>,
    scope: &NativeScopeBinding,
) -> Result<NativeCleanupCapture, &'static str> {
    let start_instant = std::time::Instant::now();
    let overall_budget = std::time::Duration::from_secs(45);
    let deadline = match start_instant.checked_add(overall_budget) {
        Some(dl) => dl,
        None => return Err(NATIVE_ATTACH_BOUNDS),
    };

    let mut result = NativeCleanupCapture {
        boot_before: None,
        remove: None,
        exists: None,
        cgroup_absent: None,
        boot_after: None,
        fresh_host: None,
        cleanup_verified: false,
        error: None,
    };

    let preflight = native_scope_cleanup_preflight(request, scope)?;
    result.fresh_host = Some(preflight.fresh_host);
    let cgroup_target = preflight.cgroup_target;

    let local_cancel = std::sync::atomic::AtomicBool::new(false);

    // Call 1: BootId before (Reserve: 42250ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(42250) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match guest_probe(request.home, GuestRole::BootId, &local_cancel) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.boot_before = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.boot_before {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.stdout.len() > 37 {
            result.error = Some(NATIVE_ATTACH_BOUNDS);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code != Some(0) {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
        if let Err(err) = check_boot_uuid(&c_ref.stdout) {
            result.error = Some(err);
            return Ok(result);
        }
        let boot_bytes = if c_ref.stdout.len() == 37 {
            &c_ref.stdout[..36]
        } else {
            &c_ref.stdout[..]
        };
        if boot_bytes != scope.boot_uuid.as_bytes() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Immediately before Remove: recheck retained fresh_host and request snapshots
    {
        let fh = match &result.fresh_host {
            Some(h) => h,
            None => {
                result.error = Some(STALE_NATIVE_ATTACH);
                return Ok(result);
            }
        };
        if fh.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.stored.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.connected.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.host.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
    }

    // Call 2: Remove (Reserve: 34000ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(34000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::Remove,
            request.context,
            request.cid,
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.remove = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.remove {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 3: Exists (Reserve: 25750ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(25750) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::Exists,
            request.context,
            request.cid,
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.exists = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.exists {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 4: CgroupAbsent (Reserve: 17500ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(17500) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::CgroupAbsent(&cgroup_target),
            request.context,
            request.cid,
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.cgroup_absent = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.cgroup_absent {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 5: BootId after (Reserve: 9250ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(9250) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match guest_probe(request.home, GuestRole::BootId, &local_cancel) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.boot_after = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.boot_after {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.stdout.len() > 37 {
            result.error = Some(NATIVE_ATTACH_BOUNDS);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Post-capture validation
    let (rem_ref, ex_ref, cg_ref, ba_ref) = match (
        &result.remove,
        &result.exists,
        &result.cgroup_absent,
        &result.boot_after,
    ) {
        (Some(r), Some(e), Some(c), Some(b)) => (r, e, c, b),
        _ => {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    };

    if let Err(err) = native_scope_cleanup_validate(scope, rem_ref, ex_ref, cg_ref, ba_ref) {
        result.error = Some(err);
        return Ok(result);
    }

    // Recheck the initial retained fresh_host, stored, connected, and host snapshots
    let fh = match &result.fresh_host {
        Some(h) => h,
        None => {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
    };
    if fh.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.stored.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.connected.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.host.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }

    let final_now = std::time::Instant::now();
    let final_remaining = match deadline.checked_duration_since(final_now) {
        Some(rem) => rem,
        None => {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }
    };
    if final_remaining < std::time::Duration::from_millis(1000) {
        result.error = Some("TIMEOUT");
        return Ok(result);
    }

    result.cleanup_verified = true;
    result.error = None;

    Ok(result)
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCreatedScopeRequest<'a> {
    pub(crate) home: &'a std::path::Path,
    pub(crate) context: &'a crate::oci_roles::Context<'a>,
    pub(crate) argv: &'a [&'a str],
    pub(crate) create_capture: &'a Capture,
    pub(crate) boot_capture: &'a Capture,
    pub(crate) stored: &'a crate::oci_vm::StoredSnapshot,
    pub(crate) connected: &'a crate::oci_vm::ConnectedSnapshot,
    pub(crate) host: &'a crate::oci_vm::HostSnapshot,
}

pub(crate) struct NativeCreatedScopeBinding {
    cid: String,
    nonce: String,
    cgroup_path: String,
    boot_uuid: String,
    boundary_digest: [u8; 32],
    create_digest: [u8; 32],
}

impl NativeCreatedScopeBinding {
    pub(crate) fn cid(&self) -> &str {
        &self.cid
    }

    pub(crate) fn cgroup_path(&self) -> &str {
        &self.cgroup_path
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) struct NativeCreatedCleanupPreflight {
    fresh_host: crate::oci_vm::HostSnapshot,
    cgroup_target: String,
}

impl NativeCreatedCleanupPreflight {
    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

fn compute_boundary_digest(
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
) -> Result<[u8; 32], &'static str> {
    let mut buf = Vec::with_capacity(1024);
    buf.extend_from_slice(b"SKY_CREATED_SCOPE_V1");

    let home_bytes = home.as_os_str().to_str().ok_or(NATIVE_ATTACH_BOUNDS)?.as_bytes();
    buf.extend_from_slice(&(home_bytes.len() as u64).to_le_bytes());
    buf.extend_from_slice(home_bytes);

    let str_fields: [&str; 13] = [
        context.podman,
        context.machine,
        context.connection,
        context.image,
        context.platform_digest,
        context.host_stage,
        context.configured_stage,
        context.canonical_stage,
        context.share_tag,
        context.nonce,
        context.contract_digest,
        context.revision,
        context.check_id,
    ];

    for s in str_fields {
        let b = s.as_bytes();
        buf.extend_from_slice(&(b.len() as u64).to_le_bytes());
        buf.extend_from_slice(b);
    }

    let u32_fields: [u32; 5] = [
        context.host_uid,
        context.host_gid,
        context.guest_uid,
        context.guest_gid,
        context.container_gid,
    ];

    for val in u32_fields {
        buf.extend_from_slice(&val.to_le_bytes());
    }

    buf.extend_from_slice(&context.timeout_seconds.to_le_bytes());

    buf.extend_from_slice(&(argv.len() as u64).to_le_bytes());
    for arg in argv {
        let b = arg.as_bytes();
        buf.extend_from_slice(&(b.len() as u64).to_le_bytes());
        buf.extend_from_slice(b);
    }

    Ok(crate::sha256::digest(&buf))
}

pub(crate) fn native_created_scope_bind(
    request: &NativeCreatedScopeRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
) -> Result<NativeCreatedScopeBinding, &'static str> {
    if !cfg!(target_os = "linux") && !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_str = request.home.as_os_str().to_str().ok_or(NATIVE_ATTACH_BOUNDS)?;
    if home_str.is_empty() || home_str.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;
    check_argv_bounds(request.argv)?;
    check_capture_bounds(request.create_capture)?;
    check_capture_bounds(request.boot_capture)?;

    if request.boot_capture.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if !valid_home(request.home) {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let _plan = crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::Create { argv: request.argv },
    )?;

    check_capture_metadata(request.create_capture)?;
    check_capture_metadata(request.boot_capture)?;

    check_boot_uuid(&request.boot_capture.stdout)?;
    let boot_uuid_bytes = if request.boot_capture.stdout.len() == 37 {
        &request.boot_capture.stdout[..36]
    } else {
        &request.boot_capture.stdout[..]
    };
    let boot_uuid = std::str::from_utf8(boot_uuid_bytes)
        .map_err(|_| INVALID_NATIVE_ATTACH)?
        .to_string();

    if request.create_capture.stdout.len() != 65 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if request.create_capture.stdout[64] != b'\n' {
        return Err(INVALID_NATIVE_ATTACH);
    }
    for &b in &request.create_capture.stdout[..64] {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(INVALID_NATIVE_ATTACH);
        }
    }
    let cid = std::str::from_utf8(&request.create_capture.stdout[..64])
        .map_err(|_| INVALID_NATIVE_ATTACH)?
        .to_string();

    let cgroup_path = format!(
        "/user.slice/user-{}.slice/user@{}.service/user.slice/libpod-{}.scope",
        request.context.guest_uid, request.context.guest_uid, cid
    );

    let create_digest = crate::sha256::digest(&request.create_capture.stdout);
    let boundary_digest = compute_boundary_digest(request.home, request.context, request.argv)?;

    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;

    Ok(NativeCreatedScopeBinding {
        cid,
        nonce: request.context.nonce.to_string(),
        cgroup_path,
        boot_uuid,
        boundary_digest,
        create_digest,
    })
}

pub(crate) fn native_created_cleanup_preflight(
    request: &NativeCreatedScopeRequest<'_>,
    scope: &NativeCreatedScopeBinding,
) -> Result<NativeCreatedCleanupPreflight, &'static str> {
    if !cfg!(target_os = "linux") && !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_str = request.home.as_os_str().to_str().ok_or(NATIVE_ATTACH_BOUNDS)?;
    if home_str.is_empty() || home_str.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;
    check_argv_bounds(request.argv)?;
    check_capture_bounds(request.create_capture)?;
    check_capture_bounds(request.boot_capture)?;

    if scope.cid.is_empty()
        || scope.cid.len() > 64
        || scope.nonce.is_empty()
        || scope.nonce.len() > 32
        || scope.cgroup_path.is_empty()
        || scope.cgroup_path.len() > 256
        || scope.boot_uuid.is_empty()
        || scope.boot_uuid.len() > 36
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let recomputed = native_created_scope_bind(request, request.host)?;

    if recomputed.cid != scope.cid
        || recomputed.nonce != scope.nonce
        || recomputed.cgroup_path != scope.cgroup_path
        || recomputed.boot_uuid != scope.boot_uuid
        || recomputed.boundary_digest != scope.boundary_digest
        || recomputed.create_digest != scope.create_digest
    {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let cgroup_target = format!("/sys/fs/cgroup{}", scope.cgroup_path);

    let host_expected = crate::oci_vm::HostExpected {
        host_stage: std::path::Path::new(request.context.host_stage),
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
        host_gid: request.context.host_gid,
    };

    let fresh_host = crate::oci_vm::read_host_constraints(request.home, &host_expected)?;

    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;

    Ok(NativeCreatedCleanupPreflight {
        fresh_host,
        cgroup_target,
    })
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) fn native_created_scope_cleanup_validate(
    scope: &NativeCreatedScopeBinding,
    remove: &Capture,
    exists: &Capture,
    cgroup_absent: &Capture,
    boot_after: &Capture,
) -> Result<(), &'static str> {
    if remove.stdout.len() > 65536 || remove.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if exists.stdout.len() > 65536 || exists.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if cgroup_absent.stdout.len() > 65536 || cgroup_absent.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if boot_after.stdout.len() > 37 || boot_after.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_cleanup_capture_base(remove)?;
    check_cleanup_capture_base(exists)?;
    check_cleanup_capture_base(cgroup_absent)?;
    check_cleanup_capture_base(boot_after)?;

    if remove.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let remove_stdout = &remove.stdout;
    if remove_stdout.len() != 65 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if &remove_stdout[..64] != scope.cid.as_bytes() || remove_stdout[64] != b'\n' {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if exists.exit_code != Some(1) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !exists.stdout.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if cgroup_absent.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !cgroup_absent.stdout.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if boot_after.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    check_boot_uuid(&boot_after.stdout).map_err(|_| INVALID_NATIVE_SCOPE)?;

    let boot_bytes = if boot_after.stdout.len() == 37 {
        &boot_after.stdout[..36]
    } else {
        &boot_after.stdout[..]
    };

    if boot_bytes != scope.boot_uuid.as_bytes() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    Ok(())
}

pub(crate) fn native_created_scope_cleanup_collect(
    request: &NativeCreatedScopeRequest<'_>,
    scope: &NativeCreatedScopeBinding,
) -> Result<NativeCleanupCapture, &'static str> {
    let start_instant = std::time::Instant::now();
    let overall_budget = std::time::Duration::from_secs(45);
    let deadline = match start_instant.checked_add(overall_budget) {
        Some(dl) => dl,
        None => return Err(NATIVE_ATTACH_BOUNDS),
    };

    let mut result = NativeCleanupCapture {
        boot_before: None,
        remove: None,
        exists: None,
        cgroup_absent: None,
        boot_after: None,
        fresh_host: None,
        cleanup_verified: false,
        error: None,
    };

    let preflight = native_created_cleanup_preflight(request, scope)?;
    result.fresh_host = Some(preflight.fresh_host);
    let cgroup_target = preflight.cgroup_target;

    let local_cancel = std::sync::atomic::AtomicBool::new(false);

    // Call 1: BootId before (Reserve: 42250ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(42250) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match guest_probe(request.home, GuestRole::BootId, &local_cancel) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.boot_before = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.boot_before {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.stdout.len() > 37 {
            result.error = Some(NATIVE_ATTACH_BOUNDS);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code != Some(0) {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
        if let Err(err) = check_boot_uuid(&c_ref.stdout) {
            result.error = Some(err);
            return Ok(result);
        }
        let boot_bytes = if c_ref.stdout.len() == 37 {
            &c_ref.stdout[..36]
        } else {
            &c_ref.stdout[..]
        };
        if boot_bytes != scope.boot_uuid.as_bytes() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Immediately before Remove: recheck retained fresh_host and request snapshots
    {
        let fh = match &result.fresh_host {
            Some(h) => h,
            None => {
                result.error = Some(STALE_NATIVE_ATTACH);
                return Ok(result);
            }
        };
        if fh.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.stored.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.connected.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.host.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
    }

    // Call 2: Remove (Reserve: 34000ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(34000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::Remove,
            request.context,
            scope.cid.as_str(),
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.remove = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.remove {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 3: Exists (Reserve: 25750ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(25750) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::Exists,
            request.context,
            scope.cid.as_str(),
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.exists = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.exists {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 4: CgroupAbsent (Reserve: 17500ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(17500) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::CgroupAbsent(&cgroup_target),
            request.context,
            scope.cid.as_str(),
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.cgroup_absent = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.cgroup_absent {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 5: BootId after (Reserve: 9250ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(9250) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match guest_probe(request.home, GuestRole::BootId, &local_cancel) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.boot_after = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.boot_after {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.stdout.len() > 37 {
            result.error = Some(NATIVE_ATTACH_BOUNDS);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Post-capture validation
    let (rem_ref, ex_ref, cg_ref, ba_ref) = match (
        &result.remove,
        &result.exists,
        &result.cgroup_absent,
        &result.boot_after,
    ) {
        (Some(r), Some(e), Some(c), Some(b)) => (r, e, c, b),
        _ => {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    };

    if let Err(err) = native_created_scope_cleanup_validate(scope, rem_ref, ex_ref, cg_ref, ba_ref) {
        result.error = Some(err);
        return Ok(result);
    }

    // Recheck the initial retained fresh_host, stored, connected, and host snapshots
    let fh = match &result.fresh_host {
        Some(h) => h,
        None => {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
    };
    if fh.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.stored.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.connected.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.host.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }

    let final_now = std::time::Instant::now();
    let final_remaining = match deadline.checked_duration_since(final_now) {
        Some(rem) => rem,
        None => {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }
    };
    if final_remaining < std::time::Duration::from_millis(1000) {
        result.error = Some("TIMEOUT");
        return Ok(result);
    }

    result.cleanup_verified = true;
    result.error = None;

    Ok(result)
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeInitializationRequest<'a> {
    pub(crate) created: &'a NativeCreatedScopeRequest<'a>,
    pub(crate) scope: &'a NativeCreatedScopeBinding,
    pub(crate) seccomp_digest: &'a str,
    pub(crate) cancel: &'a std::sync::atomic::AtomicBool,
}

pub(crate) struct NativeInitializationCapture {
    pub(crate) init_capture: Option<Capture>,
    pub(crate) image_capture: Option<Capture>,
    pub(crate) initialized_capture: Option<Capture>,
    pub(crate) spec_capture: Option<Capture>,
    pub(crate) boot_capture: Option<Capture>,
    pub(crate) spec: Option<crate::oci_vm::OciSpecSnapshot>,
    pub(crate) initialized: Option<crate::oci_vm::OciInitSnapshot>,
    pub(crate) fresh_host: Option<crate::oci_vm::HostSnapshot>,
    pub(crate) ready: bool,
    pub(crate) error: Option<&'static str>,
}

pub(crate) struct NativeInitializationPreflight {
    fresh_host: crate::oci_vm::HostSnapshot,
}

impl NativeInitializationPreflight {
    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) fn native_initialization_preflight(
    request: &NativeInitializationRequest<'_>,
) -> Result<NativeInitializationPreflight, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }

    if request.seccomp_digest.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    for &b in request.seccomp_digest.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
    }

    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    let cleanup_preflight = native_created_cleanup_preflight(request.created, request.scope)?;

    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    Ok(NativeInitializationPreflight {
        fresh_host: cleanup_preflight.fresh_host,
    })
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

fn execute_fixed_initialization_command(
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    cid: &str,
    initialize: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let home_bytes = home.as_os_str().as_encoded_bytes();
    if home_bytes.is_empty() || home_bytes.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if !valid_home(home) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }
    let role = if initialize {
        crate::oci_roles::Role::Init { cid }
    } else {
        crate::oci_roles::Role::ImageInspect
    };
    let plan = crate::oci_roles::plan_with_budget(context, role)?;
    let expected_role_name = if initialize { "init" } else { "image-inspect" };
    if plan.role() != expected_role_name {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if plan.execution_authority() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let planned_argv = plan.argv();
    if planned_argv.is_empty() || planned_argv[0] != "/opt/homebrew/bin/podman" {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let args: Vec<&str> = planned_argv[1..].iter().map(String::as_str).collect();
    let mut command = podman_command(home, &args, cancel)?;
    command.env_clear();
    command.env("HOME", home);
    command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    command.env("LANG", "C");
    command.current_dir(home);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());

    let child = command.spawn().map_err(|_| INVALID_NATIVE_SCOPE)?;
    Ok(collect_child(
        child,
        std::time::Duration::from_secs(8),
        cancel,
    ))
}

pub(crate) fn native_initialization_collect(
    request: &NativeInitializationRequest<'_>,
) -> Result<NativeInitializationCapture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let start_time = std::time::Instant::now();
    let deadline = start_time
        .checked_add(std::time::Duration::from_secs(45))
        .ok_or("TIMEOUT")?;

    let preflight = native_initialization_preflight(request)?;

    let mut result = NativeInitializationCapture {
        init_capture: None,
        image_capture: None,
        initialized_capture: None,
        spec_capture: None,
        boot_capture: None,
        spec: None,
        initialized: None,
        fresh_host: Some(preflight.fresh_host),
        ready: false,
        error: None,
    };

    macro_rules! fail {
        ($err:expr) => {{
            result.error = Some($err);
            return Ok(result);
        }};
    }

    let check_budget = |reserve_ms: u64| -> Result<(), &'static str> {
        if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err(CANCELLED);
        }
        let now = std::time::Instant::now();
        let remaining = deadline.checked_duration_since(now).ok_or("TIMEOUT")?;
        if remaining < std::time::Duration::from_millis(reserve_ms) {
            return Err("TIMEOUT");
        }
        Ok(())
    };

    let reserve_table: [u64; 5] = [42250, 34000, 25750, 17500, 9250];

    for idx in 0..5 {
        if idx == 0 {
            if let Some(host) = result.fresh_host.as_ref() {
                if let Err(e) = host.verify_current() {
                    fail!(e);
                }
            } else {
                fail!(INVALID_NATIVE_SCOPE);
            }
            if let Err(e) = request.created.stored.verify_current() {
                fail!(e);
            }
            if let Err(e) = request.created.connected.verify_current() {
                fail!(e);
            }
            if let Err(e) = request.created.host.verify_current() {
                fail!(e);
            }
        }

        if let Err(e) = check_budget(reserve_table[idx]) {
            fail!(e);
        }

        let cmd_result = match idx {
            0 => execute_fixed_initialization_command(
                request.created.home,
                request.created.context,
                request.scope.cid.as_str(),
                true,
                request.cancel,
            ),
            1 => execute_fixed_initialization_command(
                request.created.home,
                request.created.context,
                request.scope.cid.as_str(),
                false,
                request.cancel,
            ),
            2 => probe_container_inspect(
                request.created.home,
                request.scope.cid.as_str(),
                request.cancel,
            ),
            3 => probe_container_spec(
                request.created.home,
                request.scope.cid.as_str(),
                request.cancel,
            ),
            4 => guest_probe(request.created.home, GuestRole::BootId, request.cancel),
            _ => fail!(INVALID_NATIVE_SCOPE),
        };

        let cap = match cmd_result {
            Ok(c) => c,
            Err(e) => fail!(e),
        };

        let slot = match idx {
            0 => &mut result.init_capture,
            1 => &mut result.image_capture,
            2 => &mut result.initialized_capture,
            3 => &mut result.spec_capture,
            4 => &mut result.boot_capture,
            _ => fail!(INVALID_NATIVE_SCOPE),
        };
        *slot = Some(cap);

        if let Err(e) = check_budget(1000) {
            fail!(e);
        }

        let slot_ref = match slot.as_ref() {
            Some(c) => c,
            None => fail!(INVALID_NATIVE_SCOPE),
        };

        if let Err(e) = check_capture_bounds(slot_ref) {
            fail!(e);
        }
        if let Err(e) = check_cleanup_capture_base(slot_ref) {
            fail!(e);
        }
        if slot_ref.exit_code != Some(0) {
            fail!(INVALID_NATIVE_SCOPE);
        }

        if idx == 0 {
            if slot_ref.stdout.len() != 65 {
                fail!(INVALID_NATIVE_SCOPE);
            }
            let expected_bytes = format!("{}\n", request.scope.cid);
            if slot_ref.stdout.as_slice() != expected_bytes.as_bytes() {
                fail!(INVALID_NATIVE_SCOPE);
            }
        } else if idx == 4 && slot_ref.stdout.len() > 37 {
            fail!(INVALID_NATIVE_SCOPE);
        }
    }

    let actual_boot_cap = match result.boot_capture.as_ref() {
        Some(c) => c,
        None => fail!(INVALID_NATIVE_SCOPE),
    };
    if let Err(e) = check_boot_uuid(&actual_boot_cap.stdout) {
        fail!(e);
    }
    let actual_boot_uuid_bytes = if actual_boot_cap.stdout.len() == 37 {
        &actual_boot_cap.stdout[..36]
    } else {
        actual_boot_cap.stdout.as_slice()
    };
    if actual_boot_uuid_bytes != request.scope.boot_uuid.as_bytes() {
        fail!(INVALID_NATIVE_SCOPE);
    }

    let spec_expected = crate::oci_vm::OciSpecExpected {
        cid: &request.scope.cid,
        nonce: &request.created.context.nonce,
        seccomp_digest: request.seccomp_digest,
        argv: request.created.argv,
    };
    let actual_spec_cap = match result.spec_capture.as_ref() {
        Some(c) => c,
        None => fail!(INVALID_NATIVE_SCOPE),
    };
    let validated_spec = match crate::oci_vm::validate_oci_spec(actual_spec_cap, &spec_expected) {
        Ok(s) => s,
        Err(e) => fail!(e),
    };
    result.spec = Some(validated_spec);

    let retained_spec = match result.spec.as_ref() {
        Some(s) => s,
        None => fail!(INVALID_NATIVE_SCOPE),
    };

    let init_expected = crate::oci_vm::OciInitExpected {
        cid: &request.scope.cid,
        nonce: &request.created.context.nonce,
        contract_digest: &request.created.context.contract_digest,
        revision: &request.created.context.revision,
        check_id: &request.created.context.check_id,
        image: &request.created.context.image,
        platform_digest: &request.created.context.platform_digest,
        timeout_seconds: request.created.context.timeout_seconds,
        argv: request.created.argv,
    };

    let actual_image_cap = match result.image_capture.as_ref() {
        Some(c) => c,
        None => fail!(INVALID_NATIVE_SCOPE),
    };
    let actual_initialized_cap = match result.initialized_capture.as_ref() {
        Some(c) => c,
        None => fail!(INVALID_NATIVE_SCOPE),
    };

    let validated_init = match crate::oci_vm::validate_initialized_container_with_budget(
        actual_image_cap,
        actual_initialized_cap,
        retained_spec,
        &init_expected,
    ) {
        Ok(i) => i,
        Err(e) => fail!(e),
    };
    result.initialized = Some(validated_init);

    if let Err(e) = request.created.stored.verify_current() {
        fail!(e);
    }
    if let Err(e) = request.created.connected.verify_current() {
        fail!(e);
    }
    if let Err(e) = request.created.host.verify_current() {
        fail!(e);
    }
    if let Some(host) = result.fresh_host.as_ref() {
        if let Err(e) = host.verify_current() {
            fail!(e);
        }
    } else {
        fail!(INVALID_NATIVE_SCOPE);
    }

    if let Err(e) = check_budget(1000) {
        fail!(e);
    }

    result.ready = true;
    result.error = None;
    Ok(result)
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCreatedTaskCapture {
    pub(crate) fresh_host: crate::oci_vm::HostSnapshot,
    pub(crate) initialization: Option<NativeInitializationCapture>,
    pub(crate) attach: Option<NativeOwnedAttachCapture>,
    pub(crate) cleanup: Option<NativeCleanupCapture>,
    pub(crate) initialization_error: Option<&'static str>,
    pub(crate) attach_error: Option<&'static str>,
    pub(crate) cleanup_error: Option<&'static str>,
}

pub(crate) fn native_created_task_collect(
    request: &NativeInitializationRequest<'_>,
    collector_timeout: std::time::Duration,
) -> Result<NativeCreatedTaskCapture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let timeout_seconds = request.created.context.timeout_seconds;
    if !(35..=3600).contains(&timeout_seconds) {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if collector_timeout != std::time::Duration::from_secs(timeout_seconds) {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let digest_bytes = request.seccomp_digest.as_bytes();
    if digest_bytes.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let mut idx = 0;
    while idx < 64 {
        let b = digest_bytes[idx];
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        idx += 1;
    }

    let preflight = native_created_cleanup_preflight(request.created, request.scope)?;

    let mut result = NativeCreatedTaskCapture {
        fresh_host: preflight.fresh_host,
        initialization: None,
        attach: None,
        cleanup: None,
        initialization_error: None,
        attach_error: None,
        cleanup_error: None,
    };

    let init_res = native_initialization_collect(request);
    let proceed_to_attach = match init_res {
        Ok(init_capture) => {
            result.initialization = Some(init_capture);
            match result.initialization.as_ref() {
                Some(retained_init) => {
                    if !retained_init.ready || retained_init.error.is_some() {
                        result.initialization_error = match retained_init.error {
                            Some(err) => Some(err),
                            None => Some(INVALID_NATIVE_SCOPE),
                        };
                        false
                    } else {
                        true
                    }
                }
                None => false,
            }
        }
        Err(err) => {
            result.initialization_error = Some(err);
            false
        }
    };

    if proceed_to_attach {
        let attach_res = (|| -> Result<NativeOwnedAttachCapture, &'static str> {
            let init_borrowed = match result.initialization.as_ref() {
                Some(i) => i,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let image = match init_borrowed.image_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let inspection = match init_borrowed.initialized_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let spec = match init_borrowed.spec_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let boot = match init_borrowed.boot_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let spec_snapshot = match init_borrowed.spec.as_ref() {
                Some(s) => s,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let initialized_snapshot = match init_borrowed.initialized.as_ref() {
                Some(s) => s,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let ctx = request.created.context;
            let cid = request.scope.cid();
            let expected = crate::oci_vm::OciInitExpected {
                cid,
                nonce: ctx.nonce,
                contract_digest: ctx.contract_digest,
                revision: ctx.revision,
                check_id: ctx.check_id,
                image: ctx.image,
                platform_digest: ctx.platform_digest,
                timeout_seconds: ctx.timeout_seconds,
                argv: request.created.argv,
            };
            let spec_expected = crate::oci_vm::OciSpecExpected {
                cid,
                nonce: ctx.nonce,
                seccomp_digest: request.seccomp_digest,
                argv: request.created.argv,
            };
            let attach_req = NativeAttachRequest {
                home: request.created.home,
                context: ctx,
                initialized_expected: &expected,
                spec_expected: &spec_expected,
                cid,
                argv: request.created.argv,
                collector_timeout,
                image_capture: image,
                initialized_capture: inspection,
                original_spec_capture: spec,
                original_boot_capture: boot,
                initialized: initialized_snapshot,
                original_spec: spec_snapshot,
                stored: request.created.stored,
                connected: request.created.connected,
                host: request.created.host,
                cancel: request.cancel,
            };
            native_owned_attach_collect(&attach_req)
        })();

        match attach_res {
            Ok(owned_attach) => {
                result.attach = Some(owned_attach);
                result.attach_error = match result.attach.as_ref() {
                    Some(retained_attach) => retained_attach.attach.barrier_error,
                    None => None,
                };
            }
            Err(err) => {
                result.attach_error = Some(err);
            }
        }
    }

    let cleanup_res = native_created_scope_cleanup_collect(request.created, request.scope);
    match cleanup_res {
        Ok(cleanup_capture) => {
            result.cleanup = Some(cleanup_capture);
            result.cleanup_error = match result.cleanup.as_ref() {
                Some(retained_cleanup) => match retained_cleanup.error {
                    Some(err) => Some(err),
                    None => {
                        if !retained_cleanup.cleanup_verified {
                            Some(INVALID_NATIVE_SCOPE)
                        } else {
                            None
                        }
                    }
                },
                None => None,
            };
        }
        Err(err) => {
            result.cleanup_error = Some(err);
        }
    }

    Ok(result)
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) fn native_created_task_collect_with_watchdog(
    request: &NativeInitializationRequest<'_>,
    attach_budget: std::time::Duration,
) -> Result<NativeCreatedTaskCapture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let timeout_seconds = request.created.context.timeout_seconds;
    if !(40..=3600).contains(&timeout_seconds) {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if attach_budget.subsec_nanos() != 0 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let attach_secs = attach_budget.as_secs();
    if !(35..=3595).contains(&attach_secs) {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if attach_secs > timeout_seconds - 5 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let digest_bytes = request.seccomp_digest.as_bytes();
    if digest_bytes.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let mut idx = 0;
    while idx < 64 {
        let b = digest_bytes[idx];
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        idx += 1;
    }

    let preflight = native_created_cleanup_preflight(request.created, request.scope)?;

    let mut result = NativeCreatedTaskCapture {
        fresh_host: preflight.fresh_host,
        initialization: None,
        attach: None,
        cleanup: None,
        initialization_error: None,
        attach_error: None,
        cleanup_error: None,
    };

    let init_res = native_initialization_collect(request);
    let proceed_to_attach = match init_res {
        Ok(init_capture) => {
            result.initialization = Some(init_capture);
            match result.initialization.as_ref() {
                Some(retained_init) => {
                    if !retained_init.ready || retained_init.error.is_some() {
                        result.initialization_error = match retained_init.error {
                            Some(err) => Some(err),
                            None => Some(INVALID_NATIVE_SCOPE),
                        };
                        false
                    } else {
                        true
                    }
                }
                None => false,
            }
        }
        Err(err) => {
            result.initialization_error = Some(err);
            false
        }
    };

    if proceed_to_attach {
        let attach_res = (|| -> Result<NativeOwnedAttachCapture, &'static str> {
            let init_borrowed = match result.initialization.as_ref() {
                Some(i) => i,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let image = match init_borrowed.image_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let inspection = match init_borrowed.initialized_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let spec = match init_borrowed.spec_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let boot = match init_borrowed.boot_capture.as_ref() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let spec_snapshot = match init_borrowed.spec.as_ref() {
                Some(s) => s,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let initialized_snapshot = match init_borrowed.initialized.as_ref() {
                Some(s) => s,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let ctx = request.created.context;
            let cid = request.scope.cid();
            let expected = crate::oci_vm::OciInitExpected {
                cid,
                nonce: ctx.nonce,
                contract_digest: ctx.contract_digest,
                revision: ctx.revision,
                check_id: ctx.check_id,
                image: ctx.image,
                platform_digest: ctx.platform_digest,
                timeout_seconds: ctx.timeout_seconds,
                argv: request.created.argv,
            };
            let spec_expected = crate::oci_vm::OciSpecExpected {
                cid,
                nonce: ctx.nonce,
                seccomp_digest: request.seccomp_digest,
                argv: request.created.argv,
            };
            let attach_req = NativeAttachRequest {
                home: request.created.home,
                context: ctx,
                initialized_expected: &expected,
                spec_expected: &spec_expected,
                cid,
                argv: request.created.argv,
                collector_timeout: attach_budget,
                image_capture: image,
                initialized_capture: inspection,
                original_spec_capture: spec,
                original_boot_capture: boot,
                initialized: initialized_snapshot,
                original_spec: spec_snapshot,
                stored: request.created.stored,
                connected: request.created.connected,
                host: request.created.host,
                cancel: request.cancel,
            };
            native_owned_attach_collect(&attach_req)
        })();

        match attach_res {
            Ok(owned_attach) => {
                result.attach = Some(owned_attach);
                result.attach_error = match result.attach.as_ref() {
                    Some(retained_attach) => retained_attach.attach.barrier_error,
                    None => None,
                };
            }
            Err(err) => {
                result.attach_error = Some(err);
            }
        }
    }

    let cleanup_res = native_created_scope_cleanup_collect(request.created, request.scope);
    match cleanup_res {
        Ok(cleanup_capture) => {
            result.cleanup = Some(cleanup_capture);
            result.cleanup_error = match result.cleanup.as_ref() {
                Some(retained_cleanup) => match retained_cleanup.error {
                    Some(err) => Some(err),
                    None => {
                        if !retained_cleanup.cleanup_verified {
                            Some(INVALID_NATIVE_SCOPE)
                        } else {
                            None
                        }
                    }
                },
                None => None,
            };
        }
        Err(err) => {
            result.cleanup_error = Some(err);
        }
    }

    Ok(result)
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCreationIntent {
    filename: String,
    record: crate::native_fs::FileSnapshot,
    boot_uuid: String,
    boundary_digest: [u8; 32],
    journal_path: std::path::PathBuf,
    journal_dev: u64,
    journal_inode: u64,
    source_path: std::path::PathBuf,
    source_dev: u64,
    source_inode: u64,
}

impl NativeCreationIntent {
    pub(crate) fn filename(&self) -> &str {
        &self.filename
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) fn native_creation_intent_write(
    journal: &crate::native_fs::Root,
    source: &crate::native_fs::Root,
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    boot: &Capture,
) -> Result<NativeCreationIntent, &'static str> {
    #[cfg(not(target_os = "macos"))]
    { Err(UNSUPPORTED_PLATFORM) }
    #[cfg(target_os = "macos")]
    {
    use std::os::unix::fs::MetadataExt;

    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_enc = home.as_os_str().as_encoded_bytes();
    if home_enc.is_empty() || home_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let journal_enc = journal.path.as_os_str().as_encoded_bytes();
    if journal_enc.is_empty() || journal_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let source_enc = source.path.as_os_str().as_encoded_bytes();
    if source_enc.is_empty() || source_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(context)?;
    check_argv_bounds(argv)?;
    check_capture_bounds(boot)?;

    if boot.stdout.len() > 37 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    check_capture_metadata(boot)?;
    check_boot_uuid(&boot.stdout)?;

    let valid_exe = match argv[0] {
        "/usr/local/cargo/bin/cargo" | "/usr/local/cargo/bin/rustc" => {
            context.image.starts_with("docker.io/library/rust@sha256:")
        }
        "/usr/local/bin/python3" => {
            context.image.starts_with("docker.io/library/python@sha256:")
        }
        "/usr/local/bin/node" => {
            context.image.starts_with("docker.io/library/node@sha256:")
        }
        _ => false,
    };
    if !valid_exe {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if !valid_home(home) {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let _plan = crate::oci_roles::plan_with_budget(
        context,
        crate::oci_roles::Role::Create { argv },
    )?;

    crate::private_state::validate_lexical_path(&journal.path)
        .map_err(|_| INVALID_NATIVE_SCOPE)?;
    crate::private_state::validate_lexical_path(&source.path)
        .map_err(|_| INVALID_NATIVE_SCOPE)?;

    let host_stage_path = std::path::Path::new(context.host_stage);

    if journal.path.starts_with(&source.path) || source.path.starts_with(&journal.path) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if journal.path.starts_with(host_stage_path) || host_stage_path.starts_with(&journal.path) {
        return Err(INVALID_NATIVE_SCOPE);
    }

    source.verify_visible_root()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;
    journal.verify_visible_root()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    let journal_file = std::fs::File::from(
        journal.fd.try_clone().map_err(|_| "NATIVE_CREATION_INTENT_IO")?,
    );
    let m = journal_file.metadata().map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    if !m.is_dir() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m.dev() != journal.dev || m.ino() != journal.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m.uid() != context.host_uid || m.gid() != context.host_gid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if (m.mode() & 0o7777) != 0o700 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    source.verify_visible_root()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    let boundary_digest = compute_boundary_digest(home, context, argv)?;

    let mut boundary_hex = String::with_capacity(64);
    for b in boundary_digest {
        use std::fmt::Write;
        let _ = write!(&mut boundary_hex, "{:02x}", b);
    }

    let boot_uuid_bytes = if boot.stdout.len() == 37 && boot.stdout[36] == b'\n' {
        &boot.stdout[..36]
    } else {
        &boot.stdout[..36]
    };
    let boot_uuid = std::str::from_utf8(boot_uuid_bytes)
        .map_err(|_| INVALID_NATIVE_ATTACH)?
        .to_ascii_lowercase();

    let filename = format!("intent-{}.json", context.nonce);

    let home_str = home.to_str().ok_or(INVALID_NATIVE_SCOPE)?;
    let journal_root_str = journal.path.to_str().ok_or(INVALID_NATIVE_SCOPE)?;
    let source_root_str = source.path.to_str().ok_or(INVALID_NATIVE_SCOPE)?;
    let container_name = format!("sky-m3b-native-{}", context.nonce);

    let mut argv_elements = Vec::with_capacity(argv.len());
    for &arg in argv {
        argv_elements.push(crate::json::JsonValue::String(arg.to_string()));
    }

    let context_obj = vec![
        ("podman".to_string(), crate::json::JsonValue::String(context.podman.to_string())),
        ("machine".to_string(), crate::json::JsonValue::String(context.machine.to_string())),
        ("connection".to_string(), crate::json::JsonValue::String(context.connection.to_string())),
        ("image".to_string(), crate::json::JsonValue::String(context.image.to_string())),
        ("platform_digest".to_string(), crate::json::JsonValue::String(context.platform_digest.to_string())),
        ("host_stage".to_string(), crate::json::JsonValue::String(context.host_stage.to_string())),
        ("configured_stage".to_string(), crate::json::JsonValue::String(context.configured_stage.to_string())),
        ("canonical_stage".to_string(), crate::json::JsonValue::String(context.canonical_stage.to_string())),
        ("share_tag".to_string(), crate::json::JsonValue::String(context.share_tag.to_string())),
        ("nonce".to_string(), crate::json::JsonValue::String(context.nonce.to_string())),
        ("contract_digest".to_string(), crate::json::JsonValue::String(context.contract_digest.to_string())),
        ("revision".to_string(), crate::json::JsonValue::String(context.revision.to_string())),
        ("check_id".to_string(), crate::json::JsonValue::String(context.check_id.to_string())),
        ("host_uid".to_string(), crate::json::JsonValue::Number(context.host_uid.to_string())),
        ("host_gid".to_string(), crate::json::JsonValue::Number(context.host_gid.to_string())),
        ("guest_uid".to_string(), crate::json::JsonValue::Number(context.guest_uid.to_string())),
        ("guest_gid".to_string(), crate::json::JsonValue::Number(context.guest_gid.to_string())),
        ("container_gid".to_string(), crate::json::JsonValue::Number(context.container_gid.to_string())),
        ("timeout_seconds".to_string(), crate::json::JsonValue::Number(context.timeout_seconds.to_string())),
    ];

    let root_obj = vec![
        ("version".to_string(), crate::json::JsonValue::Number("1".to_string())),
        ("state".to_string(), crate::json::JsonValue::String("intent".to_string())),
        ("owner".to_string(), crate::json::JsonValue::String("sky-native-v1".to_string())),
        ("nonce".to_string(), crate::json::JsonValue::String(context.nonce.to_string())),
        ("machine".to_string(), crate::json::JsonValue::String(context.machine.to_string())),
        ("connection".to_string(), crate::json::JsonValue::String(context.connection.to_string())),
        ("home".to_string(), crate::json::JsonValue::String(home_str.to_string())),
        ("container_name".to_string(), crate::json::JsonValue::String(container_name)),
        ("boundary_digest".to_string(), crate::json::JsonValue::String(boundary_hex)),
        ("boot_uuid".to_string(), crate::json::JsonValue::String(boot_uuid.clone())),
        ("journal_root".to_string(), crate::json::JsonValue::String(journal_root_str.to_string())),
        ("journal_dev".to_string(), crate::json::JsonValue::Number(journal.dev.to_string())),
        ("journal_inode".to_string(), crate::json::JsonValue::Number(journal.inode.to_string())),
        ("source_root".to_string(), crate::json::JsonValue::String(source_root_str.to_string())),
        ("source_dev".to_string(), crate::json::JsonValue::Number(source.dev.to_string())),
        ("source_inode".to_string(), crate::json::JsonValue::Number(source.inode.to_string())),
        ("argv".to_string(), crate::json::JsonValue::Array(argv_elements)),
        ("context".to_string(), crate::json::JsonValue::Object(context_obj)),
    ];

    let payload_str = crate::json::stringify(&crate::json::JsonValue::Object(root_obj));
    let payload = payload_str.as_bytes();
    if payload.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    journal.verify_visible_root()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;
    source.verify_visible_root()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    let record = journal.create(&filename, payload, 0o600)
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    journal_file.sync_all()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    source.verify_visible_root()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;
    journal.verify_visible_root()
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    let m_after = journal_file.metadata().map_err(|_| "NATIVE_CREATION_INTENT_IO")?;
    if !m_after.is_dir() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m_after.dev() != journal.dev || m_after.ino() != journal.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m_after.uid() != context.host_uid || m_after.gid() != context.host_gid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if (m_after.mode() & 0o7777) != 0o700 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let read_opt = journal.read(&filename, 65536)
        .map_err(|_| "NATIVE_CREATION_INTENT_IO")?;

    let read_record = match read_opt {
        Some(r) => r,
        None => return Err("NATIVE_CREATION_INTENT_IO"),
    };

    if read_record != record {
        return Err("NATIVE_CREATION_INTENT_IO");
    }
    if read_record.bytes != payload {
        return Err("NATIVE_CREATION_INTENT_IO");
    }
    if read_record.mode != 0o600 {
        return Err("NATIVE_CREATION_INTENT_IO");
    }

    Ok(NativeCreationIntent {
        filename,
        record,
        boot_uuid,
        boundary_digest,
        journal_path: journal.path.clone(),
        journal_dev: journal.dev,
        journal_inode: journal.inode,
        source_path: source.path.clone(),
        source_dev: source.dev,
        source_inode: source.inode,
    })
    }
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

static NATIVE_CREATION_CLAIM_IO: &str = "NATIVE_CREATION_CLAIM_IO";

pub(crate) struct NativeCreationAttempt {
    filename: String,
    record: crate::native_fs::FileSnapshot,
    boundary_digest: [u8; 32],
    boot_uuid: String,
    intent_sha256: String,
    journal_path: std::path::PathBuf,
    journal_dev: u64,
    journal_inode: u64,
    source_path: std::path::PathBuf,
    source_dev: u64,
    source_inode: u64,
}

impl NativeCreationAttempt {
    pub(crate) fn filename(&self) -> &str {
        &self.filename
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

fn validate_creation_inputs(
    journal: &crate::native_fs::Root,
    source: &crate::native_fs::Root,
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    boot: &Capture,
    intent: &NativeCreationIntent,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<([u8; 32], String, String), &'static str> {
    #[cfg(not(target_os = "macos"))]
    { Err(UNSUPPORTED_PLATFORM) }
    #[cfg(target_os = "macos")]
    {
    use std::os::unix::fs::MetadataExt;

    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_enc = home.as_os_str().as_encoded_bytes();
    if home_enc.is_empty() || home_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let journal_enc = journal.path.as_os_str().as_encoded_bytes();
    if journal_enc.is_empty() || journal_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let source_enc = source.path.as_os_str().as_encoded_bytes();
    if source_enc.is_empty() || source_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let intent_fn_bytes = intent.filename.as_bytes();
    if intent_fn_bytes.is_empty() || intent_fn_bytes.len() > 256 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let intent_jp_enc = intent.journal_path.as_os_str().as_encoded_bytes();
    if intent_jp_enc.is_empty() || intent_jp_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let intent_sp_enc = intent.source_path.as_os_str().as_encoded_bytes();
    if intent_sp_enc.is_empty() || intent_sp_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let intent_boot_bytes = intent.boot_uuid.as_bytes();
    if intent_boot_bytes.len() != 36 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if intent.record.bytes.is_empty() || intent.record.bytes.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if intent.record.sha256.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    for &b in intent.record.sha256.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }

    let computed_intent_sha = crate::sha256::digest(&intent.record.bytes);
    let mut computed_intent_hex = String::with_capacity(64);
    for b in computed_intent_sha {
        use std::fmt::Write;
        let _ = write!(&mut computed_intent_hex, "{:02x}", b);
    }
    if computed_intent_hex != intent.record.sha256 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if boot.stdout.len() > 37 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    check_capture_metadata(boot)?;
    check_boot_uuid(&boot.stdout)?;

    let valid_exe = match argv[0] {
        "/usr/local/cargo/bin/cargo" | "/usr/local/cargo/bin/rustc" => {
            context.image.starts_with("docker.io/library/rust@sha256:")
        }
        "/usr/local/bin/python3" => {
            context.image.starts_with("docker.io/library/python@sha256:")
        }
        "/usr/local/bin/node" => {
            context.image.starts_with("docker.io/library/node@sha256:")
        }
        _ => false,
    };
    if !valid_exe {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if !valid_home(home) {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let _plan = crate::oci_roles::plan_with_budget(
        context,
        crate::oci_roles::Role::Create { argv },
    )?;

    let expected_intent_fn = format!("intent-{}.json", context.nonce);
    if intent.filename != expected_intent_fn {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if intent.record.mode != 0o600 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let boundary_digest = compute_boundary_digest(home, context, argv)?;
    if boundary_digest != intent.boundary_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let boot_uuid_bytes = if boot.stdout.len() == 37 && boot.stdout[36] == b'\n' {
        &boot.stdout[..36]
    } else {
        &boot.stdout[..36]
    };
    let boot_uuid = std::str::from_utf8(boot_uuid_bytes)
        .map_err(|_| INVALID_NATIVE_ATTACH)?
        .to_ascii_lowercase();

    if boot_uuid != intent.boot_uuid {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if journal.path != intent.journal_path
        || journal.dev != intent.journal_dev
        || journal.inode != intent.journal_inode
        || source.path != intent.source_path
        || source.dev != intent.source_dev
        || source.inode != intent.source_inode
    {
        return Err(INVALID_NATIVE_SCOPE);
    }

    crate::private_state::validate_lexical_path(&journal.path)
        .map_err(|_| INVALID_NATIVE_SCOPE)?;
    crate::private_state::validate_lexical_path(&source.path)
        .map_err(|_| INVALID_NATIVE_SCOPE)?;

    let host_stage_path = std::path::Path::new(context.host_stage);
    if journal.path.starts_with(&source.path) || source.path.starts_with(&journal.path) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if journal.path.starts_with(host_stage_path) || host_stage_path.starts_with(&journal.path) {
        return Err(INVALID_NATIVE_SCOPE);
    }

    source.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    journal.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    let journal_file = std::fs::File::from(
        journal.fd.try_clone().map_err(|_| NATIVE_CREATION_CLAIM_IO)?,
    );
    let m = journal_file.metadata().map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    if !m.is_dir() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m.dev() != journal.dev || m.ino() != journal.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m.uid() != context.host_uid || m.gid() != context.host_gid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if (m.mode() & 0o7777) != 0o700 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let read_opt = journal.read(&intent.filename, 65536)
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    let read_record = match read_opt {
        Some(r) => r,
        None => return Err(NATIVE_CREATION_CLAIM_IO),
    };

    if read_record != intent.record {
        return Err(NATIVE_CREATION_CLAIM_IO);
    }

    source.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    journal.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    let m_after = journal_file.metadata().map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    if !m_after.is_dir() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m_after.dev() != journal.dev || m_after.ino() != journal.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m_after.uid() != context.host_uid || m_after.gid() != context.host_gid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if (m_after.mode() & 0o7777) != 0o700 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    Ok((boundary_digest, boot_uuid, intent.record.sha256.clone()))
    }
}

fn check_pinned_permissions_clean(
    journal: &crate::native_fs::Root,
    source: &crate::native_fs::Root,
    context: &crate::oci_roles::Context<'_>,
    intent: &NativeCreationIntent,
) -> Result<(), &'static str> {
    #[cfg(not(target_os = "macos"))]
    { Err(UNSUPPORTED_PLATFORM) }
    #[cfg(target_os = "macos")]
    {
    use std::os::unix::fs::MetadataExt;

    source.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    journal.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    let journal_file = std::fs::File::from(
        journal.fd.try_clone().map_err(|_| NATIVE_CREATION_CLAIM_IO)?,
    );
    let m = journal_file.metadata().map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    if !m.is_dir() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m.dev() != journal.dev || m.ino() != journal.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m.uid() != context.host_uid || m.gid() != context.host_gid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if (m.mode() & 0o7777) != 0o700 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let intent_read = journal.read(&intent.filename, 65536)
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    let intent_snapshot = match intent_read {
        Some(r) => r,
        None => return Err(NATIVE_CREATION_CLAIM_IO),
    };
    if intent_snapshot != intent.record {
        return Err(NATIVE_CREATION_CLAIM_IO);
    }

    source.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    journal.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    let m_final = journal_file.metadata().map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    if !m_final.is_dir() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m_final.dev() != journal.dev || m_final.ino() != journal.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if m_final.uid() != context.host_uid || m_final.gid() != context.host_gid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if (m_final.mode() & 0o7777) != 0o700 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    Ok(())
    }
}

pub(crate) fn native_creation_attempt_claim(
    journal: &crate::native_fs::Root,
    source: &crate::native_fs::Root,
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    boot: &Capture,
    intent: &NativeCreationIntent,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<NativeCreationAttempt, &'static str> {
    #[cfg(not(target_os = "macos"))]
    { Err(UNSUPPORTED_PLATFORM) }
    #[cfg(target_os = "macos")]
    {
    check_context_bounds(context)?;
    check_argv_bounds(argv)?;
    check_capture_bounds(boot)?;

    let (boundary_digest, boot_uuid, intent_sha256) = validate_creation_inputs(
        journal,
        source,
        home,
        context,
        argv,
        boot,
        intent,
        cancel,
    )?;

    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    let mut boundary_hex = String::with_capacity(64);
    for b in boundary_digest {
        use std::fmt::Write;
        let _ = write!(&mut boundary_hex, "{:02x}", b);
    }

    let attempt_filename = format!("attempt-{}.json", context.nonce);

    let attempt_obj = vec![
        ("version".to_string(), crate::json::JsonValue::Number("1".to_string())),
        ("state".to_string(), crate::json::JsonValue::String("attempt".to_string())),
        ("owner".to_string(), crate::json::JsonValue::String("sky-native-v1".to_string())),
        ("nonce".to_string(), crate::json::JsonValue::String(context.nonce.to_string())),
        ("intent".to_string(), crate::json::JsonValue::String(intent.filename.to_string())),
        ("intent_sha256".to_string(), crate::json::JsonValue::String(intent_sha256.clone())),
        ("boundary_digest".to_string(), crate::json::JsonValue::String(boundary_hex)),
        ("boot_uuid".to_string(), crate::json::JsonValue::String(boot_uuid.clone())),
    ];

    let payload_str = crate::json::stringify(&crate::json::JsonValue::Object(attempt_obj));
    let payload = payload_str.as_bytes();
    if payload.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    journal.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    source.verify_visible_root()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    let record = journal.create(&attempt_filename, payload, 0o600)
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    let journal_file = std::fs::File::from(
        journal.fd.try_clone().map_err(|_| NATIVE_CREATION_CLAIM_IO)?,
    );
    journal_file.sync_all()
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;

    check_pinned_permissions_clean(journal, source, context, intent)?;

    let attempt_read_opt = journal.read(&attempt_filename, 65536)
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    let attempt_read = match attempt_read_opt {
        Some(r) => r,
        None => return Err(NATIVE_CREATION_CLAIM_IO),
    };

    if attempt_read != record {
        return Err(NATIVE_CREATION_CLAIM_IO);
    }
    if attempt_read.bytes != payload {
        return Err(NATIVE_CREATION_CLAIM_IO);
    }
    if attempt_read.mode != 0o600 {
        return Err(NATIVE_CREATION_CLAIM_IO);
    }

    Ok(NativeCreationAttempt {
        filename: attempt_filename,
        record,
        boundary_digest,
        boot_uuid,
        intent_sha256,
        journal_path: journal.path.clone(),
        journal_dev: journal.dev,
        journal_inode: journal.inode,
        source_path: source.path.clone(),
        source_dev: source.dev,
        source_inode: source.inode,
    })
    }
}

pub(crate) fn native_creation_attempt_verify(
    journal: &crate::native_fs::Root,
    source: &crate::native_fs::Root,
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    boot: &Capture,
    intent: &NativeCreationIntent,
    attempt: &NativeCreationAttempt,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), &'static str> {
    check_context_bounds(context)?;
    check_argv_bounds(argv)?;
    check_capture_bounds(boot)?;

    let att_fn_bytes = attempt.filename.as_bytes();
    if att_fn_bytes.is_empty() || att_fn_bytes.len() > 256 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let att_jp_enc = attempt.journal_path.as_os_str().as_encoded_bytes();
    if att_jp_enc.is_empty() || att_jp_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let att_sp_enc = attempt.source_path.as_os_str().as_encoded_bytes();
    if att_sp_enc.is_empty() || att_sp_enc.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let att_boot_bytes = attempt.boot_uuid.as_bytes();
    if att_boot_bytes.len() != 36 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if attempt.intent_sha256.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if attempt.record.bytes.is_empty() || attempt.record.bytes.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if attempt.record.sha256.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if attempt.record.mode != 0o600 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let expected_attempt_fn = format!("attempt-{}.json", context.nonce);
    if attempt.filename != expected_attempt_fn {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let (boundary_digest, boot_uuid, intent_sha256) = validate_creation_inputs(
        journal,
        source,
        home,
        context,
        argv,
        boot,
        intent,
        cancel,
    )?;

    if attempt.boundary_digest != boundary_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if attempt.boot_uuid != boot_uuid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if attempt.intent_sha256 != intent_sha256 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if attempt.journal_path != journal.path
        || attempt.journal_dev != journal.dev
        || attempt.journal_inode != journal.inode
        || attempt.source_path != source.path
        || attempt.source_dev != source.dev
        || attempt.source_inode != source.inode
    {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let actual_attempt_read_opt = journal.read(&attempt.filename, 65536)
        .map_err(|_| NATIVE_CREATION_CLAIM_IO)?;
    let actual_attempt_read = match actual_attempt_read_opt {
        Some(r) => r,
        None => return Err(NATIVE_CREATION_CLAIM_IO),
    };

    if actual_attempt_read != attempt.record {
        return Err(NATIVE_CREATION_CLAIM_IO);
    }
    if actual_attempt_read.mode != 0o600 {
        return Err(NATIVE_CREATION_CLAIM_IO);
    }

    check_pinned_permissions_clean(journal, source, context, intent)?;

    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    Ok(())
}

// Sky by NEXCORE · Created by Teo; Copyright (c) 2026 Teo; SPDX-License-Identifier: MPL-2.0.

pub(crate) struct NativeCreationRequest<'a> {
    pub(crate) journal: &'a crate::native_fs::Root,
    pub(crate) source: &'a crate::native_fs::Root,
    pub(crate) home: &'a std::path::Path,
    pub(crate) context: &'a crate::oci_roles::Context<'a>,
    pub(crate) argv: &'a [&'a str],
    pub(crate) boot: &'a Capture,
    pub(crate) intent: &'a NativeCreationIntent,
    pub(crate) stored: &'a crate::oci_vm::StoredSnapshot,
    pub(crate) connected: &'a crate::oci_vm::ConnectedSnapshot,
    pub(crate) host: &'a crate::oci_vm::HostSnapshot,
    pub(crate) cancel: &'a std::sync::atomic::AtomicBool,
}

pub(crate) struct NativeCreationCapture {
    pub(crate) fresh_host: crate::oci_vm::HostSnapshot,
    pub(crate) attempt: NativeCreationAttempt,
    pub(crate) boot_capture: Option<Capture>,
    pub(crate) create_capture: Option<Capture>,
    pub(crate) scope: Option<NativeCreatedScopeBinding>,
    pub(crate) error: Option<&'static str>,
}

fn execute_fixed_create(
    argv: &[String],
    home: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
    let mut cmd = podman_command(home, &args, cancel)?;
    cmd.env_clear();
    cmd.env("HOME", home.as_os_str());
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    cmd.env("LANG", "C");
    cmd.current_dir(home);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return Err("SPAWN_FAILED"),
    };

    Ok(collect_child(
        child,
        std::time::Duration::from_secs(8),
        cancel,
    ))
}

pub(crate) fn native_creation_collect(
    request: &NativeCreationRequest<'_>,
    attempt: NativeCreationAttempt,
) -> Result<NativeCreationCapture, &'static str> {
    let start_time = std::time::Instant::now();
    let total_budget = std::time::Duration::from_secs(20);

    let check_reserve = |req_ms: u64| -> bool {
        let elapsed = std::time::Instant::now().checked_duration_since(start_time);
        match elapsed {
            Some(d) => match total_budget.checked_sub(d) {
                Some(rem) => rem >= std::time::Duration::from_millis(req_ms),
                None => false,
            },
            None => false,
        }
    };

    native_creation_attempt_verify(
        request.journal,
        request.source,
        request.home,
        request.context,
        request.argv,
        request.boot,
        request.intent,
        &attempt,
        request.cancel,
    )?;

    let plan = crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::Create { argv: request.argv },
    )?;

    if plan.role() != "create" || plan.execution_authority() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let plan_argv = plan.argv();
    if plan_argv.is_empty() || plan_argv[0] != "/opt/homebrew/bin/podman" {
        return Err(INVALID_NATIVE_SCOPE);
    }

    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;

    let expected = crate::oci_vm::HostExpected {
        host_stage: std::path::Path::new(request.context.host_stage),
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
        host_gid: request.context.host_gid,
    };

    let fresh_host = crate::oci_vm::read_host_constraints(request.home, &expected)?;

    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;

    native_creation_attempt_verify(
        request.journal,
        request.source,
        request.home,
        request.context,
        request.argv,
        request.boot,
        request.intent,
        &attempt,
        request.cancel,
    )?;

    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;

    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(CANCELLED);
    }

    if !check_reserve(17500) {
        return Err("TIMEOUT");
    }

    let mut result = NativeCreationCapture {
        fresh_host,
        attempt,
        boot_capture: None,
        create_capture: None,
        scope: None,
        error: None,
    };

    let boot_res = guest_probe(request.home, GuestRole::BootId, request.cancel);
    let current_boot = match boot_res {
        Ok(cap) => {
            result.boot_capture = Some(cap);
            match result.boot_capture.as_ref() {
                Some(c) => c,
                None => {
                    result.error = Some("INTERNAL_ERROR");
                    return Ok(result);
                }
            }
        }
        Err(err_msg) => {
            result.error = Some(err_msg);
            return Ok(result);
        }
    };

    if !check_reserve(1000) {
        result.error = Some("TIMEOUT");
        return Ok(result);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
        result.error = Some(CANCELLED);
        return Ok(result);
    }

    if let Err(err_msg) = native_creation_attempt_verify(
        request.journal,
        request.source,
        request.home,
        request.context,
        request.argv,
        current_boot,
        request.intent,
        &result.attempt,
        request.cancel,
    ) {
        result.error = Some(err_msg);
        return Ok(result);
    }

    if let Err(err_msg) = result.fresh_host.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.stored.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.connected.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.host.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }

    if let Err(err_msg) = native_creation_attempt_verify(
        request.journal,
        request.source,
        request.home,
        request.context,
        request.argv,
        current_boot,
        request.intent,
        &result.attempt,
        request.cancel,
    ) {
        result.error = Some(err_msg);
        return Ok(result);
    }

    if let Err(err_msg) = result.fresh_host.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.stored.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.connected.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.host.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
        result.error = Some(CANCELLED);
        return Ok(result);
    }

    if !check_reserve(9250) {
        result.error = Some("TIMEOUT");
        return Ok(result);
    }

    let create_res = execute_fixed_create(plan_argv, request.home, request.cancel);
    let current_create = match create_res {
        Ok(cap) => {
            result.create_capture = Some(cap);
            match result.create_capture.as_ref() {
                Some(c) => c,
                None => {
                    result.error = Some("INTERNAL_ERROR");
                    return Ok(result);
                }
            }
        }
        Err(err_msg) => {
            result.error = Some(err_msg);
            return Ok(result);
        }
    };

    if !check_reserve(1000) {
        result.error = Some("TIMEOUT");
        return Ok(result);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
        result.error = Some(CANCELLED);
        return Ok(result);
    }

    let scope_req = NativeCreatedScopeRequest {
        home: request.home,
        context: request.context,
        argv: request.argv,
        create_capture: current_create,
        boot_capture: current_boot,
        stored: request.stored,
        connected: request.connected,
        host: request.host,
    };

    let bind_res = native_created_scope_bind(&scope_req, &result.fresh_host);
    match bind_res {
        Ok(b) => {
            result.scope = Some(b);
        }
        Err(err_msg) => {
            result.error = Some(err_msg);
            return Ok(result);
        }
    }

    if let Err(err_msg) = native_creation_attempt_verify(
        request.journal,
        request.source,
        request.home,
        request.context,
        request.argv,
        current_boot,
        request.intent,
        &result.attempt,
        request.cancel,
    ) {
        result.error = Some(err_msg);
        return Ok(result);
    }

    if let Err(err_msg) = result.fresh_host.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.stored.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.connected.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }
    if let Err(err_msg) = request.host.verify_current() {
        result.error = Some(err_msg);
        return Ok(result);
    }

    if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
        result.error = Some(CANCELLED);
        return Ok(result);
    }

    if !check_reserve(1000) {
        result.error = Some("TIMEOUT");
        return Ok(result);
    }

    result.error = None;
    Ok(result)
}

// Sky by NEXCORE · Created by Teo; Copyright (c) 2026 Teo; SPDX-License-Identifier: MPL-2.0.

pub(crate) struct NativeCreationTaskCapture {
    pub(crate) creation: NativeCreationCapture,
    pub(crate) task: Option<NativeCreatedTaskCapture>,
    pub(crate) recovered_scope: Option<NativeCreatedScopeBinding>,
    pub(crate) safety_cleanup: Option<NativeCleanupCapture>,
    pub(crate) scope_error: Option<&'static str>,
    pub(crate) task_error: Option<&'static str>,
    pub(crate) safety_cleanup_error: Option<&'static str>,
}

fn validate_task_bounds(
    timeout_seconds: u64,
    seccomp_digest: &str,
    attach_budget: std::time::Duration,
) -> Result<(), &'static str> {
    if !(40..=3600).contains(&timeout_seconds) {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let digest_bytes = seccomp_digest.as_bytes();
    if digest_bytes.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let mut idx = 0;
    while idx < 64 {
        let b = digest_bytes[idx];
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        idx += 1;
    }
    if attach_budget.subsec_nanos() != 0 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let attach_secs = attach_budget.as_secs();
    if !(35..=3595).contains(&attach_secs) {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if attach_secs > timeout_seconds - 5 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    Ok(())
}

pub(crate) fn native_creation_task_collect(
    request: &NativeCreationRequest<'_>,
    attempt: NativeCreationAttempt,
    seccomp_digest: &str,
    attach_budget: std::time::Duration,
) -> Result<NativeCreationTaskCapture, &'static str> {
    validate_task_bounds(request.context.timeout_seconds, seccomp_digest, attach_budget)?;

    let creation_capture = native_creation_collect(request, attempt)?;

    let mut result = NativeCreationTaskCapture {
        creation: creation_capture,
        task: None,
        recovered_scope: None,
        safety_cleanup: None,
        scope_error: None,
        task_error: None,
        safety_cleanup_error: None,
    };

    if result.creation.error.is_none() && result.creation.scope.is_some() {
        let current_boot = match result.creation.boot_capture.as_ref() {
            Some(b) => b,
            None => {
                result.task_error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };
        let current_create = match result.creation.create_capture.as_ref() {
            Some(c) => c,
            None => {
                result.task_error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };
        let actual_scope = match result.creation.scope.as_ref() {
            Some(s) => s,
            None => {
                result.task_error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        let scope_req = NativeCreatedScopeRequest {
            home: request.home,
            context: request.context,
            argv: request.argv,
            create_capture: current_create,
            boot_capture: current_boot,
            stored: request.stored,
            connected: request.connected,
            host: request.host,
        };

        let init_req = NativeInitializationRequest {
            created: &scope_req,
            scope: actual_scope,
            seccomp_digest,
            cancel: request.cancel,
        };

        let task_res = native_created_task_collect_with_watchdog(&init_req, attach_budget);
        match task_res {
            Ok(task_capture) => {
                result.task = Some(task_capture);
                let task_ref = match result.task.as_ref() {
                    Some(t) => t,
                    None => return Ok(result),
                };
                if let Some(err) = task_ref.initialization_error {
                    result.task_error = Some(err);
                } else if let Some(err) = task_ref.attach_error {
                    result.task_error = Some(err);
                } else if let Some(err) = task_ref.cleanup_error {
                    result.task_error = Some(err);
                }
                return Ok(result);
            }
            Err(err) => {
                result.task_error = Some(err);
            }
        }
    }

    let current_boot = match result.creation.boot_capture.as_ref() {
        Some(b) => b,
        None => {
            result.scope_error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    };
    let current_create = match result.creation.create_capture.as_ref() {
        Some(c) => c,
        None => {
            result.scope_error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    };

    let scope_req = NativeCreatedScopeRequest {
        home: request.home,
        context: request.context,
        argv: request.argv,
        create_capture: current_create,
        boot_capture: current_boot,
        stored: request.stored,
        connected: request.connected,
        host: request.host,
    };

    if result.creation.scope.is_none() {
        let bind_res = native_created_scope_bind(&scope_req, &result.creation.fresh_host);
        match bind_res {
            Ok(bound_scope) => {
                result.recovered_scope = Some(bound_scope);
            }
            Err(err) => {
                result.scope_error = Some(err);
                return Ok(result);
            }
        }
    }

    let cleanup_scope = match result.creation.scope.as_ref() {
        Some(s) => s,
        None => match result.recovered_scope.as_ref() {
            Some(s) => s,
            None => {
                result.scope_error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        },
    };

    let cleanup_res = native_created_scope_cleanup_collect(&scope_req, cleanup_scope);
    match cleanup_res {
        Ok(cleanup_capture) => {
            result.safety_cleanup = Some(cleanup_capture);
            if let Some(retained_cleanup) = result.safety_cleanup.as_ref() {
                if let Some(err) = retained_cleanup.error {
                    result.safety_cleanup_error = Some(err);
                } else if !retained_cleanup.cleanup_verified {
                    result.safety_cleanup_error = Some(INVALID_NATIVE_SCOPE);
                }
            }
        }
        Err(err) => {
            result.safety_cleanup_error = Some(err);
        }
    }

    Ok(result)
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
#[cfg(target_os = "macos")]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(crate) struct NativeStageFile<'a> {
    pub(crate) path: &'a str,
    pub(crate) snapshot: &'a crate::native_fs::FileSnapshot,
}

pub(crate) struct NativeStageSnapshot<'a> {
    source: &'a crate::native_fs::Root,
    shared: &'a crate::native_fs::Root,
    run_root: crate::native_fs::Root,
    work_root: crate::native_fs::Root,
    parent_roots: Vec<crate::native_fs::Root>,
    selected_paths: Vec<String>,
    original_snapshots: Vec<crate::native_fs::FileSnapshot>,
    copied_snapshots: Vec<crate::native_fs::FileSnapshot>,
    boundary_digest: [u8; 32],
    content_digest: String,
    expected_host_uid: u32,
    expected_host_gid: u32,
    source_dev: u64,
    source_inode: u64,
    shared_dev: u64,
    shared_inode: u64,
}

const KIND_FILE: u8 = 1;
const KIND_PARENT: u8 = 2;

fn validate_raw_lexical_path(p: &Path) -> Result<(), &'static str> {
    let raw = match p.as_os_str().to_str() {
        Some(s) => s,
        None => return Err(INVALID_NATIVE_SCOPE),
    };
    if raw.is_empty() || raw.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if raw.contains('\\') || raw.chars().any(|c| c.is_control()) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if crate::private_state::validate_lexical_path(p).is_err() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    Ok(())
}

fn check_root_meta(
    root: &crate::native_fs::Root,
    expected_uid: u32,
    expected_gid: u32,
    must_be_0700: bool,
) -> Result<(), &'static str> {
    #[cfg(not(target_os = "macos"))]
    { Err(UNSUPPORTED_PLATFORM) }
    #[cfg(target_os = "macos")]
    {
    let cloned_fd = match root.fd.try_clone() {
        Ok(f) => f,
        Err(_) => return Err(INVALID_NATIVE_SCOPE),
    };
    let f = File::from(cloned_fd);
    let meta = match f.metadata() {
        Ok(m) => m,
        Err(_) => return Err(INVALID_NATIVE_SCOPE),
    };
    if !meta.is_dir() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if meta.dev() != root.dev || meta.ino() != root.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if meta.uid() != expected_uid || meta.gid() != expected_gid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if must_be_0700 {
        let perm = meta.permissions().mode();
        if (perm & 0o7777) != 0o700 {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }
    Ok(())
    }
}

fn verify_all_held_roots(
    source: &crate::native_fs::Root,
    shared: &crate::native_fs::Root,
    run: Option<&crate::native_fs::Root>,
    work: Option<&crate::native_fs::Root>,
    parents: &[crate::native_fs::Root],
    expected_uid: u32,
    expected_gid: u32,
    source_dev: u64,
    source_inode: u64,
    shared_dev: u64,
    shared_inode: u64,
) -> Result<(), &'static str> {
    if source.verify_visible_root().is_err() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if source.dev != source_dev || source.inode != source_inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if shared.verify_visible_root().is_err() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if shared.dev != shared_dev || shared.inode != shared_inode {
        return Err(INVALID_NATIVE_SCOPE);
    }
    check_root_meta(shared, expected_uid, expected_gid, true)?;

    let mut seen_dirs = BTreeSet::new();
    seen_dirs.insert((source.dev, source.inode));
    if !seen_dirs.insert((shared.dev, shared.inode)) {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if let Some(r) = run {
        if r.verify_visible_root().is_err() {
            return Err(INVALID_NATIVE_SCOPE);
        }
        check_root_meta(r, expected_uid, expected_gid, true)?;
        if !seen_dirs.insert((r.dev, r.inode)) {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }

    if let Some(w) = work {
        if w.verify_visible_root().is_err() {
            return Err(INVALID_NATIVE_SCOPE);
        }
        check_root_meta(w, expected_uid, expected_gid, true)?;
        if !seen_dirs.insert((w.dev, w.inode)) {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }

    for p in parents {
        if p.verify_visible_root().is_err() {
            return Err(INVALID_NATIVE_SCOPE);
        }
        check_root_meta(p, expected_uid, expected_gid, true)?;
        if !seen_dirs.insert((p.dev, p.inode)) {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }

    Ok(())
}

fn sync_root_dir(root: &crate::native_fs::Root) -> Result<(), &'static str> {
    #[cfg(not(target_os = "macos"))]
    { Err(UNSUPPORTED_PLATFORM) }
    #[cfg(target_os = "macos")]
    {
    let cloned_fd = match root.fd.try_clone() {
        Ok(f) => f,
        Err(_) => return Err(INVALID_NATIVE_SCOPE),
    };
    let f = File::from(cloned_fd);
    if f.sync_all().is_err() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    Ok(())
    }
}

pub(crate) fn native_stage_prepare<'a>(
    source: &'a crate::native_fs::Root,
    shared: &'a crate::native_fs::Root,
    home: &Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    files: &[NativeStageFile<'_>],
) -> Result<NativeStageSnapshot<'a>, &'static str> {
    validate_raw_lexical_path(home)?;
    validate_raw_lexical_path(&source.path)?;
    validate_raw_lexical_path(&shared.path)?;

    check_context_bounds(context)?;
    check_argv_bounds(argv)?;

    if context.timeout_seconds < 40 || context.timeout_seconds > 3600 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let shared_path_str = match shared.path.to_str() {
        Some(s) => s,
        None => return Err(INVALID_NATIVE_SCOPE),
    };
    if shared_path_str != context.host_stage {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if source.path == shared.path
        || source.path.starts_with(&shared.path)
        || shared.path.starts_with(&source.path)
    {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if source.dev == shared.dev && source.inode == shared.inode {
        return Err(INVALID_NATIVE_SCOPE);
    }

    crate::oci_roles::plan_with_budget(
        context,
        crate::oci_roles::Role::Create { argv },
    )?;

    let boundary_digest = compute_boundary_digest(home, context, argv)?;

    let source_dev = source.dev;
    let source_inode = source.inode;
    let shared_dev = shared.dev;
    let shared_inode = shared.inode;
    let exp_uid = context.host_uid;
    let exp_gid = context.host_gid;

    verify_all_held_roots(
        source, shared, None, None, &[], exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;

    if files.is_empty() || files.len() > 1023 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let mut fold_map: BTreeMap<String, (String, u8)> = BTreeMap::new();
    let mut necessary_parents: BTreeSet<String> = BTreeSet::new();

    let mut prev_path: Option<&str> = None;
    let mut total_bytes: usize = 0;

    for entry in files {
        let p = entry.path;
        if let Some(prev) = prev_path {
            if p <= prev {
                return Err(INVALID_NATIVE_SCOPE);
            }
        }
        prev_path = Some(p);

        if p.is_empty() || p.len() > 1024 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        if crate::contract::validate_path_syntax(p, false).is_err() {
            return Err(INVALID_NATIVE_SCOPE);
        }

        let snap = entry.snapshot;
        if snap.bytes.len() > crate::file_state::MAX_CAPTURE_PER_FILE {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        total_bytes = match total_bytes.checked_add(snap.bytes.len()) {
            Some(sum) => sum,
            None => return Err(NATIVE_ATTACH_BOUNDS),
        };
        if total_bytes > crate::file_state::MAX_CAPTURE_TOTAL {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        if snap.mode > 0o777 || (snap.mode & 0o400) == 0 {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if snap.sha256.len() != 64
            || !snap.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if snap.sha256 != crate::sha256::hex(&snap.bytes) {
            return Err(INVALID_NATIVE_SCOPE);
        }

        let parts: Vec<&str> = p.split('/').collect();
        if parts.is_empty() {
            return Err(INVALID_NATIVE_SCOPE);
        }
        for i in 1..parts.len() {
            let parent_path = parts[..i].join("/");
            necessary_parents.insert(parent_path);
        }
    }

    for parent in &necessary_parents {
        let folded_parent = crate::contract::security_name_fold(parent);
        if let Some((existing_orig, kind)) = fold_map.get(&folded_parent) {
            if *kind != KIND_PARENT || existing_orig != parent {
                return Err(INVALID_NATIVE_SCOPE);
            }
        } else {
            fold_map.insert(folded_parent, (parent.clone(), KIND_PARENT));
        }
    }

    for entry in files {
        let p = entry.path;
        let folded_file = crate::contract::security_name_fold(p);
        if fold_map.contains_key(&folded_file) {
            return Err(INVALID_NATIVE_SCOPE);
        }
        fold_map.insert(folded_file, (p.to_string(), KIND_FILE));
    }

    let total_tree_entries = match files
        .len()
        .checked_add(necessary_parents.len())
        .and_then(|sum| sum.checked_add(1))
    {
        Some(t) => t,
        None => return Err(NATIVE_ATTACH_BOUNDS),
    };
    if total_tree_entries > 1024 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let mut parent_list: Vec<String> = necessary_parents.into_iter().collect();
    parent_list.sort_by(|a, b| {
        let count_a = a.matches('/').count();
        let count_b = b.matches('/').count();
        count_a.cmp(&count_b).then_with(|| a.cmp(b))
    });

    for entry in files {
        let live_read = match source.read(entry.path, crate::file_state::MAX_CAPTURE_PER_FILE) {
            Ok(Some(r)) => r,
            _ => return Err(INVALID_NATIVE_SCOPE),
        };
        if &live_read != entry.snapshot {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }

    let mut content_buf = Vec::new();
    content_buf.extend_from_slice(b"SKY_SELECTED_STAGE_V1");
    for entry in files {
        let p_bytes = entry.path.as_bytes();
        content_buf.extend_from_slice(&(p_bytes.len() as u64).to_le_bytes());
        content_buf.extend_from_slice(p_bytes);
        let snap_bytes = &entry.snapshot.bytes;
        content_buf.extend_from_slice(&(snap_bytes.len() as u64).to_le_bytes());
        content_buf.extend_from_slice(snap_bytes);
        content_buf.extend_from_slice(&(entry.snapshot.mode).to_le_bytes());
    }
    let content_digest = crate::sha256::hex(&content_buf);

    let selected_paths: Vec<String> = files.iter().map(|f| f.path.to_string()).collect();
    let original_snapshots: Vec<crate::native_fs::FileSnapshot> =
        files.iter().map(|f| (*f.snapshot).clone()).collect();
    let mut copied_snapshots: Vec<crate::native_fs::FileSnapshot> =
        Vec::with_capacity(files.len());
    let mut parent_roots: Vec<crate::native_fs::Root> =
        Vec::with_capacity(parent_list.len());

    let run_leaf = format!("run-{}", context.nonce);
    let run_path = shared.path.join(run_leaf);
    let work_path = run_path.join("work");

    verify_all_held_roots(
        source, shared, None, None, &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;
    let run_root = match crate::private_state::create(source, &run_path) {
        Ok(r) => r,
        Err(_) => return Err(INVALID_NATIVE_SCOPE),
    };
    verify_all_held_roots(
        source, shared, Some(&run_root), None, &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;

    verify_all_held_roots(
        source, shared, Some(&run_root), None, &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;
    let work_root = match crate::private_state::create(source, &work_path) {
        Ok(w) => w,
        Err(_) => return Err(INVALID_NATIVE_SCOPE),
    };
    verify_all_held_roots(
        source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;

    for parent_rel in &parent_list {
        let target_parent_path = work_root.path.join(parent_rel);
        verify_all_held_roots(
            source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
        )?;
        let p_root = match crate::private_state::create(source, &target_parent_path) {
            Ok(p) => p,
            Err(_) => return Err(INVALID_NATIVE_SCOPE),
        };
        parent_roots.push(p_root);
        verify_all_held_roots(
            source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
        )?;
    }

    for (entry, orig_snap) in files.iter().zip(&original_snapshots) {
        verify_all_held_roots(
            source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
        )?;
        let copied = match crate::native_create::copy_selected(
            source,
            &work_root,
            entry.path,
            orig_snap,
        ) {
            Ok(c) => c,
            Err(_) => return Err(INVALID_NATIVE_SCOPE),
        };
        copied_snapshots.push(copied);
        verify_all_held_roots(
            source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
        )?;
    }

    for p_root in &parent_roots {
        verify_all_held_roots(
            source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
        )?;
        sync_root_dir(p_root)?;
        verify_all_held_roots(
            source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
        )?;
    }

    verify_all_held_roots(
        source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;
    sync_root_dir(&work_root)?;
    verify_all_held_roots(
        source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;

    verify_all_held_roots(
        source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;
    sync_root_dir(&run_root)?;
    verify_all_held_roots(
        source, shared, Some(&run_root), Some(&work_root), &parent_roots, exp_uid, exp_gid, source_dev, source_inode, shared_dev, shared_inode,
    )?;

    for (entry, orig_snap) in files.iter().zip(&original_snapshots) {
        let live_read = match source.read(entry.path, crate::file_state::MAX_CAPTURE_PER_FILE) {
            Ok(Some(r)) => r,
            _ => return Err(INVALID_NATIVE_SCOPE),
        };
        if &live_read != orig_snap {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }

    for (entry, copied_snap) in files.iter().zip(&copied_snapshots) {
        let work_read = match work_root.read(entry.path, crate::file_state::MAX_CAPTURE_PER_FILE) {
            Ok(Some(r)) => r,
            _ => return Err(INVALID_NATIVE_SCOPE),
        };
        if &work_read != copied_snap {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if copied_snap.bytes != entry.snapshot.bytes
            || copied_snap.sha256 != entry.snapshot.sha256
            || copied_snap.mode != entry.snapshot.mode
        {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }

    let snapshot = NativeStageSnapshot {
        source,
        shared,
        run_root,
        work_root,
        parent_roots,
        selected_paths,
        original_snapshots,
        copied_snapshots,
        boundary_digest,
        content_digest,
        expected_host_uid: exp_uid,
        expected_host_gid: exp_gid,
        source_dev,
        source_inode,
        shared_dev,
        shared_inode,
    };

    snapshot.verify_current(home, context, argv)?;

    Ok(snapshot)
}

impl NativeStageSnapshot<'_> {
    pub(crate) fn work_path(&self) -> &Path {
        &self.work_root.path
    }

    pub(crate) fn run_path(&self) -> &Path {
        &self.run_root.path
    }

    pub(crate) fn content_digest(&self) -> &str {
        &self.content_digest
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }

    pub(crate) fn verify_current(
        &self,
        home: &Path,
        context: &crate::oci_roles::Context<'_>,
        argv: &[&str],
    ) -> Result<(), &'static str> {
        validate_raw_lexical_path(home)?;
        validate_raw_lexical_path(&self.source.path)?;
        validate_raw_lexical_path(&self.shared.path)?;

        check_context_bounds(context)?;
        check_argv_bounds(argv)?;

        if context.timeout_seconds < 40 || context.timeout_seconds > 3600 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        let shared_path_str = match self.shared.path.to_str() {
            Some(s) => s,
            None => return Err(INVALID_NATIVE_SCOPE),
        };
        if shared_path_str != context.host_stage {
            return Err(INVALID_NATIVE_SCOPE);
        }

        if self.source.path == self.shared.path
            || self.source.path.starts_with(&self.shared.path)
            || self.shared.path.starts_with(&self.source.path)
        {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if self.source.dev == self.shared.dev && self.source.inode == self.shared.inode {
            return Err(INVALID_NATIVE_SCOPE);
        }

        crate::oci_roles::plan_with_budget(
            context,
            crate::oci_roles::Role::Create { argv },
        )?;

        let current_boundary = compute_boundary_digest(home, context, argv)?;
        if current_boundary != self.boundary_digest {
            return Err(INVALID_NATIVE_SCOPE);
        }

        if context.host_uid != self.expected_host_uid || context.host_gid != self.expected_host_gid {
            return Err(INVALID_NATIVE_SCOPE);
        }

        verify_all_held_roots(
            self.source,
            self.shared,
            Some(&self.run_root),
            Some(&self.work_root),
            &self.parent_roots,
            self.expected_host_uid,
            self.expected_host_gid,
            self.source_dev,
            self.source_inode,
            self.shared_dev,
            self.shared_inode,
        )?;

        let expected_run_path = self.shared.path.join(format!("run-{}", context.nonce));
        if self.run_root.path != expected_run_path {
            return Err(INVALID_NATIVE_SCOPE);
        }
        let expected_work_path = self.run_root.path.join("work");
        if self.work_root.path != expected_work_path {
            return Err(INVALID_NATIVE_SCOPE);
        }

        for (path, orig_snap) in self.selected_paths.iter().zip(&self.original_snapshots) {
            let live = match self.source.read(path, crate::file_state::MAX_CAPTURE_PER_FILE) {
                Ok(Some(r)) => r,
                _ => return Err(INVALID_NATIVE_SCOPE),
            };
            if &live != orig_snap {
                return Err(INVALID_NATIVE_SCOPE);
            }
        }

        for (path, copied_snap) in self.selected_paths.iter().zip(&self.copied_snapshots) {
            let work_read = match self.work_root.read(path, crate::file_state::MAX_CAPTURE_PER_FILE) {
                Ok(Some(r)) => r,
                _ => return Err(INVALID_NATIVE_SCOPE),
            };
            if &work_read != copied_snap {
                return Err(INVALID_NATIVE_SCOPE);
            }
        }

        let mut work_files = BTreeSet::new();
        let mut work_dirs = BTreeSet::new();

        for path in &self.selected_paths {
            work_files.insert(path.clone());
            let parts: Vec<&str> = path.split('/').collect();
            for i in 1..parts.len() {
                work_dirs.insert(parts[..i].join("/"));
            }
        }

        if crate::private_tree::verify(&self.work_root, &work_files, &work_dirs).is_err() {
            return Err(INVALID_NATIVE_SCOPE);
        }

        let mut run_files = BTreeSet::new();
        let mut run_dirs = BTreeSet::new();

        run_dirs.insert("work".to_string());
        for d in &work_dirs {
            run_dirs.insert(format!("work/{}", d));
        }
        for f in &work_files {
            run_files.insert(format!("work/{}", f));
        }

        if crate::private_tree::verify(&self.run_root, &run_files, &run_dirs).is_err() {
            return Err(INVALID_NATIVE_SCOPE);
        }

        Ok(())
    }
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeStagedRunRequest<'root, 'input> {
    pub(crate) journal: &'root crate::native_fs::Root,
    pub(crate) home: &'input std::path::Path,
    pub(crate) context: &'input crate::oci_roles::Context<'input>,
    pub(crate) argv: &'input [&'input str],
    pub(crate) seccomp_digest: &'input str,
    pub(crate) attach_budget: std::time::Duration,
    pub(crate) cancel: &'input std::sync::atomic::AtomicBool,
}

pub(crate) struct NativeStagedRunCapture<'a> {
    stage: NativeStageSnapshot<'a>,
    journal: &'a crate::native_fs::Root,
    stored: Option<crate::oci_vm::StoredSnapshot>,
    connected: Option<crate::oci_vm::ConnectedSnapshot>,
    host: Option<crate::oci_vm::HostSnapshot>,
    boot: Option<Capture>,
    intent: Option<NativeCreationIntent>,
    pending_attempt: Option<NativeCreationAttempt>,
    attempt_record: Option<crate::native_fs::FileSnapshot>,
    task: Option<NativeCreationTaskCapture>,
    error: Option<&'static str>,
}

impl<'a> NativeStagedRunCapture<'a> {
    pub(crate) fn stage(&self) -> &NativeStageSnapshot<'a> {
        &self.stage
    }
    pub(crate) fn boot(&self) -> Option<&Capture> {
        self.boot.as_ref()
    }
    pub(crate) fn intent(&self) -> Option<&NativeCreationIntent> {
        self.intent.as_ref()
    }
    pub(crate) fn attempt_record(&self) -> Option<&crate::native_fs::FileSnapshot> {
        self.attempt_record.as_ref()
    }
    pub(crate) fn task(&self) -> Option<&NativeCreationTaskCapture> {
        self.task.as_ref()
    }
    pub(crate) fn error(&self) -> Option<&'static str> {
        self.error
    }
    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

fn check_staged_run_currentness(
    stage: &NativeStageSnapshot<'_>,
    journal: &crate::native_fs::Root,
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    stored: Option<&crate::oci_vm::StoredSnapshot>,
    connected: Option<&crate::oci_vm::ConnectedSnapshot>,
    host: Option<&crate::oci_vm::HostSnapshot>,
) -> Result<(), &'static str> {
    match stage.verify_current(home, context, argv) {
        Ok(()) => {}
        Err(e) => return Err(e),
    }
    match check_root_meta(journal, context.host_uid, context.host_gid, true) {
        Ok(()) => {}
        Err(e) => return Err(e),
    }
    if let Some(s) = stored {
        match s.verify_current() {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
    }
    if let Some(c) = connected {
        match c.verify_current() {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
    }
    if let Some(h) = host {
        match h.verify_current() {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn is_component_disjoint(a: &Path, b: &Path) -> bool {
    let mut a_comps = a.components();
    let mut b_comps = b.components();
    loop {
        match (a_comps.next(), b_comps.next()) {
            (Some(ca), Some(cb)) => {
                if ca != cb {
                    return true;
                }
            }
            (None, None) => return false,
            (None, Some(_)) => return false,
            (Some(_), None) => return false,
        }
    }
}

pub(crate) fn native_staged_run_collect<'root, 'input>(
    staged: NativeStageSnapshot<'root>,
    request: &NativeStagedRunRequest<'root, 'input>,
) -> NativeStagedRunCapture<'root>{
    let mut outer = NativeStagedRunCapture {
        stage: staged,
        journal: request.journal,
        stored: None,
        connected: None,
        host: None,
        boot: None,
        intent: None,
        pending_attempt: None,
        attempt_record: None,
        task: None,
        error: None,
    };

    match check_context_bounds(request.context) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }
    match check_argv_bounds(request.argv) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }
    match validate_task_bounds(
        request.context.timeout_seconds,
        request.seccomp_digest,
        request.attach_budget,
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }
    match validate_raw_lexical_path(request.home) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }
    match validate_raw_lexical_path(&request.journal.path) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }
    match validate_raw_lexical_path(&outer.stage.source.path) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }
    match validate_raw_lexical_path(&outer.stage.shared.path) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        outer.error = Some(CANCELLED);
        return outer;
    }

    match outer.stage.verify_current(request.home, request.context, request.argv) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    if !is_component_disjoint(&request.journal.path, &outer.stage.source.path)
        || !is_component_disjoint(&request.journal.path, &outer.stage.shared.path)
    {
        outer.error = Some(INVALID_NATIVE_SCOPE);
        return outer;
    }

    if (request.journal.dev == outer.stage.source.dev && request.journal.inode == outer.stage.source.inode)
        || (request.journal.dev == outer.stage.shared.dev && request.journal.inode == outer.stage.shared.inode)
    {
        outer.error = Some(INVALID_NATIVE_SCOPE);
        return outer;
    }

    match check_root_meta(request.journal, request.context.host_uid, request.context.host_gid, true) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let intent_file = format!("intent-{}.json", request.context.nonce);
    match request.journal.read(&intent_file, 65536) {
        Ok(Some(_)) => {
            outer.error = Some(INVALID_NATIVE_SCOPE);
            return outer;
        }
        Ok(None) => {}
        Err(_) => {
            outer.error = Some(INVALID_NATIVE_SCOPE);
            return outer;
        }
    }

    let attempt_file = format!("attempt-{}.json", request.context.nonce);
    match request.journal.read(&attempt_file, 65536) {
        Ok(Some(_)) => {
            outer.error = Some(INVALID_NATIVE_SCOPE);
            return outer;
        }
        Ok(None) => {}
        Err(_) => {
            outer.error = Some(INVALID_NATIVE_SCOPE);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let expected_stored = crate::oci_vm::Expected {
        host_stage: outer.stage.shared.path.to_str().unwrap_or(""),
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
    };
    match crate::oci_vm::read_stored_constraints(request.home, &expected_stored) {
        Ok(val) => {
            outer.stored = Some(val);
        }
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let expected_connected = crate::oci_vm::Expected {
        host_stage: outer.stage.shared.path.to_str().unwrap_or(""),
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
    };
    match crate::oci_vm::read_connected_constraints(request.home, &expected_connected) {
        Ok(val) => {
            outer.connected = Some(val);
        }
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let expected_host = crate::oci_vm::HostExpected {
        host_stage: &outer.stage.shared.path,
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
        host_gid: request.context.host_gid,
    };
    match crate::oci_vm::read_host_constraints(request.home, &expected_host) {
        Ok(val) => {
            outer.host = Some(val);
        }
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    match guest_probe(request.home, GuestRole::BootId, request.cancel) {
        Ok(val) => {
            outer.boot = Some(val);
        }
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    if let Some(ref b) = outer.boot {
        match check_capture_bounds(b) {
            Ok(()) => {}
            Err(e) => {
                outer.error = Some(e);
                return outer;
            }
        }
        match check_capture_metadata(b) {
            Ok(()) => {}
            Err(e) => {
                outer.error = Some(e);
                return outer;
            }
        }
        match check_boot_uuid(&b.stdout) {
            Ok(()) => {}
            Err(e) => {
                outer.error = Some(e);
                return outer;
            }
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let boot_ref = match outer.boot.as_ref() {
        Some(b) => b,
        None => {
            outer.error = Some(INVALID_NATIVE_ATTACH);
            return outer;
        }
    };

    match native_creation_intent_write(
        request.journal,
        outer.stage.source,
        request.home,
        request.context,
        request.argv,
        boot_ref,
    ) {
        Ok(val) => {
            outer.intent = Some(val);
        }
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let intent_ref = match outer.intent.as_ref() {
        Some(i) => i,
        None => {
            outer.error = Some(INVALID_NATIVE_ATTACH);
            return outer;
        }
    };

    match native_creation_attempt_claim(
        request.journal,
        outer.stage.source,
        request.home,
        request.context,
        request.argv,
        boot_ref,
        intent_ref,
        request.cancel,
    ) {
        Ok(val) => {
            outer.pending_attempt = Some(val);
        }
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let attempt_filename = match outer.pending_attempt.as_ref() {
        Some(a) => a.filename.clone(),
        None => {
            outer.error = Some(INVALID_NATIVE_ATTACH);
            return outer;
        }
    };

    match request.journal.read(&attempt_filename, 65536) {
        Ok(Some(val)) => {
            outer.attempt_record = Some(val);
        }
        Ok(None) => {
            outer.error = Some(INVALID_NATIVE_SCOPE);
            return outer;
        }
        Err(_) => {
            outer.error = Some(INVALID_NATIVE_SCOPE);
            return outer;
        }
    }

    match (&outer.pending_attempt, &outer.attempt_record) {
        (Some(att), Some(rec)) => {
            if att.record != *rec {
                outer.error = Some(INVALID_NATIVE_SCOPE);
                return outer;
            }
        }
        _ => {
            outer.error = Some(INVALID_NATIVE_SCOPE);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    let stored_ref = match outer.stored.as_ref() {
        Some(s) => s,
        None => {
            outer.error = Some(INVALID_NATIVE_ATTACH);
            return outer;
        }
    };
    let connected_ref = match outer.connected.as_ref() {
        Some(c) => c,
        None => {
            outer.error = Some(INVALID_NATIVE_ATTACH);
            return outer;
        }
    };
    let host_ref = match outer.host.as_ref() {
        Some(h) => h,
        None => {
            outer.error = Some(INVALID_NATIVE_ATTACH);
            return outer;
        }
    };

    let creation_req = NativeCreationRequest {
        journal: request.journal,
        source: outer.stage.source,
        home: request.home,
        context: request.context,
        argv: request.argv,
        boot: boot_ref,
        intent: intent_ref,
        stored: stored_ref,
        connected: connected_ref,
        host: host_ref,
        cancel: request.cancel,
    };

    let taken_attempt = match outer.pending_attempt.take() {
        Some(a) => a,
        None => {
            outer.error = Some(INVALID_NATIVE_ATTACH);
            return outer;
        }
    };

    match native_creation_task_collect(
        &creation_req,
        taken_attempt,
        request.seccomp_digest,
        request.attach_budget,
    ) {
        Ok(val) => {
            outer.task = Some(val);
        }
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    match check_staged_run_currentness(
        &outer.stage,
        request.journal,
        request.home,
        request.context,
        request.argv,
        outer.stored.as_ref(),
        outer.connected.as_ref(),
        outer.host.as_ref(),
    ) {
        Ok(()) => {}
        Err(e) => {
            outer.error = Some(e);
            return outer;
        }
    }

    if let Some(ref t) = outer.task {
        if let Some(e) = t.creation.error {
            outer.error = Some(e);
            return outer;
        }
        if let Some(e) = t.scope_error {
            outer.error = Some(e);
            return outer;
        }
        if let Some(e) = t.task_error {
            outer.error = Some(e);
            return outer;
        }
        if let Some(e) = t.safety_cleanup_error {
            outer.error = Some(e);
            return outer;
        }
    }

    outer
}

// Sky by NEXCORE · Created by Teo; Copyright (c) 2026 Teo; SPDX-License-Identifier: MPL-2.0

pub(crate) fn native_command_capture_to_receipt(
    capture: &Capture,
    attach_budget: std::time::Duration,
) -> Result<crate::command::CommandReceipt, &'static str> {
    // Before ANY allocation or output conversion, admit:
    // 1. integer attach_budget in 35..=3595 seconds, no subsecond part
    let budget_secs = attach_budget.as_secs();
    if attach_budget.subsec_nanos() != 0 || budget_secs < 35 || budget_secs > 3595 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    // 2. each stdout/stderr <= 65536 bytes
    if capture.stdout.len() > 65536 || capture.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    // 3. finite wall_seconds >= 0 and <= attach_budget.as_secs_f64() + 1.0
    if !capture.wall_seconds.is_finite()
        || capture.wall_seconds < 0.0
        || capture.wall_seconds > attach_budget.as_secs_f64() + 1.0
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    // 4. actual child_reaped and pipes_closed true; unreaped_child None; signals_after_reap=0; signals_before_reap <=1; scope_cleanup_verified false
    if !capture.child_reaped
        || !capture.pipes_closed
        || capture.unreaped_child.is_some()
        || capture.signals_after_reap != 0
        || capture.signals_before_reap > 1
        || capture.scope_cleanup_verified
    {
        return Err(INVALID_NATIVE_SCOPE);
    }

    // Status mapping and status-specific admission:
    // Invalid ownership checks apply even to Cancelled.
    let (timed_out, mut output_truncated) = match capture.status {
        CaptureStatus::Completed => {
            if !capture.output_complete || capture.signals_before_reap != 0 {
                return Err(INVALID_NATIVE_SCOPE);
            }
            (false, false)
        }
        CaptureStatus::TimedOut => {
            if capture.output_complete {
                return Err(INVALID_NATIVE_SCOPE);
            }
            (true, false)
        }
        CaptureStatus::OutputLimit => {
            if capture.output_complete || (capture.stdout.len() != 65536 && capture.stderr.len() != 65536) {
                return Err(INVALID_NATIVE_SCOPE);
            }
            (false, true)
        }
        CaptureStatus::Cancelled => {
            return Err(CANCELLED);
        }
        CaptureStatus::IoError | CaptureStatus::Uncertain => {
            return Err(INVALID_NATIVE_SCOPE);
        }
    };

    // After all admission, convert each output independently using String::from_utf8_lossy
    // and truncate to 12000 Unicode scalar characters via chars().take(12000).collect only when >12000;
    // never slice UTF8 byte offsets.
    let (stdout_str, stdout_truncated) = process_output(&capture.stdout);
    let (stderr_str, stderr_truncated) = process_output(&capture.stderr);

    if stdout_truncated || stderr_truncated {
        output_truncated = true;
    }

    Ok(crate::command::CommandReceipt {
        exit_code: capture.exit_code,
        timed_out,
        wall_seconds: capture.wall_seconds,
        stdout: stdout_str,
        stderr: stderr_str,
        output_truncated,
    })
}

fn process_output(raw: &[u8]) -> (String, bool) {
    let lossy = String::from_utf8_lossy(raw);
    let char_count = lossy.chars().count();
    if char_count > 12000 {
        let truncated: String = lossy.chars().take(12000).collect();
        (truncated, true)
    } else {
        (lossy.into_owned(), false)
    }
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

fn hex64(s: &str) -> bool {
    if s.len() != 64 { return false; }
    for &b in s.as_bytes() {
        if !(b.is_ascii_digit() || (b >= b'a' && b <= b'f')) { return false; }
    }
    true
}

fn boot_uuid(out: &[u8]) -> Result<&[u8], &'static str> {
    check_boot_uuid(out)?;
    if out.len() == 37 { Ok(&out[..36]) } else if out.len() == 36 { Ok(out) } else { Err(INVALID_NATIVE_ATTACH) }
}

fn chk_obs(c: &Capture) -> Result<(), &'static str> {
    check_capture_bounds(c)?;
    if !c.wall_seconds.is_finite() || c.wall_seconds < 0.0 || c.wall_seconds > 3600.0 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if c.unreaped_child.is_some() || !c.child_reaped || !c.pipes_closed || c.signals_after_reap != 0 || c.scope_cleanup_verified {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if c.status == CaptureStatus::IoError || c.status == CaptureStatus::Uncertain || c.status == CaptureStatus::Cancelled {
        return Err(INVALID_NATIVE_SCOPE);
    }
    Ok(())
}

fn chk_fs_rec(n: &str, jp: &std::path::Path, sp: &std::path::Path, bu: &str, r: &crate::native_fs::FileSnapshot) -> Result<(), &'static str> {
    if n.is_empty() || n.len() > 256 { return Err(NATIVE_ATTACH_BOUNDS); }
    let j = jp.as_os_str().as_encoded_bytes();
    if j.is_empty() || j.len() > 4096 { return Err(NATIVE_ATTACH_BOUNDS); }
    let s = sp.as_os_str().as_encoded_bytes();
    if s.is_empty() || s.len() > 4096 { return Err(NATIVE_ATTACH_BOUNDS); }
    if bu.len() != 36 || r.bytes.is_empty() || r.bytes.len() > 65536 || r.sha256.len() != 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    Ok(())
}

pub(crate) fn native_command_receipt_from_capture(
    capture: &NativeStagedRunCapture<'_>,
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    seccomp_digest: &str,
    attach_budget: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<crate::command::CommandReceipt, &'static str> {
    if cancel.load(std::sync::atomic::Ordering::Acquire) { return Err(CANCELLED); }

    check_context_bounds(context)?;
    check_argv_bounds(argv)?;
    validate_task_bounds(context.timeout_seconds, seccomp_digest, attach_budget)?;

    let home_enc = home.as_os_str().as_encoded_bytes();
    if home_enc.is_empty() || home_enc.len() > 4096 { return Err(NATIVE_ATTACH_BOUNDS); }
    if !valid_home(home) { return Err(INVALID_NATIVE_SCOPE); }

    if capture.error.is_some() || capture.pending_attempt.is_some() { return Err(INVALID_NATIVE_SCOPE); }

    let stored = match capture.stored.as_ref() { Some(s) => s, None => return Err(INVALID_NATIVE_SCOPE) };
    let connected = match capture.connected.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };
    let host = match capture.host.as_ref() { Some(h) => h, None => return Err(INVALID_NATIVE_SCOPE) };
    let boot_bs = match capture.boot.as_ref() { Some(b) => b, None => return Err(INVALID_NATIVE_SCOPE) };
    let intent = match capture.intent.as_ref() { Some(i) => i, None => return Err(INVALID_NATIVE_SCOPE) };
    let attempt_record = match capture.attempt_record.as_ref() { Some(r) => r, None => return Err(INVALID_NATIVE_SCOPE) };
    let outer = match capture.task.as_ref() { Some(t) => t, None => return Err(INVALID_NATIVE_SCOPE) };

    if outer.creation.error.is_some() || outer.scope_error.is_some() || outer.task_error.is_some()
        || outer.safety_cleanup_error.is_some() || outer.recovered_scope.is_some() || outer.safety_cleanup.is_some() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let task = match outer.task.as_ref() { Some(t) => t, None => return Err(INVALID_NATIVE_SCOPE) };
    if task.initialization_error.is_some() || task.attach_error.is_some() || task.cleanup_error.is_some() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let init = match task.initialization.as_ref() { Some(i) => i, None => return Err(INVALID_NATIVE_SCOPE) };
    let owned_att = match task.attach.as_ref() { Some(a) => a, None => return Err(INVALID_NATIVE_SCOPE) };
    let cleanup = match task.cleanup.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };

    if !init.ready || init.error.is_some() { return Err(INVALID_NATIVE_SCOPE); }
    let init_host = match init.fresh_host.as_ref() { Some(h) => h, None => return Err(INVALID_NATIVE_SCOPE) };
    let init_spec = match init.spec.as_ref() { Some(s) => s, None => return Err(INVALID_NATIVE_SCOPE) };
    let init_snap = match init.initialized.as_ref() { Some(i) => i, None => return Err(INVALID_NATIVE_SCOPE) };
    let init_cap = match init.init_capture.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };
    let init_img = match init.image_capture.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };
    let init_init = match init.initialized_capture.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };
    let init_spec_cap = match init.spec_capture.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };
    let init_boot_cap = match init.boot_capture.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };

    let att = &owned_att.attach;
    if att.barrier_error.is_some() || att.gate.barrier_calls != 1 || att.gate.gate_write_attempts != 1 || !att.gate.gate_released {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let att_run = match att.running.as_ref() { Some(r) => r, None => return Err(INVALID_NATIVE_SCOPE) };
    let att_spec = match att.spec_capture.as_ref() { Some(s) => s, None => return Err(INVALID_NATIVE_SCOPE) };
    let att_boot = match att.boot_capture.as_ref() { Some(b) => b, None => return Err(INVALID_NATIVE_SCOPE) };
    let sc_run = match owned_att.scope.as_ref() { Some(s) => s, None => return Err(INVALID_NATIVE_SCOPE) };
    let insp0 = match att.inspections[0].as_ref() { Some(i) => i, None => return Err(INVALID_NATIVE_SCOPE) };

    if !cleanup.cleanup_verified || cleanup.error.is_some() { return Err(INVALID_NATIVE_SCOPE); }
    let cl_host = match cleanup.fresh_host.as_ref() { Some(h) => h, None => return Err(INVALID_NATIVE_SCOPE) };
    let cl_bb = match cleanup.boot_before.as_ref() { Some(b) => b, None => return Err(INVALID_NATIVE_SCOPE) };
    let cl_rm = match cleanup.remove.as_ref() { Some(r) => r, None => return Err(INVALID_NATIVE_SCOPE) };
    let cl_ex = match cleanup.exists.as_ref() { Some(e) => e, None => return Err(INVALID_NATIVE_SCOPE) };
    let cl_cg = match cleanup.cgroup_absent.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };
    let cl_ba = match cleanup.boot_after.as_ref() { Some(b) => b, None => return Err(INVALID_NATIVE_SCOPE) };

    let cr = &outer.creation;
    let cr_boot = match cr.boot_capture.as_ref() { Some(b) => b, None => return Err(INVALID_NATIVE_SCOPE) };
    let cr_cap = match cr.create_capture.as_ref() { Some(c) => c, None => return Err(INVALID_NATIVE_SCOPE) };
    let sc_cr = match cr.scope.as_ref() { Some(s) => s, None => return Err(INVALID_NATIVE_SCOPE) };

    for c in [boot_bs, cr_boot, cr_cap, init_cap, init_img, init_init, init_spec_cap, init_boot_cap, &att.gate.capture, att_spec, att_boot, cl_bb, cl_ba, insp0, cl_rm, cl_ex, cl_cg] {
        chk_obs(c)?;
    }
    for insp in att.inspections[1..].iter().flatten() { chk_obs(insp)?; }

    chk_fs_rec(&intent.filename, &intent.journal_path, &intent.source_path, &intent.boot_uuid, &intent.record)?;
    let ca = &cr.attempt;
    chk_fs_rec(&ca.filename, &ca.journal_path, &ca.source_path, &ca.boot_uuid, &ca.record)?;
    if ca.intent_sha256.len() != 64 { return Err(NATIVE_ATTACH_BOUNDS); }
    if attempt_record.bytes.is_empty() || attempt_record.bytes.len() > 65536 || attempt_record.sha256.len() != 64 || attempt_record != &ca.record {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let bnd_sc = |cid: &str, nc: &str, cg: &str, bu: &str| -> Result<(), &'static str> {
        if cid.len() != 64 || nc.len() != 32 || cg.is_empty() || cg.len() > 256 || bu.len() != 36 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        Ok(())
    };
    bnd_sc(&sc_cr.cid, &sc_cr.nonce, &sc_cr.cgroup_path, &sc_cr.boot_uuid)?;
    bnd_sc(&sc_run.cid, &sc_run.nonce, &sc_run.cgroup_path, &sc_run.boot_uuid)?;

    let stg = &capture.stage;
    let n_p = stg.selected_paths.len();
    if !(1..=1023).contains(&n_p) || stg.original_snapshots.len() != n_p || stg.copied_snapshots.len() != n_p || !hex64(&stg.content_digest) {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let mut sum_o: usize = 0;
    let mut sum_c: usize = 0;
    let mut prev_p: Option<&str> = None;
    for i in 0..n_p {
        let p = &stg.selected_paths[i];
        if p.is_empty() || p.len() > 1024 { return Err(NATIVE_ATTACH_BOUNDS); }
        if let Some(pr) = prev_p { if !(pr < p.as_str()) { return Err(NATIVE_ATTACH_BOUNDS); } }
        prev_p = Some(p.as_str());

        let og = &stg.original_snapshots[i];
        let cp = &stg.copied_snapshots[i];
        if og.bytes.len() > 4194304 || cp.bytes.len() > 4194304 || og.mode > 0o777 { return Err(NATIVE_ATTACH_BOUNDS); }
        sum_o = sum_o.checked_add(og.bytes.len()).ok_or(NATIVE_ATTACH_BOUNDS)?;
        sum_c = sum_c.checked_add(cp.bytes.len()).ok_or(NATIVE_ATTACH_BOUNDS)?;
    }
    if sum_o > 16777216 || sum_c > 16777216 { return Err(NATIVE_ATTACH_BOUNDS); }

    let mut buf = Vec::new();
    buf.extend_from_slice(b"SKY_SELECTED_STAGE_V1");
    for i in 0..n_p {
        let pb = stg.selected_paths[i].as_bytes();
        buf.extend_from_slice(&(pb.len() as u64).to_le_bytes());
        buf.extend_from_slice(pb);
        let og = &stg.original_snapshots[i];
        buf.extend_from_slice(&(og.bytes.len() as u64).to_le_bytes());
        buf.extend_from_slice(&og.bytes);
        buf.extend_from_slice(&(og.mode).to_le_bytes());
    }
    if crate::sha256::hex(&buf) != stg.content_digest { return Err(INVALID_NATIVE_SCOPE); }

    check_staged_run_currentness(stg, capture.journal, home, context, argv, Some(stored), Some(connected), Some(host))?;
    cr.fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    task.fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    init_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    att.fresh_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;
    cl_host.verify_current().map_err(|_| STALE_NATIVE_ATTACH)?;

    native_creation_attempt_verify(capture.journal, stg.source, home, context, argv, boot_bs, intent, &cr.attempt, cancel)?;

    let req_cr = NativeCreatedScopeRequest {
        home, context, argv, create_capture: cr_cap, boot_capture: cr_boot, stored, connected, host,
    };
    let reb_cr = native_created_scope_bind(&req_cr, &cr.fresh_host)?;
    if reb_cr.cid != sc_cr.cid || reb_cr.nonce != sc_cr.nonce || reb_cr.cgroup_path != sc_cr.cgroup_path
        || reb_cr.boot_uuid != sc_cr.boot_uuid || reb_cr.boundary_digest != sc_cr.boundary_digest || reb_cr.create_digest != sc_cr.create_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let b_uuid = boot_uuid(&boot_bs.stdout)?;
    if sc_cr.boot_uuid.as_bytes() != b_uuid { return Err(INVALID_NATIVE_SCOPE); }

    let init_exp = crate::oci_vm::OciInitExpected {
        cid: &reb_cr.cid, nonce: context.nonce, contract_digest: context.contract_digest,
        revision: context.revision, check_id: context.check_id, image: context.image,
        platform_digest: context.platform_digest, timeout_seconds: context.timeout_seconds, argv,
    };
    let spec_exp = crate::oci_vm::OciSpecExpected { cid: &reb_cr.cid, nonce: context.nonce, seccomp_digest, argv };

    let reb_spec = crate::oci_vm::validate_oci_spec(init_spec_cap, &spec_exp)?;
    if !reb_spec.same_boundary(init_spec) { return Err(INVALID_NATIVE_SCOPE); }

    let reb_init = crate::oci_vm::validate_initialized_container_with_budget(init_img, init_init, &reb_spec, &init_exp)?;
    if !reb_init.same_boundary(init_snap) { return Err(INVALID_NATIVE_SCOPE); }

    for c in [init_cap, init_img, init_init, init_spec_cap, init_boot_cap, insp0, att_spec, att_boot, cl_bb] {
        check_capture_metadata(c)?;
    }
    for insp in att.inspections[1..].iter().flatten() { check_capture_metadata(insp)?; }

    let init_out_len = reb_cr.cid.len() + 1;
    if init_cap.stdout.len() != init_out_len || !init_cap.stdout.starts_with(reb_cr.cid.as_bytes()) || init_cap.stdout[init_out_len - 1] != b'\n' {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let att_req = NativeAttachRequest {
        home, context, initialized_expected: &init_exp, spec_expected: &spec_exp,
        cid: &reb_cr.cid, argv, collector_timeout: attach_budget,
        image_capture: init_img, initialized_capture: init_init,
        original_spec_capture: init_spec_cap, original_boot_capture: init_boot_cap,
        initialized: init_snap, original_spec: init_spec, stored, connected, host, cancel,
    };

    let chosen_idx = att
        .inspections
        .iter()
        .rposition(|opt| opt.is_some())
        .ok_or(INVALID_NATIVE_SCOPE)?;
    for prev_opt in &att.inspections[..chosen_idx] {
        let prev_cap = prev_opt.as_ref().ok_or(INVALID_NATIVE_SCOPE)?;
        let intermediate_init = crate::oci_vm::validate_initialized_container_with_budget(
            init_img,
            prev_cap,
            &reb_spec,
            &init_exp,
        )?;
        if !intermediate_init.same_boundary(init_snap) {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }
    let chosen = att.inspections[chosen_idx].as_ref().ok_or(INVALID_NATIVE_SCOPE)?;
    let reb_run = native_attach_barrier_validate_with_budget(&att_req, &att.fresh_host, chosen, att_spec, att_boot)?;
    if !reb_run.same_boundary(att_run) { return Err(INVALID_NATIVE_SCOPE); }

    let reb_sc = native_scope_bind(&att_req, &att.fresh_host, chosen, att_spec, att_boot)?;
    if reb_sc.cid != sc_run.cid || reb_sc.nonce != sc_run.nonce || reb_sc.cgroup_path != sc_run.cgroup_path
        || reb_sc.boot_uuid != sc_run.boot_uuid || reb_sc.image_digest != sc_run.image_digest
        || reb_sc.initialized_digest != sc_run.initialized_digest || reb_sc.spec_digest != sc_run.spec_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if reb_cr.cid != reb_sc.cid || reb_cr.nonce != reb_sc.nonce || reb_cr.cgroup_path != reb_sc.cgroup_path || reb_cr.boot_uuid != reb_sc.boot_uuid {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if boot_uuid(&cl_bb.stdout)? != b_uuid || boot_uuid(&init_boot_cap.stdout)? != b_uuid
        || boot_uuid(&att_boot.stdout)? != b_uuid || boot_uuid(&cl_ba.stdout)? != b_uuid {
        return Err(INVALID_NATIVE_SCOPE);
    }

    native_created_scope_cleanup_validate(&reb_cr, cl_rm, cl_ex, cl_cg, cl_ba)?;
    native_scope_cleanup_validate(&reb_sc, cl_rm, cl_ex, cl_cg, cl_ba)?;

    check_staged_run_currentness(stg, capture.journal, home, context, argv, Some(stored), Some(connected), Some(host))?;
    native_creation_attempt_verify(capture.journal, stg.source, home, context, argv, boot_bs, intent, &cr.attempt, cancel)?;

    let receipt = native_command_capture_to_receipt(&att.gate.capture, attach_budget)?;

    check_staged_run_currentness(stg, capture.journal, home, context, argv, Some(stored), Some(connected), Some(host))?;
    native_creation_attempt_verify(capture.journal, stg.source, home, context, argv, boot_bs, intent, &cr.attempt, cancel)?;

    if cancel.load(std::sync::atomic::Ordering::Acquire) { return Err(CANCELLED); }

    Ok(receipt)
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativePendingChildSettlement {
    child_pid: u32,
    child_reaped: bool,
    exit_code: Option<i32>,
    signals_before_reap: u32,
    signals_after_reap: u32,
    error: Option<&'static str>,
    execution_authority: bool,
}

impl NativePendingChildSettlement {
    pub(crate) fn child_pid(&self) -> u32 {
        self.child_pid
    }

    pub(crate) fn child_reaped(&self) -> bool {
        self.child_reaped
    }

    pub(crate) fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    pub(crate) fn signals_before_reap(&self) -> u32 {
        self.signals_before_reap
    }

    pub(crate) fn signals_after_reap(&self) -> u32 {
        0
    }

    pub(crate) fn error(&self) -> Option<&'static str> {
        self.error
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) fn native_pending_child_settle(
    capture: &mut Capture,
    budget: std::time::Duration,
) -> Result<NativePendingChildSettlement, &'static str> {
    const NATIVE_ATTACH_BOUNDS: &str = "NATIVE_ATTACH_BOUNDS";
    const INVALID_NATIVE_SCOPE: &str = "INVALID_NATIVE_SCOPE";
    const CHILD_WAIT_IO: &str = "CHILD_WAIT_IO";
    const CHILD_SIGNAL_IO: &str = "CHILD_SIGNAL_IO";
    const CHILD_SETTLEMENT_PENDING: &str = "CHILD_SETTLEMENT_PENDING";

    let subsec = budget.subsec_nanos();
    let secs = budget.as_secs();
    if subsec != 0 || secs < 1 || secs > 10 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if capture.stdout.len() > 65536 || capture.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if !capture.wall_seconds.is_finite() || capture.wall_seconds < 0.0 || capture.wall_seconds > 3600.0 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if capture.child_reaped || capture.signals_after_reap != 0 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let child = match capture.unreaped_child.as_mut() {
        Some(c) => c,
        None => return Err(INVALID_NATIVE_SCOPE),
    };

    let started = std::time::Instant::now();
    let child_pid = child.id();

    let mut record = NativePendingChildSettlement {
        child_pid,
        child_reaped: false,
        exit_code: None,
        signals_before_reap: 0,
        signals_after_reap: 0,
        error: None,
        execution_authority: false,
    };

    match child.try_wait() {
        Ok(Some(status)) => {
            record.child_reaped = true;
            record.exit_code = status.code();
            return Ok(record);
        }
        Ok(None) => {}
        Err(_) => {
            record.error = Some(CHILD_WAIT_IO);
            return Ok(record);
        }
    }

    match child.kill() {
        Ok(()) => {
            record.signals_before_reap = 1;
        }
        Err(_) => {
            record.error = Some(CHILD_SIGNAL_IO);
            return Ok(record);
        }
    }

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                record.child_reaped = true;
                record.exit_code = status.code();
                return Ok(record);
            }
            Ok(None) => {}
            Err(_) => {
                record.error = Some(CHILD_WAIT_IO);
                return Ok(record);
            }
        }

        let elapsed = started.elapsed();
        if elapsed >= budget {
            record.error = Some(CHILD_SETTLEMENT_PENDING);
            return Ok(record);
        }

        let remaining = budget - elapsed;
        let sleep_duration = if remaining < std::time::Duration::from_millis(20) {
            remaining
        } else {
            std::time::Duration::from_millis(20)
        };
        std::thread::sleep(sleep_duration);
    }
}

// Sky by NEXCORE · Created by Teo / Copyright (c) 2026 Teo / SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeManagedCommand<'root> {
    capture: NativeStagedRunCapture<'root>,
    receipt: Option<crate::command::CommandReceipt>,
    error: Option<&'static str>,
    quarantined: bool,
    local_attempted: [bool; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
    local_settlements: [Option<NativePendingChildSettlement>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
    local_errors: [Option<&'static str>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
}

impl<'root> NativeManagedCommand<'root> {
    pub(crate) fn capture(&self) -> &NativeStagedRunCapture<'root> {
        &self.capture
    }

    pub(crate) fn receipt(&self) -> Option<&crate::command::CommandReceipt> {
        self.receipt.as_ref()
    }

    pub(crate) fn error(&self) -> Option<&'static str> {
        self.error
    }

    pub(crate) fn is_quarantined(&self) -> bool {
        self.quarantined
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }

    pub(crate) fn local_attempted(&self) -> &[bool; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] {
        &self.local_attempted
    }

    pub(crate) fn local_settlements(&self) -> &[Option<NativePendingChildSettlement>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] {
        &self.local_settlements
    }

    pub(crate) fn local_errors(&self) -> &[Option<&'static str>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] {
        &self.local_errors
    }

    pub(crate) fn settle_local_children(
        &mut self,
        total_budget: std::time::Duration,
    ) -> Result<(), &'static str> {
        const NATIVE_ATTACH_BOUNDS: &str = "NATIVE_ATTACH_BOUNDS";
        const INVALID_NATIVE_SCOPE: &str = "INVALID_NATIVE_SCOPE";
        const CHILD_SETTLEMENT_PENDING: &str = "CHILD_SETTLEMENT_PENDING";

        let subsec = total_budget.subsec_nanos();
        let total_secs = total_budget.as_secs();
        if subsec != 0 || total_secs < 1 || total_secs > 10 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        let start = std::time::Instant::now();

        // Enumerate slots and check bounds before any child effects or observations.
        // Fixed slot ordering 0..36:
        // 0: bootstrap.boot (capture.boot)
        // 1: creation.boot_capture
        // 2: creation.create_capture
        // 3..7: initialization init_capture, image_capture, initialized_capture, spec_capture, boot_capture
        // 8: attach.gate.capture
        // 9..24: inspections[0..16]
        // 25: attach.spec_capture
        // 26: attach.boot_capture
        // 27..31: task.cleanup boot_before, remove, exists, cgroup_absent, boot_after
        // 32..36: creation_task.safety_cleanup same five

        // Phase 1: validate bounds and scope validity for all present slots.
        // We write helper closure or iterative inspection on mutable borrows of capture slots.
        // Let's implement slot references inspection.
        let mut any_pending_child = false;

        // We can inspect all present slots in order.
        let (task_opt, boot_opt) = (&mut self.capture.task, &mut self.capture.boot);

        // Helper macro or loop? In pure Rust without macros, we can inspect each one directly.
        // Let's gather mutable references to captures in fixed order.
        // Notice we need safe mutable borrowing without multiple borrows.
        // With standard pattern matching:
        let mut slots: [Option<&mut Capture>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] = std::array::from_fn(|_| None);

        slots[0] = boot_opt.as_mut();

        if let Some(task) = task_opt.as_mut() {
            slots[1] = task.creation.boot_capture.as_mut();
            slots[2] = task.creation.create_capture.as_mut();

            if let Some(created_task) = task.task.as_mut() {
                if let Some(init) = created_task.initialization.as_mut() {
                    slots[3] = init.init_capture.as_mut();
                    slots[4] = init.image_capture.as_mut();
                    slots[5] = init.initialized_capture.as_mut();
                    slots[6] = init.spec_capture.as_mut();
                    slots[7] = init.boot_capture.as_mut();
                }

                if let Some(owned_attach) = created_task.attach.as_mut() {
                    let attach = &mut owned_attach.attach;
                    slots[8] = Some(&mut attach.gate.capture);
                    for (idx, inspection) in attach.inspections.iter_mut().enumerate() {
                        slots[9 + idx] = inspection.as_mut();
                    }
                    slots[25] = attach.spec_capture.as_mut();
                    slots[26] = attach.boot_capture.as_mut();
                }

                if let Some(cleanup) = created_task.cleanup.as_mut() {
                    slots[27] = cleanup.boot_before.as_mut();
                    slots[28] = cleanup.remove.as_mut();
                    slots[29] = cleanup.exists.as_mut();
                    slots[30] = cleanup.cgroup_absent.as_mut();
                    slots[31] = cleanup.boot_after.as_mut();
                }
            }

            if let Some(safety) = task.safety_cleanup.as_mut() {
                slots[32] = safety.boot_before.as_mut();
                slots[33] = safety.remove.as_mut();
                slots[34] = safety.exists.as_mut();
                slots[35] = safety.cgroup_absent.as_mut();
                slots[36] = safety.boot_after.as_mut();
            }
        }

        // Validate all present slots
        for idx in 0..NATIVE_OBSERVATION_SETTLEMENT_SLOTS {
            if let Some(cap) = slots[idx].as_ref() {
                if cap.stdout.len() > 65536 || cap.stderr.len() > 65536 {
                    return Err(NATIVE_ATTACH_BOUNDS);
                }
                if !cap.wall_seconds.is_finite() || cap.wall_seconds < 0.0 || cap.wall_seconds > 3600.0 {
                    return Err(NATIVE_ATTACH_BOUNDS);
                }
                if cap.unreaped_child.is_some() {
                    if cap.child_reaped || cap.signals_after_reap != 0 {
                        return Err(INVALID_NATIVE_SCOPE);
                    }
                    any_pending_child = true;
                }
            }
        }

        // "For any original pending Child Some, BEFORE any child effect make quarantine true, clear cached receipt, and if original error None set INVALID_NATIVE_SCOPE."
        if any_pending_child {
            self.quarantined = true;
            self.receipt = None;
            if self.error.is_none() {
                self.error = Some(INVALID_NATIVE_SCOPE);
            }
        }

        // Process each slot
        for idx in 0..NATIVE_OBSERVATION_SETTLEMENT_SLOTS {
            let cap = match slots[idx].take() {
                Some(c) => c,
                None => continue,
            };

            // Existing slots with Child None do not get a fake local settlement or attempted marker
            if cap.unreaped_child.is_none() {
                continue;
            }

            // Repeated teardown of already-attempted slots never signals/waits/replaces saved results; inspect nothing beyond admission metadata.
            if self.local_attempted[idx] {
                continue;
            }

            let elapsed = start.elapsed();
            if elapsed >= total_budget {
                self.local_errors[idx] = Some(CHILD_SETTLEMENT_PENDING);
                return Ok(());
            }

            let remaining_duration = total_budget - elapsed;
            let remaining_secs = remaining_duration.as_secs();

            if remaining_secs < 1 {
                self.local_errors[idx] = Some(CHILD_SETTLEMENT_PENDING);
                return Ok(());
            }

            let budget_secs = if remaining_secs >= 2 { 2 } else { 1 };
            let step_budget = std::time::Duration::from_secs(budget_secs);

            // For each new invocation clear its earlier deferred local_errors then save exact result.
            self.local_errors[idx] = None;
            self.local_attempted[idx] = true;

            match native_pending_child_settle(cap, step_budget) {
                Ok(settlement) => {
                    self.local_settlements[idx] = Some(settlement);
                }
                Err(err) => {
                    self.local_errors[idx] = Some(err);
                }
            }
        }

        Ok(())
    }
}

pub(crate) fn native_managed_command_from_capture<'root>(
    capture: NativeStagedRunCapture<'root>,
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
    seccomp_digest: &str,
    attach_budget: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> NativeManagedCommand<'root> {
    let mut command = NativeManagedCommand {
        capture,
        receipt: None,
        error: None,
        quarantined: true,
        local_attempted: [false; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
        local_settlements: std::array::from_fn(|_| None),
        local_errors: [None; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
    };

    match native_command_receipt_from_capture(
        &command.capture,
        home,
        context,
        argv,
        seccomp_digest,
        attach_budget,
        cancel,
    ) {
        Ok(receipt) => {
            command.receipt = Some(receipt);
            command.quarantined = false;
        }
        Err(err) => {
            command.error = Some(err);
            command.quarantined = true;
        }
    }

    command
}

// Sky by NEXCORE · Created by Teo / Copyright (c) 2026 Teo / SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCommandEntry<'root> {
    nonce: String,
    command: Option<NativeManagedCommand<'root>>,
    error: Option<&'static str>,
}

impl<'root> NativeCommandEntry<'root> {
    pub(crate) fn nonce(&self) -> &str {
        &self.nonce
    }

    pub(crate) fn command(&self) -> Option<&NativeManagedCommand<'root>> {
        self.command.as_ref()
    }

    pub(crate) fn error(&self) -> Option<&'static str> {
        self.error
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) struct NativeCommandSupervisor<'root> {
    source: &'root crate::native_fs::Root,
    shared: &'root crate::native_fs::Root,
    journal: &'root crate::native_fs::Root,
    home: std::path::PathBuf,
    entries: Vec<NativeCommandEntry<'root>>,
    capacity: usize,
    quarantined: bool,
}

impl<'root> NativeCommandSupervisor<'root> {
    pub(crate) fn open(
        source: &'root crate::native_fs::Root,
        shared: &'root crate::native_fs::Root,
        journal: &'root crate::native_fs::Root,
        home: &std::path::Path,
        capacity: usize,
    ) -> Result<Self, &'static str> {
        if capacity != 0 && (capacity < 1 || capacity > 64) {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        validate_raw_lexical_path(home)?;
        if !valid_home(home) {
            return Err(INVALID_NATIVE_SCOPE);
        }

        validate_raw_lexical_path(&source.path)?;
        validate_raw_lexical_path(&shared.path)?;
        validate_raw_lexical_path(&journal.path)?;

        if source.verify_visible_root().is_err()
            || shared.verify_visible_root().is_err()
            || journal.verify_visible_root().is_err()
        {
            return Err(INVALID_NATIVE_SCOPE);
        }

        if !is_component_disjoint(&source.path, &shared.path)
            || !is_component_disjoint(&source.path, &journal.path)
            || !is_component_disjoint(&shared.path, &journal.path)
        {
            return Err(INVALID_NATIVE_SCOPE);
        }

        if (source.dev == shared.dev && source.inode == shared.inode)
            || (source.dev == journal.dev && source.inode == journal.inode)
            || (shared.dev == journal.dev && shared.inode == journal.inode)
        {
            return Err(INVALID_NATIVE_SCOPE);
        }

        let mut entries = Vec::new();
        if entries.try_reserve_exact(capacity).is_err() {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        Ok(NativeCommandSupervisor {
            source,
            shared,
            journal,
            home: home.to_path_buf(),
            entries,
            capacity,
            quarantined: false,
        })
    }

    pub(crate) fn entries(&self) -> &[NativeCommandEntry<'root>] {
        &self.entries
    }

    pub(crate) fn is_quarantined(&self) -> bool {
        if self.quarantined {
            return true;
        }
        for entry in &self.entries {
            if entry.error.is_some() {
                return true;
            }
            match &entry.command {
                Some(cmd) => {
                    if cmd.is_quarantined() {
                        return true;
                    }
                }
                None => return true,
            }
        }
        false
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }

    pub(crate) fn run_selected(
        &mut self,
        row: &crate::sealed::PolicyRow,
        context: &crate::oci_roles::Context<'_>,
        files: &[NativeStageFile<'_>],
        seccomp_digest: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<usize, &'static str> {
        if self.is_quarantined() {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if self.capacity != 0 && self.entries.len() >= self.capacity {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(CANCELLED);
        }

        if row.id != context.check_id {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if row.cwd != "." {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if row.timeout != context.timeout_seconds {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if row.timeout < 40 || row.timeout > 120 {
            return Err(INVALID_NATIVE_SCOPE);
        }
        if row.argv.is_empty() {
            return Err(INVALID_NATIVE_SCOPE);
        }

        let mapped_exec = match row.argv[0].as_str() {
            "cargo" | "/usr/local/cargo/bin/cargo"
                if context.image.starts_with("docker.io/library/rust@sha256:") =>
            {
                "/usr/local/cargo/bin/cargo"
            }
            "rustc" | "/usr/local/cargo/bin/rustc"
                if context.image.starts_with("docker.io/library/rust@sha256:") =>
            {
                "/usr/local/cargo/bin/rustc"
            }
            "python3" | "/usr/bin/python3" | "/usr/local/bin/python3"
                if context.image.starts_with("docker.io/library/python@sha256:") =>
            {
                "/usr/local/bin/python3"
            }
            "node" | "/usr/bin/node" | "/usr/local/bin/node"
                if context.image.starts_with("docker.io/library/node@sha256:") =>
            {
                "/usr/local/bin/node"
            }
            _ => return Err(INVALID_NATIVE_SCOPE),
        };

        for entry in &self.entries {
            if entry.nonce == context.nonce {
                return Err(INVALID_NATIVE_SCOPE);
            }
        }

        check_context_bounds(context)?;

        let mut normalized_argv_vec: Vec<&str> = Vec::with_capacity(row.argv.len());
        normalized_argv_vec.push(mapped_exec);
        for arg in &row.argv[1..] {
            normalized_argv_vec.push(arg.as_str());
        }
        let normalized_argv = normalized_argv_vec.as_slice();

        check_argv_bounds(normalized_argv)?;

        let attach_budget = std::time::Duration::from_secs(row.timeout - 5);
        validate_task_bounds(row.timeout, seccomp_digest, attach_budget)?;

        if crate::oci_roles::plan_with_budget(
            context,
            crate::oci_roles::Role::Create {
                argv: normalized_argv,
            },
        )
        .is_err()
        {
            return Err(INVALID_NATIVE_SCOPE);
        }

        validate_raw_lexical_path(&self.home)?;
        if !valid_home(&self.home) {
            return Err(INVALID_NATIVE_SCOPE);
        }

        validate_raw_lexical_path(&self.source.path)?;
        validate_raw_lexical_path(&self.shared.path)?;
        validate_raw_lexical_path(&self.journal.path)?;

        if self.source.verify_visible_root().is_err()
            || self.shared.verify_visible_root().is_err()
            || self.journal.verify_visible_root().is_err()
        {
            return Err(INVALID_NATIVE_SCOPE);
        }

        check_root_meta(self.source, context.host_uid, context.host_gid, false)?;
        check_root_meta(self.shared, context.host_uid, context.host_gid, true)?;
        check_root_meta(self.journal, context.host_uid, context.host_gid, true)?;

        if !is_component_disjoint(&self.source.path, &self.shared.path)
            || !is_component_disjoint(&self.source.path, &self.journal.path)
            || !is_component_disjoint(&self.shared.path, &self.journal.path)
        {
            return Err(INVALID_NATIVE_SCOPE);
        }

        if (self.source.dev == self.shared.dev && self.source.inode == self.shared.inode)
            || (self.source.dev == self.journal.dev && self.source.inode == self.journal.inode)
            || (self.shared.dev == self.journal.dev && self.shared.inode == self.journal.inode)
        {
            return Err(INVALID_NATIVE_SCOPE);
        }

        match self.shared.path.to_str() {
            Some(s) => {
                if s != context.host_stage {
                    return Err(INVALID_NATIVE_SCOPE);
                }
            }
            None => return Err(INVALID_NATIVE_SCOPE),
        }

        let _stage_guard = crate::native_stage_lock::acquire(self.shared, cancel)?;

        let owned_nonce = context.nonce.to_string();
        let entry_idx = self.entries.len();
        self.entries.push(NativeCommandEntry {
            nonce: owned_nonce,
            command: None,
            error: None,
        });
        self.quarantined = true;

        let entry_ref = match self.entries.last_mut() {
            Some(e) => e,
            None => return Err(INVALID_NATIVE_SCOPE),
        };

        let staged_snapshot = match native_stage_prepare(
            self.source,
            self.shared,
            &self.home,
            context,
            normalized_argv,
            files,
        ) {
            Ok(snap) => snap,
            Err(e) => {
                entry_ref.error = Some(e);
                self.quarantined = true;
                return Err(e);
            }
        };

        let run_req = NativeStagedRunRequest {
            journal: self.journal,
            home: &self.home,
            context,
            argv: normalized_argv,
            seccomp_digest,
            attach_budget,
            cancel,
        };

        let capture = native_staged_run_collect(staged_snapshot, &run_req);
        let managed_cmd = native_managed_command_from_capture(
            capture,
            &self.home,
            context,
            normalized_argv,
            seccomp_digest,
            attach_budget,
            cancel,
        );

        let cmd_error = managed_cmd.error();
        let cmd_quarantined = managed_cmd.is_quarantined();

        entry_ref.error = cmd_error;
        entry_ref.command = Some(managed_cmd);

        if cmd_error.is_none() && !cmd_quarantined {
            self.quarantined = false;
        } else {
            self.quarantined = true;
        }

        Ok(entry_idx)
    }

    pub(crate) fn settle_local_children(
        &mut self,
        total_budget: std::time::Duration,
    ) -> Result<(), &'static str> {
        let total_secs = total_budget.as_secs();
        if total_secs < 1 || total_secs > 10 || total_budget.subsec_nanos() != 0 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        let start = std::time::Instant::now();

        for entry in &mut self.entries {
            if let Some(cmd) = &mut entry.command {
                let elapsed = start.elapsed();
                if elapsed >= total_budget {
                    self.quarantined = true;
                    return Ok(());
                }
                let remaining = total_budget - elapsed;
                let remaining_whole_secs = remaining.as_secs();
                if remaining_whole_secs < 1 {
                    self.quarantined = true;
                    return Ok(());
                }
                let step_secs = if remaining_whole_secs >= 2 { 2 } else { 1 };
                let step_budget = std::time::Duration::from_secs(step_secs);

                let res = cmd.settle_local_children(step_budget);
                if cmd.is_quarantined() {
                    self.quarantined = true;
                }
                match res {
                    Ok(()) => {
                        if entry.error.is_none() {
                            if let Some(err) = cmd.error() {
                                entry.error = Some(err);
                                self.quarantined = true;
                            }
                        }
                    }
                    Err(e) => {
                        self.quarantined = true;
                        if entry.error.is_none() {
                            entry.error = Some(e);
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

const CHILD_WAIT_IO: &'static str = "CHILD_WAIT_IO";
const CHILD_SETTLEMENT_PENDING: &'static str = "CHILD_SETTLEMENT_PENDING";

pub(crate) fn native_pending_child_observe(
    capture: &mut Capture,
    budget: std::time::Duration,
) -> Result<NativePendingChildSettlement, &'static str> {
    if budget.subsec_nanos() != 0 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    let secs = budget.as_secs();
    if secs < 1 || secs > 10 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if capture.stdout.len() > 65536 || capture.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if !capture.wall_seconds.is_finite() || capture.wall_seconds < 0.0 || capture.wall_seconds > 3600.0 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if capture.child_reaped || capture.signals_after_reap != 0 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let child = match capture.unreaped_child.as_mut() {
        Some(c) => c,
        None => return Err(INVALID_NATIVE_SCOPE),
    };

    let child_pid = child.id();
    let mut settlement = NativePendingChildSettlement {
        child_pid,
        child_reaped: false,
        exit_code: None,
        signals_before_reap: 0,
        signals_after_reap: 0,
        error: None,
        execution_authority: false,
    };

    let start = std::time::Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                settlement.child_reaped = true;
                settlement.exit_code = status.code();
                settlement.error = None;
                return Ok(settlement);
            }
            Ok(None) => {
                let elapsed = start.elapsed();
                if elapsed >= budget {
                    settlement.child_reaped = false;
                    settlement.exit_code = None;
                    settlement.error = Some(CHILD_SETTLEMENT_PENDING);
                    return Ok(settlement);
                }
                let remaining = budget - elapsed;
                let sleep_duration = if remaining < std::time::Duration::from_millis(20) {
                    remaining
                } else {
                    std::time::Duration::from_millis(20)
                };
                std::thread::sleep(sleep_duration);
            }
            Err(_) => {
                settlement.child_reaped = false;
                settlement.exit_code = None;
                settlement.error = Some(CHILD_WAIT_IO);
                return Ok(settlement);
            }
        }
    }
}

// Header Sky by NEXCORE · Created by Teo; Copyright (c) 2026 Teo; SPDX-License-Identifier: MPL-2.0.

pub(crate) struct NativeCommandObservation {
    slots: [Option<NativePendingChildSettlement>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
    deferred: [bool; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
    errors: [Option<&'static str>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
}

impl NativeCommandObservation {
    pub(crate) fn slots(&self) -> &[Option<NativePendingChildSettlement>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] {
        &self.slots
    }

    pub(crate) fn deferred(&self) -> &[bool; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] {
        &self.deferred
    }

    pub(crate) fn errors(&self) -> &[Option<&'static str>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] {
        &self.errors
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) struct NativeEntryObservation {
    index: usize,
    nonce: String,
    command: Option<NativeCommandObservation>,
    deferred: bool,
    error: Option<&'static str>,
}

impl NativeEntryObservation {
    pub(crate) fn index(&self) -> usize {
        self.index
    }

    pub(crate) fn nonce(&self) -> &str {
        &self.nonce
    }

    pub(crate) fn command(&self) -> Option<&NativeCommandObservation> {
        self.command.as_ref()
    }

    pub(crate) fn deferred(&self) -> bool {
        self.deferred
    }

    pub(crate) fn error(&self) -> Option<&'static str> {
        self.error
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) struct NativeSupervisorObservation {
    entries: Vec<NativeEntryObservation>,
}

impl NativeSupervisorObservation {
    pub(crate) fn entries(&self) -> &[NativeEntryObservation] {
        &self.entries
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

fn native_observation_slots<'borrow, 'root>(
    capture: &'borrow mut NativeStagedRunCapture<'root>,
) -> [Option<&'borrow mut Capture>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] {
    let mut slots: [Option<&'borrow mut Capture>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] = std::array::from_fn(|_| None);

    slots[0] = capture.boot.as_mut();

    if let Some(task) = capture.task.as_mut() {
        slots[1] = task.creation.boot_capture.as_mut();
        slots[2] = task.creation.create_capture.as_mut();

        if let Some(created_task) = task.task.as_mut() {
            if let Some(init) = created_task.initialization.as_mut() {
                slots[3] = init.init_capture.as_mut();
                slots[4] = init.image_capture.as_mut();
                slots[5] = init.initialized_capture.as_mut();
                slots[6] = init.spec_capture.as_mut();
                slots[7] = init.boot_capture.as_mut();
            }

            if let Some(owned_attach) = created_task.attach.as_mut() {
                let attach = &mut owned_attach.attach;
                slots[8] = Some(&mut attach.gate.capture);
                for (idx, inspection) in attach.inspections.iter_mut().enumerate() {
                    slots[9 + idx] = inspection.as_mut();
                }
                slots[25] = attach.spec_capture.as_mut();
                slots[26] = attach.boot_capture.as_mut();
            }

            if let Some(cleanup) = created_task.cleanup.as_mut() {
                slots[27] = cleanup.boot_before.as_mut();
                slots[28] = cleanup.remove.as_mut();
                slots[29] = cleanup.exists.as_mut();
                slots[30] = cleanup.cgroup_absent.as_mut();
                slots[31] = cleanup.boot_after.as_mut();
            }
        }

        if let Some(safety) = task.safety_cleanup.as_mut() {
            slots[32] = safety.boot_before.as_mut();
            slots[33] = safety.remove.as_mut();
            slots[34] = safety.exists.as_mut();
            slots[35] = safety.cgroup_absent.as_mut();
            slots[36] = safety.boot_after.as_mut();
        }
    }

    slots
}

fn validate_capture_slots(
    slots: &[Option<&mut Capture>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
) -> Result<bool, &'static str> {
    let mut any_pending_child = false;
    for idx in 0..NATIVE_OBSERVATION_SETTLEMENT_SLOTS {
        if let Some(cap) = slots[idx].as_ref() {
            if cap.stdout.len() > 65536 || cap.stderr.len() > 65536 {
                return Err(NATIVE_ATTACH_BOUNDS);
            }
            if !cap.wall_seconds.is_finite() || cap.wall_seconds < 0.0 || cap.wall_seconds > 3600.0 {
                return Err(NATIVE_ATTACH_BOUNDS);
            }
            if cap.unreaped_child.is_some() {
                if cap.child_reaped || cap.signals_after_reap != 0 {
                    return Err(INVALID_NATIVE_SCOPE);
                }
                any_pending_child = true;
            }
        }
    }
    Ok(any_pending_child)
}

impl<'root> NativeManagedCommand<'root> {
    pub(crate) fn observe_local_children(
        &mut self,
        total_budget: std::time::Duration,
    ) -> Result<NativeCommandObservation, &'static str> {
        let subsec = total_budget.subsec_nanos();
        let total_secs = total_budget.as_secs();
        if subsec != 0 || total_secs < 1 || total_secs > 10 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        let any_pending_child = {
            let slots = native_observation_slots(&mut self.capture);
            validate_capture_slots(&slots)?
        };

        let mut report = NativeCommandObservation {
            slots: std::array::from_fn(|_| None),
            deferred: [false; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
            errors: [Option::None; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
        };

        if any_pending_child {
            self.quarantined = true;
            self.receipt = None;
            if self.error.is_none() {
                self.error = Some(INVALID_NATIVE_SCOPE);
            }
        }

        let start = std::time::Instant::now();
        let mut mut_slots = native_observation_slots(&mut self.capture);

        let mut defer_all_further = false;
        for idx in 0..NATIVE_OBSERVATION_SETTLEMENT_SLOTS {
            let cap = match mut_slots[idx].as_mut() {
                Some(c) => c,
                None => continue,
            };

            if cap.unreaped_child.is_none() {
                continue;
            }

            if defer_all_further {
                report.deferred[idx] = true;
                continue;
            }

            let elapsed = start.elapsed();
            if elapsed >= total_budget {
                report.deferred[idx] = true;
                defer_all_further = true;
                continue;
            }

            let remaining_duration = total_budget - elapsed;
            let remaining_secs = remaining_duration.as_secs();
            if remaining_secs < 1 {
                report.deferred[idx] = true;
                defer_all_further = true;
                continue;
            }

            let budget_secs = if remaining_secs >= 2 { 2 } else { remaining_secs };
            let step_budget = std::time::Duration::from_secs(budget_secs);

            match native_pending_child_observe(cap, step_budget) {
                Ok(settlement) => {
                    report.slots[idx] = Some(settlement);
                }
                Err(err) => {
                    report.errors[idx] = Some(err);
                }
            }
        }

        Ok(report)
    }
}

fn is_valid_hex_nonce(nonce: &str) -> bool {
    if nonce.len() != 32 {
        return false;
    }
    for b in nonce.bytes() {
        if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
            return false;
        }
    }
    true
}

impl<'root> NativeCommandSupervisor<'root> {
    pub(crate) fn observe_local_children(
        &mut self,
        total_budget: std::time::Duration,
    ) -> Result<NativeSupervisorObservation, &'static str> {
        let subsec = total_budget.subsec_nanos();
        let total_secs = total_budget.as_secs();
        if subsec != 0 || total_secs < 1 || total_secs > 10 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        if self.capacity != 0 && (self.capacity < 1 || self.capacity > 64 || self.entries.len() > self.capacity) {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        let entry_count = self.entries.len();

        for i in 0..entry_count {
            let nonce = self.entries[i].nonce();
            if !is_valid_hex_nonce(nonce) {
                return Err(INVALID_NATIVE_SCOPE);
            }
            for j in (i + 1)..entry_count {
                if nonce == self.entries[j].nonce() {
                    return Err(INVALID_NATIVE_SCOPE);
                }
            }
            if self.entries[i].command.is_none() {
                return Err(INVALID_NATIVE_SCOPE);
            }
        }

        for entry in self.entries.iter_mut() {
            let cmd = match entry.command.as_mut() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };
            let slots = native_observation_slots(&mut cmd.capture);
            validate_capture_slots(&slots)?;
        }

        let mut report_entries = Vec::new();
        if report_entries.try_reserve_exact(entry_count).is_err() {
            return Err(NATIVE_ATTACH_BOUNDS);
        }

        for (i, entry) in self.entries.iter().enumerate() {
            let mut nonce_copy = String::new();
            if nonce_copy.try_reserve_exact(32).is_err() {
                return Err(NATIVE_ATTACH_BOUNDS);
            }
            nonce_copy.push_str(entry.nonce());

            report_entries.push(NativeEntryObservation {
                index: i,
                nonce: nonce_copy,
                command: None,
                deferred: false,
                error: None,
            });
        }

        let start = std::time::Instant::now();

        let mut should_quarantine = self.quarantined;

        for (i, entry) in self.entries.iter_mut().enumerate() {
            if entry.error.is_some() {
                should_quarantine = true;
            }

            let cmd = match entry.command.as_mut() {
                Some(c) => c,
                None => return Err(INVALID_NATIVE_SCOPE),
            };

            if cmd.is_quarantined() {
                should_quarantine = true;
            }

            let elapsed = start.elapsed();
            let remaining_secs = if elapsed >= total_budget {
                0
            } else {
                (total_budget - elapsed).as_secs()
            };

            if remaining_secs < 1 {
                report_entries[i].deferred = true;
                report_entries[i].error = Some(CHILD_SETTLEMENT_PENDING);
                should_quarantine = true;
            } else {
                let step_secs = if remaining_secs >= 2 { 2 } else { remaining_secs };
                let step_budget = std::time::Duration::from_secs(step_secs);

                match cmd.observe_local_children(step_budget) {
                    Ok(cmd_obs) => {
                        if cmd.is_quarantined() {
                            should_quarantine = true;
                        }
                        report_entries[i].command = Some(cmd_obs);
                    }
                    Err(e) => {
                        should_quarantine = true;
                        report_entries[i].error = Some(e);
                    }
                }
            }
        }

        if should_quarantine {
            self.quarantined = true;
        }

        Ok(NativeSupervisorObservation {
            entries: report_entries,
        })
    }
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

fn validate_error_str(err: Option<&str>) -> Result<(), &'static str> {
    if let Some(e) = err {
        if e == NATIVE_ATTACH_BOUNDS
            || e == INVALID_NATIVE_SCOPE
            || e == CHILD_WAIT_IO
            || e == CHILD_SETTLEMENT_PENDING
        {
            Ok(())
        } else {
            Err(INVALID_NATIVE_SCOPE)
        }
    } else {
        Ok(())
    }
}

fn is_lowercase_hex_char(c: u8) -> bool {
    (c >= b'0' && c <= b'9') || (c >= b'a' && c <= b'f')
}

fn validate_hex32(s: &str) -> Result<(), &'static str> {
    if s.len() != 32 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    for b in s.as_bytes() {
        if !is_lowercase_hex_char(*b) {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }
    Ok(())
}

fn validate_observation_report(report: &NativeSupervisorObservation) -> Result<(), &'static str> {
    let mut i = 0;
    while i < report.entries.len() {
        let entry = &report.entries[i];
        if entry.index != i {
            return Err(INVALID_NATIVE_SCOPE);
        }
        validate_hex32(&entry.nonce)?;

        let mut j = 0;
        while j < i {
            if report.entries[j].nonce == entry.nonce {
                return Err(INVALID_NATIVE_SCOPE);
            }
            j += 1;
        }

        validate_error_str(entry.error)?;

        if entry.command.is_some() {
            if entry.deferred || entry.error.is_some() {
                return Err(INVALID_NATIVE_SCOPE);
            }
        } else {
            if !entry.deferred && entry.error.is_none() {
                return Err(INVALID_NATIVE_SCOPE);
            }
            if entry.deferred {
                if entry.error != Some(CHILD_SETTLEMENT_PENDING) {
                    return Err(INVALID_NATIVE_SCOPE);
                }
            }
        }

        if let Some(cmd) = &entry.command {
            let mut s_idx = 0;
            while s_idx < NATIVE_OBSERVATION_SETTLEMENT_SLOTS {
                let slot_opt = &cmd.slots[s_idx];
                let is_deferred = cmd.deferred[s_idx];
                let err_opt = cmd.errors[s_idx];

                validate_error_str(err_opt)?;

                if slot_opt.is_some() {
                    if is_deferred || err_opt.is_some() {
                        return Err(INVALID_NATIVE_SCOPE);
                    }
                }
                if is_deferred && err_opt.is_some() {
                    return Err(INVALID_NATIVE_SCOPE);
                }

                if let Some(slot) = slot_opt {
                    if slot.execution_authority {
                        return Err(INVALID_NATIVE_SCOPE);
                    }
                    if slot.signals_before_reap != 0 || slot.signals_after_reap != 0 {
                        return Err(INVALID_NATIVE_SCOPE);
                    }
                    if slot.child_pid == 0 {
                        return Err(INVALID_NATIVE_SCOPE);
                    }
                    validate_error_str(slot.error)?;
                    if !slot.child_reaped {
                        if slot.exit_code.is_some() {
                            return Err(INVALID_NATIVE_SCOPE);
                        }
                    } else {
                        if slot.error.is_some() {
                            return Err(INVALID_NATIVE_SCOPE);
                        }
                    }
                }

                s_idx += 1;
            }
        }

        i += 1;
    }

    Ok(())
}

fn build_slot_json(slot: &NativePendingChildSettlement) -> crate::json::JsonValue {
    let mut fields = Vec::new();
    fields.push((
        String::from("child_pid"),
        crate::json::JsonValue::Number(slot.child_pid.to_string()),
    ));
    fields.push((
        String::from("child_reaped"),
        crate::json::JsonValue::Bool(slot.child_reaped),
    ));
    fields.push((
        String::from("exit_code"),
        match slot.exit_code {
            Some(ec) => crate::json::JsonValue::Number(ec.to_string()),
            None => crate::json::JsonValue::Null,
        },
    ));
    fields.push((
        String::from("signals_before_reap"),
        crate::json::JsonValue::Number(String::from("0")),
    ));
    fields.push((
        String::from("signals_after_reap"),
        crate::json::JsonValue::Number(String::from("0")),
    ));
    fields.push((
        String::from("error"),
        match slot.error {
            Some(e) => crate::json::JsonValue::String(String::from(e)),
            None => crate::json::JsonValue::Null,
        },
    ));
    fields.push((
        String::from("execution_authority"),
        crate::json::JsonValue::Bool(false),
    ));
    crate::json::JsonValue::Object(fields)
}

fn build_command_json(cmd: &NativeCommandObservation) -> crate::json::JsonValue {
    let mut fields = Vec::new();
    fields.push((
        String::from("execution_authority"),
        crate::json::JsonValue::Bool(false),
    ));

    let mut slots_arr = Vec::new();
    for slot_opt in cmd.slots.iter() {
        match slot_opt {
            Some(slot) => slots_arr.push(build_slot_json(slot)),
            None => slots_arr.push(crate::json::JsonValue::Null),
        }
    }
    fields.push((String::from("slots"), crate::json::JsonValue::Array(slots_arr)));

    let mut def_arr = Vec::new();
    for &d in cmd.deferred.iter() {
        def_arr.push(crate::json::JsonValue::Bool(d));
    }
    fields.push((String::from("deferred"), crate::json::JsonValue::Array(def_arr)));

    let mut err_arr = Vec::new();
    for &e in cmd.errors.iter() {
        match e {
            Some(err_str) => err_arr.push(crate::json::JsonValue::String(String::from(err_str))),
            None => err_arr.push(crate::json::JsonValue::Null),
        }
    }
    fields.push((String::from("errors"), crate::json::JsonValue::Array(err_arr)));

    crate::json::JsonValue::Object(fields)
}

fn build_entry_json(entry: &NativeEntryObservation) -> crate::json::JsonValue {
    let mut fields = Vec::new();
    fields.push((
        String::from("index"),
        crate::json::JsonValue::Number(entry.index.to_string()),
    ));
    fields.push((
        String::from("nonce"),
        crate::json::JsonValue::String(entry.nonce.clone()),
    ));
    fields.push((
        String::from("deferred"),
        crate::json::JsonValue::Bool(entry.deferred),
    ));
    fields.push((
        String::from("error"),
        match entry.error {
            Some(e) => crate::json::JsonValue::String(String::from(e)),
            None => crate::json::JsonValue::Null,
        },
    ));
    fields.push((
        String::from("execution_authority"),
        crate::json::JsonValue::Bool(false),
    ));
    fields.push((
        String::from("command"),
        match &entry.command {
            Some(cmd) => build_command_json(cmd),
            None => crate::json::JsonValue::Null,
        },
    ));
    crate::json::JsonValue::Object(fields)
}

pub(crate) fn native_observation_json(
    report: &NativeSupervisorObservation,
) -> Result<String, &'static str> {
    validate_observation_report(report)?;

    let mut entries_arr = Vec::new();
    for entry in report.entries.iter() {
        entries_arr.push(build_entry_json(entry));
    }

    let mut root_fields = Vec::new();
    root_fields.push((
        String::from("schema_version"),
        crate::json::JsonValue::Number(String::from("1")),
    ));
    root_fields.push((
        String::from("execution_authority"),
        crate::json::JsonValue::Bool(false),
    ));
    root_fields.push((
        String::from("vm_quiescence_proved"),
        crate::json::JsonValue::Bool(false),
    ));
    root_fields.push((
        String::from("entries"),
        crate::json::JsonValue::Array(entries_arr),
    ));

    let root_val = crate::json::JsonValue::Object(root_fields);
    let s = crate::json::stringify(&root_val);

    if s.len() > 524288 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    Ok(s)
}

fn validate_record_leaf(leaf: &str) -> Result<(), &'static str> {
    if leaf.len() != 56 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let bytes = leaf.as_bytes();
    let prefix = b"native-observation-";
    let suffix = b".json";

    let mut i = 0;
    while i < 19 {
        if bytes[i] != prefix[i] {
            return Err(INVALID_NATIVE_SCOPE);
        }
        i += 1;
    }

    while i < 51 {
        if !is_lowercase_hex_char(bytes[i]) {
            return Err(INVALID_NATIVE_SCOPE);
        }
        i += 1;
    }

    let mut j = 0;
    while j < 5 {
        if bytes[51 + j] != suffix[j] {
            return Err(INVALID_NATIVE_SCOPE);
        }
        j += 1;
    }

    Ok(())
}

pub(crate) fn native_observation_record(
    report: &NativeSupervisorObservation,
    journal: &crate::native_fs::Root,
    leaf: &str,
) -> Result<crate::native_fs::FileSnapshot, &'static str> {
    validate_record_leaf(leaf)?;
    let json_str = native_observation_json(report)?;

    if journal.verify_visible_root().is_err() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let snapshot = match journal.create(leaf, json_str.as_bytes(), 0o400) {
        Ok(s) => s,
        Err(_) => return Err(INVALID_NATIVE_SCOPE),
    };

    let read_opt = match journal.read(leaf, 524288) {
        Ok(opt) => opt,
        Err(_) => return Err(INVALID_NATIVE_SCOPE),
    };

    let read_snap = match read_opt {
        Some(s) => s,
        None => return Err(INVALID_NATIVE_SCOPE),
    };

    if journal.verify_visible_root().is_err() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if (snapshot.mode & 0o7777) != 0o400 {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if read_snap.bytes != json_str.as_bytes() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if read_snap.bytes != snapshot.bytes
        || read_snap.sha256 != snapshot.sha256
        || read_snap.mode != snapshot.mode
        || read_snap.dev != snapshot.dev
        || read_snap.inode != snapshot.inode
    {
        return Err(INVALID_NATIVE_SCOPE);
    }

    Ok(snapshot)
}
