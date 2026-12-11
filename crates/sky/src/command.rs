// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub use crate::command_spec::CommandPaths;
use crate::sealed::PolicyRow;

#[derive(Debug, Clone, PartialEq)]
pub struct CommandReceipt {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub wall_seconds: f64,
    pub stdout: String,
    pub stderr: String,
    // A real capture limit invalidates the check. stdout/stderr are bounded
    // display excerpts even when the complete output was captured.
    pub output_truncated: bool,
}

pub const SANDBOX_UNAVAILABLE: &str = "SANDBOX_UNAVAILABLE";
pub const OUTPUT_LIMIT: &str = "OUTPUT_LIMIT";
pub const COMMAND_FAILED: &str = "COMMAND_FAILED";
pub const UNSUPPORTED_PLATFORM: &str = "UNSUPPORTED_PLATFORM";

pub fn host_check_supported(argv: &[String]) -> Result<(), String> {
    if crate::builtin_check::supported(argv) {
        return Ok(());
    }
    if cfg!(windows) {
        return Err("External Windows checks require --engine docker or podman; host supports sky-file-check only".into());
    }
    if argv.first().map(String::as_str) != Some("python3") {
        return Err(
            "Host checks currently support python3 -I [-B] -c ...; use --engine native on macOS \
             for arbitrary tools."
                .into(),
        );
    }
    let mut index = 1;
    let mut saw_c = false;
    while index < argv.len() {
        match argv[index].as_str() {
            "-B" | "-I" => index += 1,
            "-c" if !saw_c => {
                saw_c = true;
                index += 1;
                break;
            }
            _ => break,
        }
    }
    if !saw_c || index + 1 != argv.len() {
        return Err(
            "Host checks currently support python3 -I [-B] -c <literal> with no extra arguments."
                .into(),
        );
    }
    Ok(())
}

pub fn uses_macos_sandbox() -> bool {
    cfg!(target_os = "macos")
        && std::env::var_os("SKY_NATIVE_SANDBOX").as_deref() == Some(std::ffi::OsStr::new("1"))
}

#[cfg(target_os = "macos")]
pub fn probe_macos_sandbox(root: &std::path::Path) -> Result<(), String> {
    let paths = crate::command_spec::CommandPaths {
        workspace: root.join("workspace"),
        scratch: root.join("scratch"),
        extra_read: Vec::new(),
    };
    let row = crate::sealed::PolicyRow {
        id: "doctor".into(),
        argv: vec![
            "bash".into(),
            "--noprofile".into(),
            "--norc".into(),
            "-c".into(),
            r#"IFS= read -r -n 3 value < input && [[ $value == sky ]] || exit 1
printf disposable > input || exit 2
if printf forbidden > "$SKY_SEALED_WORKSPACE/input"; then exit 3; fi
if exec 3<>/dev/udp/127.0.0.1/9; then exit 4; fi
exit 0"#
                .into(),
        ],
        cwd: ".".into(),
        timeout: 15,
    };
    let result = study_impl::execute_until_macos_native(
        &row,
        &paths,
        &std::sync::atomic::AtomicBool::new(false),
        crate::model_client::Deadline::Unlimited,
    )?;
    if result.exit_code != Some(0) || result.timed_out || result.output_truncated {
        return Err(format!("{SANDBOX_UNAVAILABLE}: {}", result.stderr));
    }
    Ok(())
}

pub fn is_virtualenv_python(path: &std::path::Path) -> bool {
    path.parent()
        .and_then(std::path::Path::parent)
        .is_some_and(|p| p.join("pyvenv.cfg").is_file())
}

/// Validate an explicit interpreter without changing its spelling: resolving
/// a venv's executable symlink can select the global Python environment.
pub fn checked_python(path: &std::path::Path) -> Result<&std::path::Path, String> {
    let executable = std::fs::metadata(path).is_ok_and(|meta| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            meta.is_file()
        }
    });
    if executable {
        Ok(path)
    } else {
        Err(format!(
            "Configured Python is missing or not executable: {}",
            path.display()
        ))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn execute_until(
    _row: &PolicyRow,
    _paths: &CommandPaths,
    _cancel: &std::sync::atomic::AtomicBool,
    _deadline: crate::model_client::Deadline,
) -> Result<CommandReceipt, String> {
    Err(UNSUPPORTED_PLATFORM.to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn execute(_row: &PolicyRow, _paths: &CommandPaths) -> Result<CommandReceipt, String> {
    Err(UNSUPPORTED_PLATFORM.to_string())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use study_impl::{execute, execute_until};

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod study_impl {
    use super::*;
    use crate::child_exit::ChildExit;
    use rustix::process::Signal;
    use std::fs::{self, File, OpenOptions};
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    #[cfg(test)]
    static COW_CLONES: AtomicU64 = AtomicU64::new(0);
    const MAX_TOTAL_OUTPUT_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
    const MAX_UNICODE_CHARS: usize = 12000;

    #[cfg(test)]
    fn record_cow_clone() {
        let _ = COW_CLONES.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(not(test))]
    fn record_cow_clone() {}

    unsafe extern "C" {
        fn fchdir(fd: i32) -> i32;
        fn kill(pid: i32, sig: i32) -> i32;
    }

    struct ProcessGroupGuard {
        pid: i32,
        armed: bool,
    }

    impl ProcessGroupGuard {
        fn new(pid: u32) -> Self {
            Self {
                pid: pid as i32,
                armed: true,
            }
        }

        fn disarm(&mut self) {
            self.armed = false;
        }

        fn kill_group(&mut self) {
            if self.armed {
                self.armed = false;
                if self.pid > 0 {
                    unsafe {
                        kill(-self.pid, 9);
                    }
                }
            }
        }

        fn stop_owned(
            &mut self,
            child: &mut std::process::Child,
        ) -> std::io::Result<std::process::ExitStatus> {
            match child.try_wait() {
                Err(e) => {
                    self.kill_group();
                    Err(e)
                }
                Ok(Some(status)) => {
                    // Python parity: the bootstrap kills the process group
                    // unconditionally in its finally block. A leader that has
                    // already exited can still leave same-group descendants
                    // behind; killing the (possibly empty) group is a harmless
                    // no-op when nothing survives.
                    self.kill_group();
                    Ok(status)
                }
                Ok(None) => {
                    self.kill_group();
                    match child.kill() {
                        Ok(()) => {
                            let cleanup_deadline = Instant::now() + Duration::from_secs(2);
                            loop {
                                if let Some(status) = child.try_wait()? {
                                    self.disarm();
                                    break Ok(status);
                                }
                                if Instant::now() >= cleanup_deadline {
                                    break Err(std::io::Error::new(
                                        std::io::ErrorKind::TimedOut,
                                        "owned child cleanup deadline",
                                    ));
                                }
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        }
                        Err(kill_err) => match child.try_wait() {
                            Ok(Some(status)) => {
                                self.disarm();
                                Ok(status)
                            }
                            Ok(None) => Err(kill_err),
                            Err(e) => Err(e),
                        },
                    }
                }
            }
        }
    }

    impl Drop for ProcessGroupGuard {
        fn drop(&mut self) {
            self.kill_group();
        }
    }

    fn stop_watched_child(
        group: &mut ProcessGroupGuard,
        waiter: &mut ChildExit,
    ) -> Result<std::process::ExitStatus, String> {
        group.kill_group();
        waiter.signal(Signal::KILL);
        waiter
            .wait_within(Duration::from_secs(2), || {})
            .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?
            .ok_or_else(|| format!("{COMMAND_FAILED}: owned child cleanup deadline"))
    }

    fn create_exclusive_output_file(
        scratch_dir: &Path,
        prefix: &str,
    ) -> Result<(PathBuf, File), String> {
        let pid = std::process::id();
        for _ in 0..100 {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let now_nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let file_name = format!(".sky_{}_{}_{}_{}.out", prefix, pid, now_nanos, seq);
            let path = scratch_dir.join(file_name);

            let mut opts = OpenOptions::new();
            opts.read(true).write(true).create_new(true).mode(0o600);
            match opts.open(&path) {
                Ok(file) => return Ok((path, file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("{}: {}", COMMAND_FAILED, e)),
            }
        }
        Err(format!(
            "{}: cannot allocate unique scratch output file",
            COMMAND_FAILED
        ))
    }

    fn remove_exclusive_output_file(
        scratch_root: &crate::native_fs::Root,
        path: &Path,
        held: &File,
    ) -> Result<(), String> {
        scratch_root
            .verify_visible_root()
            .map_err(|e| format!("{}: {}", COMMAND_FAILED, e))?;
        use std::os::unix::fs::MetadataExt;
        let held_meta = held
            .metadata()
            .map_err(|e| format!("{}: {}", COMMAND_FAILED, e))?;
        let visible_meta =
            fs::symlink_metadata(path).map_err(|e| format!("{}: {}", COMMAND_FAILED, e))?;
        if !held_meta.file_type().is_file()
            || visible_meta.file_type().is_symlink()
            || !visible_meta.file_type().is_file()
        {
            return Err(format!(
                "{}: invalid output file type on removal",
                COMMAND_FAILED
            ));
        }
        if held_meta.nlink() != 1 || visible_meta.nlink() != 1 {
            return Err(format!(
                "{}: invalid output file link count on removal",
                COMMAND_FAILED
            ));
        }
        if held_meta.dev() != visible_meta.dev() || held_meta.ino() != visible_meta.ino() {
            return Err(format!(
                "{}: output file identity mismatch on removal",
                COMMAND_FAILED
            ));
        }
        if visible_meta.dev() != scratch_root.dev {
            return Err(format!(
                "{}: scratch device mismatch on removal",
                COMMAND_FAILED
            ));
        }
        fs::remove_file(path).map_err(|e| format!("{}: {}", COMMAND_FAILED, e))?;
        Ok(())
    }

    fn check_execution(
        cancel: &std::sync::atomic::AtomicBool,
        deadline: crate::model_client::Deadline,
    ) -> Result<(), String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("CANCELLED".to_string());
        }
        if Instant::now() >= deadline {
            return Err("BUDGET_EXHAUSTED".to_string());
        }
        Ok(())
    }

    fn probe_sandbox_backend(
        plan: &crate::command_spec::Plan,
        cancel: &std::sync::atomic::AtomicBool,
        deadline: crate::model_client::Deadline,
    ) -> Result<(), String> {
        check_execution(cancel, deadline)?;
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.arg("-p")
            .arg(&plan.profile)
            .arg("/bin/echo")
            .arg("sky-backend-ready");
        cmd.env_clear();
        for (k, v) in &plan.environment {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.process_group(0);

        let cwd_fd = plan.cwd_root.fd.as_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                if fchdir(cwd_fd) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|_| SANDBOX_UNAVAILABLE.to_string())?;
        let mut guard = ProcessGroupGuard::new(child.id());

        let start = Instant::now();
        let timeout = Duration::from_secs(5);
        let mut exited = false;

        while start.elapsed() < timeout {
            if let Err(error) = check_execution(cancel, deadline) {
                let _ = guard.stop_owned(&mut child);
                return Err(error);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    guard.disarm();
                    exited = true;
                    if !status.success() {
                        return Err(SANDBOX_UNAVAILABLE.to_string());
                    }
                    break;
                }
                Ok(None) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    let _ = guard.stop_owned(&mut child);
                    return Err(SANDBOX_UNAVAILABLE.to_string());
                }
            }
        }

        if !exited {
            let _ = guard.stop_owned(&mut child);
            return Err(SANDBOX_UNAVAILABLE.to_string());
        }

        let mut stdout_buf = Vec::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_end(&mut stdout_buf);
        }
        let _ = guard.stop_owned(&mut child);

        let stdout_str = String::from_utf8_lossy(&stdout_buf);
        if stdout_str.trim() != "sky-backend-ready" {
            return Err(SANDBOX_UNAVAILABLE.to_string());
        }

        Ok(())
    }

    fn read_bounded_output(file: &mut File, max_bytes: usize) -> Result<(Vec<u8>, bool), String> {
        use std::io::Seek;
        file.seek(std::io::SeekFrom::Start(0))
            .map_err(|e| format!("{}: {}", COMMAND_FAILED, e))?;

        let mut buf = Vec::with_capacity(std::cmp::min(max_bytes, 65536));
        let mut chunk = [0u8; 8192];
        let mut total_read = 0usize;
        let mut truncated = false;

        loop {
            let to_read = std::cmp::min(chunk.len(), max_bytes - total_read);
            if to_read == 0 {
                let extra = file
                    .read(&mut chunk[..1])
                    .map_err(|e| format!("{}: {}", COMMAND_FAILED, e))?;
                if extra > 0 {
                    truncated = true;
                }
                break;
            }
            let n = file
                .read(&mut chunk[..to_read])
                .map_err(|e| format!("{}: {}", COMMAND_FAILED, e))?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            total_read += n;
        }

        Ok((buf, truncated))
    }

    pub(crate) fn truncate_unicode_lossy(bytes: &[u8], max_chars: usize) -> (String, bool) {
        // One lossy output character consumes at most four input bytes: a
        // valid scalar is at most four UTF-8 bytes, and an invalid maximal
        // subpart is never longer. Scanning enough bytes for max_chars plus
        // one sentinel character is therefore sufficient to decide whether
        // truncation occurs. Add at most three lookahead bytes so a multibyte
        // sequence crossing that byte budget is decoded by the standard lossy
        // conversion exactly as it would be in the complete input.
        let scan_len = max_chars
            .saturating_add(1)
            .saturating_mul(4)
            .saturating_add(3)
            .min(bytes.len());
        let s = String::from_utf8_lossy(&bytes[..scan_len]);
        let mut chars = s.chars();
        let mut truncated_s = String::new();
        for _ in 0..max_chars {
            let Some(ch) = chars.next() else {
                break;
            };
            truncated_s.push(ch);
        }
        if chars.next().is_some() {
            (truncated_s, true)
        } else {
            (s.into_owned(), false)
        }
    }

    pub fn execute(row: &PolicyRow, paths: &CommandPaths) -> Result<CommandReceipt, String> {
        execute_until(
            row,
            paths,
            &std::sync::atomic::AtomicBool::new(false),
            crate::model_client::Deadline::Unlimited,
        )
    }

    // Select the operator-configured backend before creating any OCI state.
    pub fn execute_until(
        row: &PolicyRow,
        paths: &CommandPaths,
        cancel: &std::sync::atomic::AtomicBool,
        deadline: crate::model_client::Deadline,
    ) -> Result<CommandReceipt, String> {
        if crate::builtin_check::supported(&row.argv) {
            check_execution(cancel, deadline)?;
            return crate::builtin_check::run(&row.argv, &row.cwd, paths);
        }
        if std::env::var_os("SKY_STANDALONE_OCI").is_some() {
            return crate::container_engine::execute(row, paths, cancel, deadline);
        }
        #[cfg(target_os = "macos")]
        if super::uses_macos_sandbox() {
            return execute_until_macos_native(row, paths, cancel, deadline);
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if std::env::var_os("SKY_HOST_CHECKS").as_deref() == Some(std::ffi::OsStr::new("1")) {
            return execute_until_host(row, paths, cancel, deadline);
        }
        use crate::json::{JsonValue as J, parse, stringify};
        use std::io::Write;
        let runtime = crate::beta_runtime::Runtime::open()?;
        let anchor = runtime.base.join("runs");
        const CLEANUP: Duration = Duration::from_secs(20);
        const PROTOCOL_LIMIT: usize = 256_000;
        check_execution(cancel, deadline)?;
        let started = Instant::now();
        let normalized = (row.argv.len() == 4 && row.argv[1] == "-I" && row.argv[2] == "-c")
            || (row.argv.len() == 5
                && row.argv[1] == "-I"
                && row.argv[2] == "-B"
                && row.argv[3] == "-c");
        if !normalized
            || row.argv[0] != "python3"
            || row
                .argv
                .iter()
                .any(|v| v.is_empty() || v.len() > 4000 || v.contains('\0'))
            || row.cwd != "."
            || !(1..=120).contains(&row.timeout)
            || !paths.extra_read.is_empty()
        {
            return Err(crate::command_spec::INVALID_COMMAND.to_string());
        }
        for path in [&paths.workspace, &paths.scratch] {
            if !path.starts_with(&anchor)
                || fs::canonicalize(path).map_err(|_| COMMAND_FAILED.to_string())? != *path
            {
                return Err(crate::command_spec::INVALID_PATH.to_string());
            }
        }
        if paths.workspace.starts_with(&paths.scratch)
            || paths.scratch.starts_with(&paths.workspace)
        {
            return Err(crate::command_spec::INVALID_PATH.to_string());
        }
        let workspace_root = crate::native_fs::Root::open(&paths.workspace)
            .map_err(|_| COMMAND_FAILED.to_string())?;
        let scratch_root =
            crate::native_fs::Root::open(&paths.scratch).map_err(|_| COMMAND_FAILED.to_string())?;
        let verify = || {
            runtime
                .verify()
                .and_then(|_| workspace_root.verify_visible_root())
                .and_then(|_| scratch_root.verify_visible_root())
        };
        verify().map_err(|_| COMMAND_FAILED.to_string())?;
        let hard_end = match deadline {
            crate::model_client::Deadline::At(end) => end,
            crate::model_client::Deadline::Unlimited => {
                started + Duration::from_secs(row.timeout) + CLEANUP
            }
        };
        let work_end = std::cmp::min(
            started + Duration::from_secs(row.timeout),
            hard_end
                .checked_sub(CLEANUP)
                .ok_or_else(|| "BUDGET_EXHAUSTED".to_string())?,
        );
        let remaining = work_end
            .saturating_duration_since(Instant::now())
            .as_secs_f64();
        if remaining <= 0.0 {
            return Err("BUDGET_EXHAUSTED".to_string());
        }
        let request = stringify(&J::Object(vec![
            ("schema".into(), J::Number("1".into())),
            (
                "argv".into(),
                J::Array(row.argv.iter().cloned().map(J::String).collect()),
            ),
            ("cwd".into(), J::String(row.cwd.clone())),
            (
                "workspace".into(),
                J::String(paths.workspace.to_str().ok_or(COMMAND_FAILED)?.into()),
            ),
            (
                "scratch".into(),
                J::String(paths.scratch.to_str().ok_or(COMMAND_FAILED)?.into()),
            ),
            ("timeout".into(), J::Number(remaining.to_string())),
        ]));
        let (out_path, mut out_file) = create_exclusive_output_file(&paths.scratch, "oci_stdout")?;
        let (err_path, mut err_file) =
            match create_exclusive_output_file(&paths.scratch, "oci_stderr") {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = remove_exclusive_output_file(&scratch_root, &out_path, &out_file);
                    return Err(e);
                }
            };
        let result = (|| -> Result<CommandReceipt, String> {
            let mut cmd = Command::new(&runtime.python);
            cmd.arg("-B")
                .arg(&runtime.helper)
                .env_clear()
                .env("PATH", &paths.scratch)
                .env("HOME", &paths.scratch)
                .env("TMPDIR", &paths.scratch)
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .current_dir(&paths.scratch)
                .stdin(Stdio::piped())
                .stdout(Stdio::from(
                    out_file
                        .try_clone()
                        .map_err(|_| COMMAND_FAILED.to_string())?,
                ))
                .stderr(Stdio::from(
                    err_file
                        .try_clone()
                        .map_err(|_| COMMAND_FAILED.to_string())?,
                ))
                .process_group(0);
            verify().map_err(|_| COMMAND_FAILED.to_string())?;
            check_execution(cancel, deadline)?;
            let mut child = cmd.spawn().map_err(|_| COMMAND_FAILED.to_string())?;
            let stdin = child.stdin.take();
            let mut waiter = ChildExit::start(child);
            let mut guard = ProcessGroupGuard::new(waiter.id());
            if !stdin.is_some_and(|mut stdin| stdin.write_all(request.as_bytes()).is_ok()) {
                let _ = stop_watched_child(&mut guard, &mut waiter);
                return Err(COMMAND_FAILED.to_string());
            }
            let mut stopped: Option<(String, Instant)> = None;
            let mut forced = false;
            let status = loop {
                if let Some(status) = waiter
                    .wait_within(Duration::ZERO, || guard.disarm())
                    .map_err(|_| COMMAND_FAILED.to_string())?
                {
                    break status;
                }
                let now = Instant::now();
                if stopped.is_none() {
                    let reason = if cancel.load(Ordering::Relaxed) {
                        Some("CANCELLED")
                    } else if now >= work_end {
                        Some(if work_end < started + Duration::from_secs(row.timeout) {
                            "BUDGET_EXHAUSTED"
                        } else {
                            "ROW_TIMEOUT"
                        })
                    } else {
                        None
                    };
                    let out_size = out_file
                        .metadata()
                        .map_err(|_| COMMAND_FAILED.to_string())?
                        .len();
                    let err_size = err_file
                        .metadata()
                        .map_err(|_| COMMAND_FAILED.to_string())?
                        .len();
                    let reason = if out_size > PROTOCOL_LIMIT as u64 || err_size > 65536 {
                        Some(OUTPUT_LIMIT)
                    } else {
                        reason
                    };
                    if let Some(reason) = reason {
                        // Parent/helper own container cleanup; terminate Python gracefully first.
                        waiter.signal(Signal::TERM);
                        let grace = std::cmp::min(
                            now + CLEANUP,
                            hard_end
                                .checked_sub(Duration::from_millis(100))
                                .unwrap_or(hard_end),
                        );
                        stopped = Some((reason.into(), grace));
                    }
                }
                if let Some((_, grace)) = &stopped {
                    if now >= *grace && !forced {
                        guard.kill_group();
                        waiter.signal(Signal::KILL);
                        forced = true;
                    }
                }
                if now >= hard_end {
                    guard.kill_group();
                    waiter.signal(Signal::KILL);
                    return Err(COMMAND_FAILED.to_string());
                }
                if let Some(status) = waiter
                    .wait_within(
                        std::cmp::min(
                            Duration::from_millis(20),
                            hard_end.saturating_duration_since(now),
                        ),
                        || guard.disarm(),
                    )
                    .map_err(|_| COMMAND_FAILED.to_string())?
                {
                    break status;
                }
            };
            verify().map_err(|_| COMMAND_FAILED.to_string())?;
            if forced {
                return Err(COMMAND_FAILED.to_string());
            }
            if let Some((reason, _)) = stopped {
                return match reason.as_str() {
                    "ROW_TIMEOUT" => Ok(CommandReceipt {
                        exit_code: None,
                        timed_out: true,
                        wall_seconds: started.elapsed().as_secs_f64(),
                        stdout: String::new(),
                        stderr: String::new(),
                        output_truncated: false,
                    }),
                    _ => Err(reason),
                };
            }
            check_execution(cancel, deadline)?;
            if !status.success() {
                return Err(COMMAND_FAILED.to_string());
            }
            let (raw, truncated) = read_bounded_output(&mut out_file, PROTOCOL_LIMIT)?;
            let (_, stderr_truncated) = read_bounded_output(&mut err_file, 65536)?;
            if truncated || stderr_truncated {
                return Err(OUTPUT_LIMIT.to_string());
            }
            let text = std::str::from_utf8(&raw).map_err(|_| COMMAND_FAILED.to_string())?;
            let value = parse(text).map_err(|_| COMMAND_FAILED.to_string())?;
            if value.as_object().ok_or(COMMAND_FAILED)?.len() != 6 {
                return Err(COMMAND_FAILED.to_string());
            }
            let exit_code = match value.get("exit_code").ok_or(COMMAND_FAILED)? {
                J::Null => None,
                v => Some(
                    i32::try_from(v.as_i64().ok_or(COMMAND_FAILED)?)
                        .map_err(|_| COMMAND_FAILED.to_string())?,
                ),
            };
            let timed_out = value
                .get("timed_out")
                .and_then(J::as_bool)
                .ok_or(COMMAND_FAILED)?;
            let wall_seconds = value
                .get("wall_seconds")
                .and_then(J::as_f64)
                .ok_or(COMMAND_FAILED)?;
            if !wall_seconds.is_finite() || wall_seconds < 0.0 {
                return Err(COMMAND_FAILED.to_string());
            }
            let stdout = value
                .get("stdout")
                .and_then(J::as_str)
                .ok_or(COMMAND_FAILED)?;
            let stderr = value
                .get("stderr")
                .and_then(J::as_str)
                .ok_or(COMMAND_FAILED)?;
            let output_truncated = value
                .get("output_truncated")
                .and_then(J::as_bool)
                .ok_or(COMMAND_FAILED)?;
            if stdout.len().saturating_add(stderr.len()) > MAX_TOTAL_OUTPUT_BYTES as usize {
                return Err(OUTPUT_LIMIT.to_string());
            }
            let (stdout, _) = truncate_unicode_lossy(stdout.as_bytes(), MAX_UNICODE_CHARS);
            let (stderr, _) = truncate_unicode_lossy(stderr.as_bytes(), MAX_UNICODE_CHARS);
            Ok(CommandReceipt {
                exit_code,
                timed_out,
                wall_seconds: started.elapsed().as_secs_f64(),
                stdout,
                stderr,
                output_truncated,
            })
        })();
        let cleanup_out = remove_exclusive_output_file(&scratch_root, &out_path, &out_file);
        let cleanup_err = remove_exclusive_output_file(&scratch_root, &err_path, &err_file);
        cleanup_out?;
        cleanup_err?;
        result
    }

    struct DisposableCheckTree(PathBuf);

    impl Drop for DisposableCheckTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct CloneSourceMeta {
        size: u64,
        permission_mode: u32,
        mode: u32,
        dev: u64,
        inode: u64,
        mtime: i64,
        mtime_nsec: i64,
        ctime: i64,
        ctime_nsec: i64,
    }

    struct CloneSource {
        file: File,
        parent: Option<File>,
        leaf_name: String,
        meta: CloneSourceMeta,
    }

    fn capture_clone_source_metadata(
        leaf_name: &str,
        meta: &fs::Metadata,
        max_bytes: usize,
    ) -> Result<CloneSourceMeta, String> {
        use std::os::unix::fs::MetadataExt;
        if !meta.is_file() {
            return Err(format!(
                "leaf '{}' is not a regular file (directory, FIFO, or special)",
                leaf_name
            ));
        }
        if meta.nlink() != 1 {
            return Err(format!(
                "leaf '{}' has nlink={}, expected 1",
                leaf_name,
                meta.nlink()
            ));
        }
        if (meta.mode() & 0o7000) != 0 {
            return Err(format!(
                "leaf '{}' has unsupported special mode bits: 0o{:o}",
                leaf_name,
                meta.mode()
            ));
        }
        if meta.size() > max_bytes as u64 {
            return Err(format!(
                "file size {} exceeds maximum requested bytes {}",
                meta.size(),
                max_bytes
            ));
        }
        Ok(CloneSourceMeta {
            size: meta.size(),
            permission_mode: meta.mode() & 0o777,
            mode: meta.mode(),
            dev: meta.dev(),
            inode: meta.ino(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        })
    }

    fn open_clone_source(
        root: &crate::native_fs::Root,
        relative: &str,
        max_bytes: usize,
    ) -> Result<Option<CloneSource>, String> {
        use std::os::fd::AsFd;
        crate::contract::validate_path_syntax(relative, false)?;

        let segments: Vec<&str> = relative.split('/').collect();
        if segments.is_empty() {
            return Err("empty relative path segments".to_string());
        }
        let (ancestors, leaf_name) = segments.split_at(segments.len() - 1);
        let leaf_name = leaf_name[0];
        let directory_flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC;
        let leaf_flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC;

        let mut current: Option<File> = None;
        for segment in ancestors {
            let parent_fd = current.as_ref().map_or(root.fd.as_fd(), File::as_fd);
            let next = match rustix::fs::openat(
                parent_fd,
                *segment,
                directory_flags,
                rustix::fs::Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(error) if error == rustix::io::Errno::NOENT => return Ok(None),
                Err(error) => {
                    return Err(format!(
                        "failed to traverse ancestor '{}' in '{}': {}",
                        segment, relative, error
                    ));
                }
            };
            let file = File::from(next);
            let meta = file
                .metadata()
                .map_err(|error| format!("failed to stat ancestor '{}': {}", segment, error))?;
            if !meta.is_dir() {
                return Err(format!("ancestor '{}' is not a directory", segment));
            }
            current = Some(file);
        }

        let parent_fd = current.as_ref().map_or(root.fd.as_fd(), File::as_fd);
        let leaf =
            match rustix::fs::openat(parent_fd, leaf_name, leaf_flags, rustix::fs::Mode::empty()) {
                Ok(fd) => fd,
                Err(error) if error == rustix::io::Errno::NOENT => return Ok(None),
                Err(error) => {
                    return Err(format!(
                        "failed to open leaf '{}' in '{}': {}",
                        leaf_name, relative, error
                    ));
                }
            };
        let file = File::from(leaf);
        let pre_meta = file
            .metadata()
            .map_err(|error| format!("failed to stat leaf '{}': {}", leaf_name, error))?;
        let meta = capture_clone_source_metadata(leaf_name, &pre_meta, max_bytes)?;
        Ok(Some(CloneSource {
            file,
            parent: current,
            leaf_name: leaf_name.to_string(),
            meta,
        }))
    }

    fn clone_source_metadata_matches(meta: &fs::Metadata, captured: &CloneSourceMeta) -> bool {
        use std::os::unix::fs::MetadataExt;
        meta.dev() == captured.dev
            && meta.ino() == captured.inode
            && meta.mode() == captured.mode
            && meta.size() == captured.size
            && meta.mtime() == captured.mtime
            && meta.mtime_nsec() == captured.mtime_nsec
            && meta.ctime() == captured.ctime
            && meta.ctime_nsec() == captured.ctime_nsec
    }

    fn verify_clone_source(
        root: &crate::native_fs::Root,
        source: &CloneSource,
    ) -> Result<(), String> {
        use std::os::fd::AsFd;
        use std::os::unix::fs::MetadataExt;
        let leaf_flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC;
        let parent_fd = source.parent.as_ref().map_or(root.fd.as_fd(), File::as_fd);
        let reopened = rustix::fs::openat(
            parent_fd,
            source.leaf_name.as_str(),
            leaf_flags,
            rustix::fs::Mode::empty(),
        )
        .map_err(|error| {
            format!(
                "mandatory leaf reopen check failed for '{}': {}",
                source.leaf_name, error
            )
        })?;
        let reopened_file = File::from(reopened);
        let reopen_meta = reopened_file.metadata().map_err(|error| {
            format!(
                "failed to stat reopened leaf '{}': {}",
                source.leaf_name, error
            )
        })?;
        if !reopen_meta.is_file() || reopen_meta.nlink() != 1 {
            return Err(format!(
                "reopened leaf '{}' is not regular file with nlink==1",
                source.leaf_name
            ));
        }

        let post_meta = source
            .file
            .metadata()
            .map_err(|error| format!("failed to restat original leaf descriptor: {}", error))?;
        if !clone_source_metadata_matches(&post_meta, &source.meta) {
            return Err(format!(
                "leaf '{}' metadata drifted during read on original descriptor",
                source.leaf_name
            ));
        }
        if !clone_source_metadata_matches(&reopen_meta, &source.meta) {
            return Err(format!(
                "reopened leaf '{}' metadata does not match captured descriptor",
                source.leaf_name
            ));
        }
        Ok(())
    }

    fn read_source_bytes(source: &CloneSource, max_bytes: usize) -> Result<Vec<u8>, String> {
        let input = &source.file;
        let mut handle = input.take((max_bytes as u64) + 1);
        let mut buf = Vec::with_capacity(std::cmp::min(source.meta.size as usize, max_bytes) + 1);
        handle
            .read_to_end(&mut buf)
            .map_err(|error| format!("failed to read leaf '{}': {}", source.leaf_name, error))?;
        if buf.len() > max_bytes {
            return Err(format!(
                "leaf '{}' content exceeds max_bytes limit {}",
                source.leaf_name, max_bytes
            ));
        }
        if buf.len() as u64 != source.meta.size {
            return Err(format!(
                "leaf '{}' metadata drifted during read on original descriptor",
                source.leaf_name
            ));
        }
        Ok(buf)
    }

    fn copy_source_bytes(
        source: &CloneSource,
        output: &mut File,
        max_bytes: usize,
    ) -> Result<Option<String>, String> {
        use std::io::Write;
        let buf = read_source_bytes(source, max_bytes)?;
        #[cfg(feature = "study-public-inputs")]
        let digest = Some(crate::sha256::hex(&buf));
        #[cfg(not(feature = "study-public-inputs"))]
        let digest = None;
        output.write_all(&buf).map_err(|_| COMMAND_FAILED)?;
        Ok(digest)
    }

    /// Copy exactly the captured size. Explicit offsets keep the source
    /// descriptor at byte zero if a partial kernel copy has to fall back.
    #[cfg(all(target_os = "linux", not(feature = "study-public-inputs")))]
    fn copy_source_via_kernel(
        source: &CloneSource,
        output: &mut File,
        max_bytes: usize,
        mut copy: impl FnMut(&File, &mut u64, &File, &mut u64, usize) -> rustix::io::Result<usize>,
    ) -> Result<Option<String>, String> {
        use std::io::Seek;

        let (mut start, mut end) = (0, 0);
        loop {
            let remaining = source.meta.size - start;
            let len = remaining.max(1) as usize;
            match copy(&source.file, &mut start, output, &mut end, len) {
                Ok(0) if remaining == 0 => return Ok(None),
                Ok(n) if n > 0 && remaining != 0 => continue,
                Ok(_) => {
                    return Err(format!(
                        "leaf '{}' metadata drifted during read on original descriptor",
                        source.leaf_name
                    ));
                }
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => {
                    output.set_len(0).map_err(|_| COMMAND_FAILED)?;
                    output
                        .seek(std::io::SeekFrom::Start(0))
                        .map_err(|_| COMMAND_FAILED)?;
                    return copy_source_bytes(source, output, max_bytes);
                }
            }
        }
    }

    fn pinned_source_digest(
        source: &CloneSource,
        max_bytes: usize,
    ) -> Result<Option<String>, String> {
        #[cfg(feature = "study-public-inputs")]
        {
            let bytes = read_source_bytes(source, max_bytes)?;
            return Ok(Some(crate::sha256::hex(&bytes)));
        }
        #[cfg(not(feature = "study-public-inputs"))]
        {
            let _ = (source, max_bytes);
            Ok(None)
        }
    }

    #[cfg(target_os = "linux")]
    fn reflink_clone_linux(source: &File, output: &File) -> Result<(), rustix::io::Errno> {
        // Linux FICLONE, `_IOW(0x94, 9, int)`: the integer argument is the
        // source descriptor. rustix does not expose a dedicated safe wrapper
        // in the locked 1.1.6 API, but its ioctl::IntegerSetter expresses the
        // integer-argument calling convention without adding libc or a child
        // process. Both descriptors remain alive for the duration of the call.
        const FICLONE: rustix::ioctl::Opcode = rustix::ioctl::opcode::write::<i32>(0x94, 9);
        let control = unsafe {
            rustix::ioctl::IntegerSetter::<FICLONE>::new_usize(source.as_raw_fd() as usize)
        };
        unsafe { rustix::ioctl::ioctl(output, control) }
    }

    #[cfg(target_os = "linux")]
    fn copy_source_data(
        source: &CloneSource,
        target: &Path,
        mode: u32,
        max_bytes: usize,
    ) -> Result<(bool, Option<String>), String> {
        use std::io::Seek;
        use std::os::unix::fs::PermissionsExt;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(target)
            .map_err(|_| COMMAND_FAILED)?;
        let cloned = reflink_clone_linux(&source.file, &output).is_ok()
            && output
                .metadata()
                .map(|meta| meta.len() == source.meta.size)
                .unwrap_or(false);
        // Every clone failure, expected or unexpected, falls back to the
        // regular byte copy for this file: clone support must never narrow
        // the set of trees that copy_check_tree can copy.
        let digest = if cloned {
            pinned_source_digest(source, max_bytes)?
        } else {
            output.set_len(0).map_err(|_| COMMAND_FAILED)?;
            output
                .seek(std::io::SeekFrom::Start(0))
                .map_err(|_| COMMAND_FAILED)?;
            #[cfg(feature = "study-public-inputs")]
            {
                copy_source_bytes(source, &mut output, max_bytes)?
            }
            #[cfg(not(feature = "study-public-inputs"))]
            {
                copy_source_via_kernel(
                    source,
                    &mut output,
                    max_bytes,
                    |input, start, dest, end, len| {
                        rustix::fs::copy_file_range(input, Some(start), dest, Some(end), len)
                    },
                )?
            }
        };
        output
            .set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|_| COMMAND_FAILED)?;
        Ok((cloned, digest))
    }

    #[cfg(target_os = "macos")]
    fn copy_source_data(
        source: &CloneSource,
        target: &Path,
        mode: u32,
        max_bytes: usize,
    ) -> Result<(bool, Option<String>), String> {
        use std::os::unix::fs::PermissionsExt;
        let parent_path = target.parent().ok_or(COMMAND_FAILED)?;
        let leaf = target
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(COMMAND_FAILED)?;
        let parent_flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::CLOEXEC;
        let parent = rustix::fs::open(parent_path, parent_flags, rustix::fs::Mode::empty())
            .map_err(|_| COMMAND_FAILED)?;
        let existed = fs::symlink_metadata(target).is_ok();
        let mut clone_created = false;
        let mut cloned_file = None;
        if !existed {
            if rustix::fs::fclonefileat(
                &source.file,
                &parent,
                leaf,
                rustix::fs::CloneFlags::empty(),
            )
            .is_ok()
            {
                clone_created = true;
                let open_flags = rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::CLOEXEC;
                if let Ok(fd) =
                    rustix::fs::openat(&parent, leaf, open_flags, rustix::fs::Mode::empty())
                {
                    let file = File::from(fd);
                    if file
                        .metadata()
                        .map(|meta| meta.len() == source.meta.size)
                        .unwrap_or(false)
                    {
                        cloned_file = Some(file);
                    }
                }
            }
            if clone_created && cloned_file.is_none() && fs::symlink_metadata(target).is_ok() {
                fs::remove_file(target).map_err(|_| COMMAND_FAILED)?;
            }
        }
        if let Some(output) = cloned_file {
            let digest = pinned_source_digest(source, max_bytes)?;
            output
                .set_permissions(fs::Permissions::from_mode(mode))
                .map_err(|_| COMMAND_FAILED)?;
            return Ok((true, digest));
        }

        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(target)
            .map_err(|_| COMMAND_FAILED)?;
        let digest = copy_source_bytes(source, &mut output, max_bytes)?;
        output
            .set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|_| COMMAND_FAILED)?;
        Ok((false, digest))
    }

    fn copy_check_file(
        root: &crate::native_fs::Root,
        relative: &str,
        target: &Path,
        bytes: &mut usize,
    ) -> Result<bool, String> {
        const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
        root.verify_visible_root()?;
        let source = open_clone_source(root, relative, MAX_FILE_BYTES)?.ok_or(COMMAND_FAILED)?;
        *bytes += source.meta.size as usize;
        if *bytes > 32 * 1024 * 1024 {
            return Err(COMMAND_FAILED.into());
        }
        let mode = if source.meta.permission_mode & 0o111 == 0 {
            0o600
        } else {
            0o700
        };
        let (cloned, digest) = copy_source_data(&source, target, mode, MAX_FILE_BYTES)?;
        verify_clone_source(root, &source)?;
        root.verify_visible_root()?;
        #[cfg(feature = "study-public-inputs")]
        crate::contract::verify_study_public_input(relative, &digest.ok_or(COMMAND_FAILED)?)?;
        #[cfg(not(feature = "study-public-inputs"))]
        let _ = digest;
        Ok(cloned)
    }

    fn copy_check_tree(
        root: &crate::native_fs::Root,
        source: &Path,
        destination: &Path,
        bytes: &mut usize,
        entries: &mut usize,
        cancel: &std::sync::atomic::AtomicBool,
        deadline: crate::model_client::Deadline,
    ) -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt;
        for entry in fs::read_dir(root.path.join(source)).map_err(|_| COMMAND_FAILED)? {
            check_execution(cancel, deadline)?;
            let entry = entry.map_err(|_| COMMAND_FAILED)?;
            let kind = entry.file_type().map_err(|_| COMMAND_FAILED)?;
            let relative = source.join(entry.file_name());
            let target = destination.join(&relative);
            *entries += 1;
            if *entries > 8192 {
                return Err(COMMAND_FAILED.into());
            }
            if kind.is_dir() {
                let held = crate::native_fs::Root::open(&root.path.join(&relative))?;
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(target)
                    .map_err(|_| COMMAND_FAILED)?;
                copy_check_tree(
                    root,
                    &relative,
                    destination,
                    bytes,
                    entries,
                    cancel,
                    deadline,
                )?;
                held.verify_visible_root()?;
            } else if kind.is_file() {
                let name = relative.to_str().ok_or(COMMAND_FAILED)?;
                if copy_check_file(root, name, &target, bytes)? {
                    record_cow_clone();
                }
            } else {
                return Err(COMMAND_FAILED.into());
            }
        }
        root.verify_visible_root()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn execute_until_macos_native(
        row: &PolicyRow,
        paths: &CommandPaths,
        cancel: &std::sync::atomic::AtomicBool,
        deadline: crate::model_client::Deadline,
    ) -> Result<CommandReceipt, String> {
        check_execution(cancel, deadline)?;
        let mut plan = crate::command_spec::prepare(row, paths)?;

        if plan.profile.matches("(allow process-fork)").count() != 1 {
            return Err(crate::command_spec::INVALID_COMMAND.to_string());
        }
        plan.profile = plan
            .profile
            .replacen("(allow process-fork)", "(deny process-fork)", 1);

        // Roots verified before probe
        plan.verify_roots()?;

        // Sandbox backend availability probe BEFORE TARGET
        probe_sandbox_backend(&plan, cancel, deadline)?;
        check_execution(cancel, deadline)?;

        // Roots verified after probe and before real spawn
        plan.verify_roots()?;

        use std::os::unix::fs::DirBuilderExt;
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let copy_path = plan
            .scratch
            .join(format!(".check-{}-{sequence}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&copy_path)
            .map_err(|_| COMMAND_FAILED)?;
        let copy = DisposableCheckTree(copy_path);
        let (mut bytes, mut entries) = (0, 0);
        copy_check_tree(
            &plan.workspace_root,
            Path::new(""),
            &copy.0,
            &mut bytes,
            &mut entries,
            cancel,
            deadline,
        )?;
        let cwd = crate::native_fs::Root::open(
            &copy
                .0
                .join(&row.cwd)
                .canonicalize()
                .map_err(|_| COMMAND_FAILED)?,
        )?;

        // Create exclusive scratch output files
        let (stdout_path, mut stdout_file) = create_exclusive_output_file(&plan.scratch, "stdout")?;
        let (stderr_path, mut stderr_file) =
            match create_exclusive_output_file(&plan.scratch, "stderr") {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stdout_path,
                        &stdout_file,
                    );
                    return Err(e);
                }
            };

        let stdout_write_handle = match stdout_file.try_clone() {
            Ok(h) => h,
            Err(e) => {
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(format!("{}: {}", COMMAND_FAILED, e));
            }
        };

        let stderr_write_handle = match stderr_file.try_clone() {
            Ok(h) => h,
            Err(e) => {
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(format!("{}: {}", COMMAND_FAILED, e));
            }
        };

        // Spawn target command
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.arg("-p")
            .arg(&plan.profile)
            .arg(&plan.executable)
            .args(&plan.arguments);
        cmd.env_clear();
        for (k, v) in &plan.environment {
            cmd.env(
                k,
                if k == "PYTHONPATH" {
                    copy.0.as_os_str()
                } else {
                    v.as_ref()
                },
            );
        }
        cmd.env("SKY_SEALED_WORKSPACE", &paths.workspace);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::from(stdout_write_handle));
        cmd.stderr(Stdio::from(stderr_write_handle));
        cmd.process_group(0);

        // Output is bounded by the capture files' combined-size monitoring
        // below, never by a process-wide file-size limit: legitimate check
        // artifacts (cargo build outputs, dependency archives) may exceed the
        // output cap, exactly like the Python runtime, which never applies
        // RLIMIT_FSIZE and bounds only captured output and snapshot sizes.
        let cwd_fd = cwd.fd.as_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                if fchdir(cwd_fd) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        // Roots verified before spawn
        if let Err(e) = plan
            .verify_roots()
            .and_then(|_| cwd.verify_visible_root())
            .and_then(|_| check_execution(cancel, deadline))
        {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(e);
        }

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(format!("{}: {}", COMMAND_FAILED, e));
            }
        };

        let mut waiter = ChildExit::start(child);
        let mut guard = ProcessGroupGuard::new(waiter.id());
        let start_time = Instant::now();
        let timeout_duration = Duration::from_secs(plan.timeout);

        let mut timed_out = false;
        let mut interrupted = None;
        let mut exit_status = None;

        while start_time.elapsed() < timeout_duration {
            if let Err(error) = check_execution(cancel, deadline) {
                interrupted = Some(error);
                break;
            }
            // Match the Python bootstrap: stop check descendants even
            // when the group leader exited normally, before releasing its PID.
            match waiter.wait_within(Duration::ZERO, || guard.kill_group()) {
                Ok(Some(status)) => {
                    exit_status = Some(status);
                    break;
                }
                Ok(None) => {
                    // Periodic poll under deadline: verify output metadata
                    use std::os::unix::fs::MetadataExt;
                    let meta_out = match stdout_file.metadata() {
                        Ok(m) => m,
                        Err(e) => {
                            let _ = stop_watched_child(&mut guard, &mut waiter);
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stdout_path,
                                &stdout_file,
                            );
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stderr_path,
                                &stderr_file,
                            );
                            return Err(format!("{}: {}", COMMAND_FAILED, e));
                        }
                    };
                    let meta_err = match stderr_file.metadata() {
                        Ok(m) => m,
                        Err(e) => {
                            let _ = stop_watched_child(&mut guard, &mut waiter);
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stdout_path,
                                &stdout_file,
                            );
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stderr_path,
                                &stderr_file,
                            );
                            return Err(format!("{}: {}", COMMAND_FAILED, e));
                        }
                    };
                    if !meta_out.file_type().is_file()
                        || meta_out.nlink() != 1
                        || !meta_err.file_type().is_file()
                        || meta_err.nlink() != 1
                    {
                        let _ = stop_watched_child(&mut guard, &mut waiter);
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stdout_path,
                            &stdout_file,
                        );
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stderr_path,
                            &stderr_file,
                        );
                        return Err(format!("{}: invalid output metadata", COMMAND_FAILED));
                    }
                    let total_bytes = match meta_out.len().checked_add(meta_err.len()) {
                        Some(sum) => sum,
                        None => {
                            let _ = stop_watched_child(&mut guard, &mut waiter);
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stdout_path,
                                &stdout_file,
                            );
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stderr_path,
                                &stderr_file,
                            );
                            return Err(OUTPUT_LIMIT.to_string());
                        }
                    };
                    if total_bytes > MAX_TOTAL_OUTPUT_BYTES {
                        let _ = stop_watched_child(&mut guard, &mut waiter);
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stdout_path,
                            &stdout_file,
                        );
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stderr_path,
                            &stderr_file,
                        );
                        return Err(OUTPUT_LIMIT.to_string());
                    }
                    // Exit-aware wait replacing the 20 ms poll sleep: same
                    // monitoring cadence, immediate wake on child exit.
                    match waiter.wait_within(Duration::from_millis(20), || guard.kill_group()) {
                        Ok(Some(status)) => {
                            exit_status = Some(status);
                            break;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = stop_watched_child(&mut guard, &mut waiter);
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stdout_path,
                                &stdout_file,
                            );
                            let _ = remove_exclusive_output_file(
                                &plan.scratch_root,
                                &stderr_path,
                                &stderr_file,
                            );
                            return Err(format!("{}: {}", COMMAND_FAILED, e));
                        }
                    }
                }
                Err(e) => {
                    let _ = stop_watched_child(&mut guard, &mut waiter);
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stdout_path,
                        &stdout_file,
                    );
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stderr_path,
                        &stderr_file,
                    );
                    return Err(format!("{}: {}", COMMAND_FAILED, e));
                }
            }
        }

        if exit_status.is_none() {
            // Timeout row timeout -> kill only -OWN childpid SIGKILL 9, wait/reap
            timed_out = interrupted.is_none();
            match stop_watched_child(&mut guard, &mut waiter) {
                Ok(s) => exit_status = Some(s),
                Err(e) => {
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stdout_path,
                        &stdout_file,
                    );
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stderr_path,
                        &stderr_file,
                    );
                    return Err(format!("{}: {}", COMMAND_FAILED, e));
                }
            }
        }

        let wall_seconds = start_time.elapsed().as_secs_f64();

        // Verify Plan roots at end
        if let Err(e) = plan.verify_roots() {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(e);
        }

        // Verify output metadata: ordinary, nlink 1, combined <= 16MiB
        use std::os::unix::fs::MetadataExt;
        let meta_out = match stdout_file.metadata() {
            Ok(m) => m,
            Err(e) => {
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(format!("{}: {}", COMMAND_FAILED, e));
            }
        };
        let meta_err = match stderr_file.metadata() {
            Ok(m) => m,
            Err(e) => {
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(format!("{}: {}", COMMAND_FAILED, e));
            }
        };

        if !meta_out.file_type().is_file()
            || meta_out.nlink() != 1
            || !meta_err.file_type().is_file()
            || meta_err.nlink() != 1
        {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(format!("{}: invalid output metadata", COMMAND_FAILED));
        }

        if meta_out.len() + meta_err.len() > MAX_TOTAL_OUTPUT_BYTES {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(OUTPUT_LIMIT.to_string());
        }

        // Read bounded bytes
        let (raw_stdout, trunc_out_bytes) =
            match read_bounded_output(&mut stdout_file, MAX_TOTAL_OUTPUT_BYTES as usize) {
                Ok(res) => res,
                Err(e) => {
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stdout_path,
                        &stdout_file,
                    );
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stderr_path,
                        &stderr_file,
                    );
                    return Err(e);
                }
            };

        let remaining_limit = (MAX_TOTAL_OUTPUT_BYTES as usize).saturating_sub(raw_stdout.len());
        let (raw_stderr, trunc_err_bytes) =
            match read_bounded_output(&mut stderr_file, remaining_limit) {
                Ok(res) => res,
                Err(e) => {
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stdout_path,
                        &stdout_file,
                    );
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stderr_path,
                        &stderr_file,
                    );
                    return Err(e);
                }
            };

        // Cleanup output files after child group stopped, root identity checks; failclosed static error
        let rm_out = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
        let rm_err = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
        if let Err(e) = rm_out {
            let _ = rm_err;
            return Err(e);
        }
        if let Err(e) = rm_err {
            return Err(e);
        }

        if let Some(error) = interrupted {
            return Err(error);
        }
        check_execution(cancel, deadline)?;

        let (stdout_str, _) = truncate_unicode_lossy(&raw_stdout, MAX_UNICODE_CHARS);
        let (stderr_str, _) = truncate_unicode_lossy(&raw_stderr, MAX_UNICODE_CHARS);

        let output_truncated = trunc_out_bytes || trunc_err_bytes;

        let exit_code = exit_status.and_then(|s| s.code());

        Ok(CommandReceipt {
            exit_code,
            timed_out,
            wall_seconds,
            stdout: stdout_str,
            stderr: stderr_str,
            output_truncated,
        })
    }

    /// Host adapter for the draft launcher. Opt-in via SKY_HOST_CHECKS=1.
    /// Runs the sealed raw argv in a disposable copy, with no shell and no
    /// container engine. It exists so the non-native model backend can verify
    /// host checks without Docker or Podman. This is an unsandboxed draft path;
    /// macOS can opt into the core Seatbelt path instead.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn execute_until_host(
        row: &PolicyRow,
        paths: &CommandPaths,
        cancel: &std::sync::atomic::AtomicBool,
        deadline: crate::model_client::Deadline,
    ) -> Result<CommandReceipt, String> {
        check_execution(cancel, deadline)?;
        let workspace_root = crate::native_fs::Root::open(&paths.workspace)
            .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;
        workspace_root
            .verify_visible_root()
            .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;
        let scratch_root = crate::native_fs::Root::open(&paths.scratch)
            .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;
        scratch_root
            .verify_visible_root()
            .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;

        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        use std::os::unix::fs::DirBuilderExt;
        let dir = paths
            .scratch
            .join(format!(".sky_host_{}_{}", std::process::id(), seq));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let scratch = DisposableCheckTree(dir);
        let work_copy = scratch.0.join("work");
        fs::create_dir(&work_copy).map_err(|e| e.to_string())?;
        let (mut bytes, mut entries) = (0, 0);
        copy_check_tree(
            &workspace_root,
            Path::new(""),
            &work_copy,
            &mut bytes,
            &mut entries,
            cancel,
            deadline,
        )?;
        let cwd = if row.cwd == "." {
            work_copy.clone()
        } else {
            work_copy.join(&row.cwd)
        };
        if !cwd.is_dir() {
            return Err(format!("{COMMAND_FAILED}: check cwd does not exist"));
        }

        let home = scratch.0.join("home");
        fs::create_dir_all(&home).map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;
        let tmp = home.join("tmp");
        fs::create_dir_all(&tmp).map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;

        let python = match std::env::var_os("SKY_NATIVE_PYTHON") {
            Some(path) => checked_python(Path::new(&path))?.to_owned(),
            None => [
                "/opt/homebrew/bin/python3",
                "/usr/local/bin/python3",
                "/usr/bin/python3",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|path| checked_python(path).is_ok())
            .ok_or_else(|| format!("{COMMAND_FAILED}: python3 not found for host check"))?,
        };

        let (_, stdout_file) = create_exclusive_output_file(&scratch.0, "stdout")?;
        let (_, stderr_file) = create_exclusive_output_file(&scratch.0, "stderr")?;
        let mut stdout_read = stdout_file
            .try_clone()
            .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;
        let mut stderr_read = stderr_file
            .try_clone()
            .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;

        let mut cmd = Command::new(python);
        cmd.args(&row.argv[1..])
            .current_dir(&cwd)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", &home)
            .env("TMPDIR", &tmp)
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .process_group(0);

        // Bound output growth while the child runs, not just when reading
        // back. Like the Python runtime, no process-wide file-size limit is
        // applied: legitimate check artifacts may exceed the output cap, and
        // only captured stdout/stderr are bounded (combined, below).
        let started = Instant::now();
        let timeout = Duration::from_secs(row.timeout);
        let child = cmd.spawn().map_err(|e| format!("{COMMAND_FAILED}: {e}"))?;
        let mut waiter = ChildExit::start(child);
        let mut group = ProcessGroupGuard::new(waiter.id());
        let mut timed_out = false;
        let status = loop {
            if let Err(error) = check_execution(cancel, deadline) {
                let _ = stop_watched_child(&mut group, &mut waiter);
                return Err(error);
            }
            if started.elapsed() >= timeout {
                timed_out = true;
                let _ = stop_watched_child(&mut group, &mut waiter);
                break None;
            }
            // stdout and stderr share one combined cap, exactly like
            // the macOS native path: a runaway writer is stopped while
            // it runs, not just measured after the fact.
            let out_len = stdout_read
                .metadata()
                .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?
                .len();
            let err_len = stderr_read
                .metadata()
                .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?
                .len();
            if out_len
                .checked_add(err_len)
                .is_none_or(|total| total > MAX_TOTAL_OUTPUT_BYTES)
            {
                let _ = stop_watched_child(&mut group, &mut waiter);
                return Err(OUTPUT_LIMIT.to_string());
            }
            // Exit-aware wait in place of the 20 ms poll sleep: the output
            // monitoring cadence is unchanged. Stop descendants before
            // releasing the group leader's PID even on a normal exit.
            if let Some(status) = waiter
                .wait_within(Duration::from_millis(20), || group.kill_group())
                .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?
            {
                break Some(status);
            }
        };
        // Deterministic over-cap disposition: captured sizes are monotonic, so
        // the final measurement is exact even when a fast writer finished
        // before the 20 ms poll could notice. Timeout classification takes
        // precedence, matching the Python runtime's reason ordering.
        if !timed_out {
            let final_out = stdout_read
                .metadata()
                .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?
                .len();
            let final_err = stderr_read
                .metadata()
                .map_err(|e| format!("{COMMAND_FAILED}: {e}"))?
                .len();
            if final_out
                .checked_add(final_err)
                .is_none_or(|total| total > MAX_TOTAL_OUTPUT_BYTES)
            {
                return Err(OUTPUT_LIMIT.to_string());
            }
        }
        let (stdout_bytes, out_truncated) =
            read_bounded_output(&mut stdout_read, MAX_TOTAL_OUTPUT_BYTES as usize)?;
        let remaining_limit = (MAX_TOTAL_OUTPUT_BYTES as usize).saturating_sub(stdout_bytes.len());
        let (stderr_bytes, err_truncated) = read_bounded_output(&mut stderr_read, remaining_limit)?;
        let (stdout, _) = truncate_unicode_lossy(&stdout_bytes, MAX_UNICODE_CHARS);
        let (stderr, _) = truncate_unicode_lossy(&stderr_bytes, MAX_UNICODE_CHARS);
        Ok(CommandReceipt {
            exit_code: status.and_then(|s| s.code()),
            timed_out,
            wall_seconds: started.elapsed().as_secs_f64(),
            stdout,
            stderr,
            output_truncated: out_truncated || err_truncated,
        })
    }

    #[cfg(test)]
    mod copy_tests {
        use super::*;
        use std::io::Write;

        fn test_root(prefix: &str) -> PathBuf {
            let base = std::env::var_os("SKY_COPY_TEST_BASE")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = base.join(format!("sky_{prefix}_{}_{}", std::process::id(), unique));
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn copy_tree(master: &Path, copy: &Path) -> Result<(), String> {
            fs::create_dir(copy).unwrap();
            let root = crate::native_fs::Root::open(&master.canonicalize().unwrap()).unwrap();
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let (mut bytes, mut entries) = (0usize, 0usize);
            copy_check_tree(
                &root,
                Path::new(""),
                copy,
                &mut bytes,
                &mut entries,
                &cancel,
                crate::model_client::Deadline::Unlimited,
            )
        }

        #[cfg(all(target_os = "linux", not(feature = "study-public-inputs")))]
        #[test]
        fn partial_kernel_copy_falls_back_to_the_whole_source() {
            use std::os::unix::fs::FileExt;

            let base = DisposableCheckTree(test_root("copy_kernel_fallback"));
            let original = b"complete check input";
            fs::write(base.0.join("input.txt"), original).unwrap();
            let root = crate::native_fs::Root::open(&base.0.canonicalize().unwrap()).unwrap();
            let source = open_clone_source(&root, "input.txt", original.len())
                .unwrap()
                .unwrap();
            let target = base.0.join("output.txt");
            let mut output = File::create(&target).unwrap();
            let mut calls = 0;
            copy_source_via_kernel(
                &source,
                &mut output,
                original.len(),
                |input, start, dest, end, _| {
                    calls += 1;
                    if calls == 2 {
                        assert_eq!((*start, *end), (4, 4));
                        return Err(rustix::io::Errno::IO);
                    }
                    let mut prefix = [0; 4];
                    input.read_exact_at(&mut prefix, *start).unwrap();
                    dest.write_all_at(&prefix, *end).unwrap();
                    *start += prefix.len() as u64;
                    *end += prefix.len() as u64;
                    Ok(prefix.len())
                },
            )
            .unwrap();
            assert_eq!(calls, 2);
            assert_eq!(fs::read(target).unwrap(), original);
        }

        #[test]
        fn copy_check_tree_isolates_cow_writes() {
            use std::os::unix::fs::PermissionsExt;
            let base = test_root("copy_isolation");
            let master = base.join("master");
            let nested = master.join("nested");
            fs::create_dir_all(&nested).unwrap();
            let original = vec![b'm'; 4096];
            fs::write(nested.join("inplace.bin"), &original).unwrap();
            fs::set_permissions(
                nested.join("inplace.bin"),
                fs::Permissions::from_mode(0o751),
            )
            .unwrap();
            fs::write(master.join("plain.txt"), b"plain").unwrap();
            fs::write(master.join("empty.bin"), b"").unwrap();

            let copy = base.join("copy");
            let before = COW_CLONES.load(Ordering::Relaxed);
            copy_tree(&master, &copy).unwrap();
            assert_eq!(fs::read(copy.join("nested/inplace.bin")).unwrap(), original);
            assert_eq!(fs::read(copy.join("plain.txt")).unwrap(), b"plain");
            assert_eq!(fs::read(copy.join("empty.bin")).unwrap(), b"");
            assert_eq!(
                fs::metadata(copy.join("nested/inplace.bin"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(copy.join("plain.txt"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );

            let replacement = vec![b'x'; original.len()];
            let mut copied = OpenOptions::new()
                .write(true)
                .open(copy.join("nested/inplace.bin"))
                .unwrap();
            copied.write_all(&replacement).unwrap();
            drop(copied);
            assert_eq!(fs::read(nested.join("inplace.bin")).unwrap(), original);
            assert_eq!(
                fs::read(copy.join("nested/inplace.bin")).unwrap(),
                replacement
            );

            let reflinked = COW_CLONES.load(Ordering::Relaxed) > before;
            eprintln!("copy_check_tree reflink exercised on this machine: {reflinked}");
            let _ = fs::remove_dir_all(&base);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn ficlone_ioctl_probe_is_well_formed() {
            let base = test_root("copy_ficlone_probe");
            let source_path = base.join("source.bin");
            let target_path = base.join("target.bin");
            fs::write(&source_path, b"probe-data").unwrap();
            let source = File::open(&source_path).unwrap();
            let target = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target_path)
                .unwrap();
            match reflink_clone_linux(&source, &target) {
                Ok(()) => assert_eq!(fs::read(&target_path).unwrap(), b"probe-data"),
                Err(error) => {
                    eprintln!("FICLONE probe error on this machine: {error}");
                    assert_ne!(error, rustix::io::Errno::BADF);
                    assert_ne!(error, rustix::io::Errno::NOTTY);
                }
            }
            let _ = fs::remove_dir_all(&base);
        }

        #[test]
        fn copy_check_tree_rejects_hardlinks_and_symlinks() {
            let base = test_root("copy_links");
            let hard_master = base.join("hard-master");
            fs::create_dir_all(&hard_master).unwrap();
            let original = hard_master.join("original.txt");
            fs::write(&original, b"hardlinked").unwrap();
            fs::hard_link(&original, hard_master.join("alias.txt")).unwrap();
            assert!(copy_tree(&hard_master, &base.join("hard-copy")).is_err());

            let sym_master = base.join("sym-master");
            fs::create_dir_all(&sym_master).unwrap();
            fs::write(sym_master.join("real.txt"), b"real").unwrap();
            std::os::unix::fs::symlink("real.txt", sym_master.join("link.txt")).unwrap();
            assert!(copy_tree(&sym_master, &base.join("sym-copy")).is_err());
            let _ = fs::remove_dir_all(&base);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_unicode_lossy_helper() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use study_impl::truncate_unicode_lossy;
            let normal = "hello world".as_bytes();
            let (res, trunc) = truncate_unicode_lossy(normal, 5);
            assert_eq!(res, "hello");
            assert!(trunc);

            let invalid_utf8 = b"hello\xFF\xFEworld";
            let (res_inv, trunc_inv) = truncate_unicode_lossy(invalid_utf8, 100);
            assert!(res_inv.contains('\u{FFFD}'));
            assert!(!trunc_inv);

            let unicode_sample = "Привет, мир! 🚀".as_bytes();
            let (res_u, trunc_u) = truncate_unicode_lossy(unicode_sample, 7);
            assert_eq!(res_u, "Привет,");
            assert!(trunc_u);
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod truncate_unicode_lossy_tests {
    use super::study_impl::truncate_unicode_lossy;

    // Byte-for-byte copy of the pre-optimization implementation. Keeping the
    // oracle in the test makes the bounded scan prove exact output equality
    // instead of merely approximating it.
    fn legacy_truncate_unicode_lossy(bytes: &[u8], max_chars: usize) -> (String, bool) {
        let s = String::from_utf8_lossy(bytes);
        let char_count = s.chars().count();
        if char_count <= max_chars {
            (s.into_owned(), false)
        } else {
            let truncated_s: String = s.chars().take(max_chars).collect();
            (truncated_s, true)
        }
    }

    fn assert_matches_legacy(bytes: &[u8], cap: usize) {
        assert_eq!(
            truncate_unicode_lossy(bytes, cap),
            legacy_truncate_unicode_lossy(bytes, cap),
            "cap {cap}, bytes {bytes:02x?}",
        );
    }

    fn assert_cap_matrix(bytes: &[u8], highest_cap: usize) {
        for cap in 0..=highest_cap {
            assert_matches_legacy(bytes, cap);
        }
    }

    #[test]
    fn ascii_shorter_exact_and_over_cap_match_legacy() {
        for input in [
            &b""[..],
            &b"a"[..],
            &b"hello world"[..],
            &b"ascii exact"[..],
        ] {
            assert_cap_matrix(input, input.len() + 2);
        }

        let long_ascii = vec![b'x'; 100_000];
        for cap in [0, 1, 11, 12, 999, 12_000] {
            assert_matches_legacy(&long_ascii, cap);
        }
    }

    #[test]
    fn multibyte_boundary_positions_match_legacy() {
        let mixed = "aé€😀bъ漢🦀e\u{301}".repeat(24);
        assert_cap_matrix(mixed.as_bytes(), mixed.chars().count() + 2);

        for input in [
            "é".repeat(80),
            "€".repeat(80),
            "😀".repeat(80),
            "Привет, мир! 🚀".repeat(8),
        ] {
            assert_cap_matrix(input.as_bytes(), input.chars().count() + 2);
        }

        let long_four_byte = "😀".repeat(20_000);
        for cap in [0, 1, 2, 999, 12_000] {
            assert_matches_legacy(long_four_byte.as_bytes(), cap);
        }
    }

    #[test]
    fn invalid_utf8_and_truncated_sequences_match_legacy() {
        let atoms: &[&[u8]] = &[
            &[0xff],
            &[0x80],
            &[0xc2],
            &[0xc2, b'a'],
            &[0xe0, 0x80, b'a'],
            &[0xe1, 0x80],
            &[0xe1, 0x80, b'a'],
            &[0xed, 0xa0, 0x80],
            &[0xf0, 0x9f, 0x9a],
            &[0xf0, 0x9f, 0x9a, b'a'],
            &[0xf4, 0x90, 0x80, 0x80],
            b"hello\xfffeworld",
        ];
        for atom in atoms {
            let mut repeated = Vec::new();
            for _ in 0..24 {
                repeated.extend_from_slice(atom);
            }
            assert_cap_matrix(atom, 16);
            assert_cap_matrix(&repeated, 32);
        }
    }

    #[test]
    fn deterministic_byte_matrix_matches_legacy() {
        let mut seed = 0x1234_5678_9abc_defu64;
        let mut next_byte = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let selector = (seed % 100) as u8;
            let value = match selector {
                0..=39 => b'a' + (seed % 26) as u8,
                40..=59 => 0x80 + (seed % 0x40) as u8,
                60..=74 => 0xc0 + (seed % 0x40) as u8,
                75..=89 => 0xe0 + (seed % 0x10) as u8,
                90..=97 => 0xf0 + (seed % 0x08) as u8,
                _ => seed as u8,
            };
            seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
            value
        };

        for len in [0usize, 1, 2, 3, 4, 5, 8, 16, 32, 64, 128, 256] {
            for _case in 0..64 {
                let bytes: Vec<u8> = (0..len).map(|_| next_byte()).collect();
                for cap in [0, 1, 2, 3, 4, 5, 7, 8, 15, 16, 31] {
                    assert_matches_legacy(&bytes, cap);
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
#[path = "command_windows.rs"]
mod windows_impl;
#[cfg(target_os = "windows")]
pub use windows_impl::{execute, execute_until};
