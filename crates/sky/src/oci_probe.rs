// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! OCI command lifecycle. Public probes and low-level capture types live here.
//! The implementation modules own individual attach, staging, execution,
//! cleanup, and observation phases. Keep the existing crate entry points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStatus {
    Completed,
    Cancelled,
    TimedOut,
    OutputLimit,
    IoError,
    Uncertain,
}
pub struct Capture {
    pub status: CaptureStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<i32>,
    pub child_reaped: bool,
    pub pipes_closed: bool,
    pub output_complete: bool,
    pub signals_before_reap: u32,
    pub signals_after_reap: u32,
    pub wall_seconds: f64,
    pub unreaped_child: Option<std::process::Child>,
    pub scope_cleanup_verified: bool,
}
pub(crate) fn pending_capture(child: std::process::Child, start: std::time::Instant) -> Capture {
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
#[cfg(unix)]
pub(crate) enum ReadEvent {
    Data,
    Idle,
    Eof,
    Interrupted,
    Overflow,
    IoError,
}

#[cfg(unix)]
pub(crate) struct PipeState<R> {
    pub(crate) reader: Option<R>,
    pub(crate) buf: Vec<u8>,
    pub(crate) eof: bool,
}

#[cfg(unix)]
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

        if self.buf.capacity() < new_len && self.buf.try_reserve_exact(allowed).is_err() {
            return ReadEvent::IoError;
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

#[cfg(unix)]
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
            let len = arg.len();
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
            let len = arg.len();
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
                    && argv
                        .iter()
                        .zip(EXPECTED.iter())
                        .all(|(a, &e)| a.as_str() == e)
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
                    && argv
                        .iter()
                        .zip(EXPECTED.iter())
                        .all(|(a, &e)| a.as_str() == e)
            }
            "image-exists" | "image-inspect" => {
                let subcmd = if role == "image-exists" {
                    "exists"
                } else {
                    "inspect"
                };
                let expected_prefix: &[&str] = &[
                    "/opt/homebrew/bin/podman",
                    "--remote",
                    "--connection",
                    "sky-m3b",
                    "image",
                    subcmd,
                ];
                if argv.len() != 7
                    || !argv[..6]
                        .iter()
                        .zip(expected_prefix.iter())
                        .all(|(a, &e)| a.as_str() == e)
                {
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
                        image[prefix.len()..]
                            .iter()
                            .all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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

#[cfg(unix)]
fn guest_command(
    home: &std::path::Path,
    args: &[&str],
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<std::process::Command, &'static str> {
    #[cfg(target_os = "macos")]
    {
        crate::guest_transport::command(home, args, cancel)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (home, cancel);
        let mut command = std::process::Command::new("/opt/homebrew/bin/podman");
        command.args(["machine", "ssh", "sky-m3b"]).args(args);
        Ok(command)
    }
}

fn podman_command(
    home: &std::path::Path,
    args: &[&str],
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<std::process::Command, &'static str> {
    #[cfg(target_os = "macos")]
    {
        crate::guest_transport::podman_command(home, args, cancel)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (home, cancel);
        let mut command = std::process::Command::new("/opt/homebrew/bin/podman");
        command.args(args);
        Ok(command)
    }
}

#[cfg(unix)]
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
        if !(1..=4096).contains(&home_len) {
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
            GuestRole::VirtiofsMounts => &[
                "findmnt",
                "-t",
                "virtiofs",
                "-o",
                "SOURCE,TARGET,FSTYPE",
                "-n",
            ],
            GuestRole::CanonicalStage => &["readlink", "-f", "/home/core/sky-stage"],
            GuestRole::StageIdentity => &[
                "stat",
                "--format=%d:%i:%u:%g:%a:%F",
                "/home/core/sky-stage",
                "/var/home/core/sky-stage",
            ],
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
    if cid_bytes.len() != 64
        || !cid_bytes
            .iter()
            .all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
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
        let mut cmd = podman_command(
            home,
            &[
                "--remote",
                "--connection",
                "sky-m3b",
                "container",
                "inspect",
                cid,
            ],
            cancel,
        )?;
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

        Ok(collect_child(
            child,
            std::time::Duration::from_secs(8),
            cancel,
        ))
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(INVALID_INSPECT_PROBE)
    }
}
pub(crate) struct GateCapture {
    pub(crate) capture: Capture,
    pub(crate) barrier_calls: u8,
    pub(crate) gate_write_attempts: u8,
    pub(crate) gate_released: bool,
}

#[cfg(test)]
#[path = "../tests/startup_wait_cases/mod.rs"]
mod startup_wait_tests;

mod capture;
#[cfg(unix)]
pub(crate) use capture::collect_child;
#[cfg(target_os = "macos")]
pub(crate) use capture::collect_child_with_budget;
#[cfg(all(test, unix))]
use capture::collect_gated_child_with_budget;
mod attach;
#[cfg(any(test, unix))]
pub(crate) use attach::CANCELLED;
#[cfg(test)]
use attach::{
    NATIVE_ATTACH_BOUNDS, NATIVE_ATTACH_INSPECTION_SLOTS, NATIVE_OBSERVATION_SETTLEMENT_SLOTS,
    cancellable_poll_delay, poll_attach_inspections,
};
mod cleanup;
#[cfg(test)]
use cleanup::INVALID_NATIVE_SCOPE;
mod creation;
mod initialization;
mod scope;
mod stage;
pub(crate) use stage::NativeStageFile;
mod receipt;
mod supervisor;
#[cfg(test)]
use supervisor::CHILD_SETTLEMENT_PENDING;
pub(crate) use supervisor::{NativeCommandEntry, NativeCommandSupervisor};
mod observation;
#[cfg(test)]
use observation::{
    NativeCommandObservation, NativeEntryObservation, validate_capture_slots,
    validate_observation_report,
};
pub(crate) use observation::{
    NativeSupervisorObservation, native_observation_json, native_observation_record,
};
