use crate::store::{lookup_check_cache, store_check_cache};
use crate::types::{CheckResult, SkyError, SkyResult};
use crate::workspace::check_cache_key;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn run_process_with_timeout(
    mut cmd: Command,
    timeout_ms: u64,
) -> SkyResult<(i64, bool, u64, String, String)> {
    let start = Instant::now();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| SkyError::Io(format!("failed to spawn process: {e}")))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe.take() {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe.take() {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = if timeout_ms > 0 {
        Some(start + Duration::from_millis(timeout_ms))
    } else {
        None
    };

    let mut timed_out = false;
    let mut poll_ms = 1u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if let Some(dl) = deadline
                    && Instant::now() >= dl
                {
                    timed_out = true;
                    let _ = child.kill();
                    break child
                        .wait()
                        .map_err(|e| SkyError::Io(format!("wait after kill: {e}")))?;
                }
                std::thread::sleep(Duration::from_millis(poll_ms));
                poll_ms = (poll_ms * 2).min(5);
            }
            Err(e) => return Err(SkyError::Io(format!("try_wait: {e}"))),
        }
    };

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    let exit_code = if timed_out {
        -1
    } else {
        status.code().map(i64::from).unwrap_or(-1)
    };
    Ok((exit_code, timed_out, elapsed_ms, stdout, stderr))
}

pub fn run_check(
    id: &str,
    command: &str,
    cwd: &Path,
    timeout_ms: u64,
    enable_sandbox: bool,
) -> SkyResult<CheckResult> {
    // Fast path: pre-warmed persistent Python 3 daemon (~1-3ms vs ~75ms cold interpreter spawn)
    if !enable_sandbox
        && let Some((pypath, code)) = crate::warm_py::parse_inline_python_check(command)
        && let Ok((exit_code, elapsed_ms, stdout, stderr)) =
            crate::warm_py::run_warm_python(&code, cwd, &pypath)
    {
        return Ok(CheckResult {
            id: id.to_string(),
            command: command.to_string(),
            exit_code,
            passed: exit_code == 0,
            timed_out: false,
            elapsed_ms,
            stdout,
            stderr,
        });
    }

    let mut cmd = if enable_sandbox && cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.arg("-p")
            .arg("(version 1)(allow default)(deny network*)")
            .arg("/bin/sh")
            .arg("-c")
            .arg(command);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(command);
        c
    };
    cmd.current_dir(cwd).env("PYTHONDONTWRITEBYTECODE", "1");

    let (exit_code, timed_out, elapsed_ms, stdout, stderr) =
        run_process_with_timeout(cmd, timeout_ms)?;
    let passed = !timed_out && exit_code == 0;
    Ok(CheckResult {
        id: id.to_string(),
        command: command.to_string(),
        exit_code,
        passed,
        timed_out,
        elapsed_ms,
        stdout,
        stderr,
    })
}

/// Executes a short sandboxed Python 3 computation snippet in `cwd` (no network on macOS).
pub fn run_compute_python(
    code: &str,
    cwd: &Path,
    timeout_ms: u64,
    enable_sandbox: bool,
) -> SkyResult<(bool, String, String, u64)> {
    if !enable_sandbox
        && let Ok((exit_code, elapsed_ms, stdout, stderr)) =
            crate::warm_py::run_warm_python(code, cwd, "")
    {
        return Ok((exit_code == 0, stdout, stderr, elapsed_ms));
    }
    let mut cmd = if enable_sandbox && cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.arg("-p")
            .arg("(version 1)(allow default)(deny network*)")
            .arg("python3")
            .arg("-B")
            .arg("-c")
            .arg(code);
        c
    } else {
        let mut c = Command::new("python3");
        c.arg("-B").arg("-c").arg(code);
        c
    };
    cmd.current_dir(cwd).env("PYTHONDONTWRITEBYTECODE", "1");
    let (exit_code, timed_out, elapsed_ms, stdout, stderr) =
        run_process_with_timeout(cmd, timeout_ms)?;
    Ok((!timed_out && exit_code == 0, stdout, stderr, elapsed_ms))
}

pub fn run_all_checks_sequential(
    checks: &[String],
    cwd: &Path,
    timeout_ms: u64,
    enable_sandbox: bool,
) -> SkyResult<Vec<CheckResult>> {
    let mut out = Vec::with_capacity(checks.len());
    for (i, cmd) in checks.iter().enumerate() {
        out.push(run_check(
            &format!("check_{}", i + 1),
            cmd,
            cwd,
            timeout_ms,
            enable_sandbox,
        )?);
    }
    Ok(out)
}

/// Runs multiple verification checks concurrently via `std::thread::scope`, preserving order.
pub fn run_all_checks_parallel(
    checks: &[String],
    cwd: &Path,
    timeout_ms: u64,
    enable_sandbox: bool,
) -> SkyResult<Vec<CheckResult>> {
    if checks.len() <= 1 {
        return run_all_checks_sequential(checks, cwd, timeout_ms, enable_sandbox);
    }
    std::thread::scope(|s| {
        let handles: Vec<_> = checks
            .iter()
            .enumerate()
            .map(|(i, cmd)| {
                s.spawn(move || {
                    run_check(
                        &format!("check_{}", i + 1),
                        cmd,
                        cwd,
                        timeout_ms,
                        enable_sandbox,
                    )
                })
            })
            .collect();
        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            let res = h
                .join()
                .map_err(|_| SkyError::Io("check worker thread panicked".into()))??;
            out.push(res);
        }
        Ok(out)
    })
}

pub fn run_checks_cached(
    checks: &[String],
    cwd: &Path,
    timeout_ms: u64,
    enable_sandbox: bool,
    workspace_fp: &str,
    db_path: &Path,
    now_ns: u64,
) -> SkyResult<(Vec<CheckResult>, u64)> {
    let mut cached_slots: Vec<Option<CheckResult>> = Vec::with_capacity(checks.len());
    let mut missing_cmds: Vec<String> = Vec::new();
    let mut missing_positions: Vec<usize> = Vec::new();
    let mut hits = 0u64;

    for (i, cmd) in checks.iter().enumerate() {
        let key = check_cache_key(cmd, workspace_fp);
        if let Ok(Some(hit)) = lookup_check_cache(db_path, &key) {
            cached_slots.push(Some(hit));
            hits += 1;
        } else {
            cached_slots.push(None);
            missing_cmds.push(cmd.clone());
            missing_positions.push(i);
        }
    }

    let fresh = if missing_cmds.is_empty() {
        Vec::new()
    } else {
        run_all_checks_parallel(&missing_cmds, cwd, timeout_ms, enable_sandbox)?
    };

    for (k, res) in fresh.iter().enumerate() {
        let pos = missing_positions[k];
        let key = check_cache_key(&checks[pos], workspace_fp);
        let _ = store_check_cache(db_path, &key, res, now_ns);
    }

    let mut out = Vec::with_capacity(checks.len());
    let mut fresh_iter = fresh.into_iter();
    for (i, slot) in cached_slots.into_iter().enumerate() {
        let mut r = match slot {
            Some(mut c) => {
                c.elapsed_ms = 0;
                c
            }
            None => fresh_iter.next().unwrap(),
        };
        r.id = format!("check_{}", i + 1);
        out.push(r);
    }
    Ok((out, hits))
}

pub fn all_checks_passed(results: &[CheckResult]) -> bool {
    !results.is_empty() && results.iter().all(|r| r.passed)
}
