// SPDX-License-Identifier: MPL-2.0
// Windows-native agent transport to one fixed operator-owned OCI helper.
// Untrusted command code executes only in the helper's Linux container.
use super::*;
use crate::json::{JsonValue as J, parse, stringify};
use crate::model_client::Deadline;
use crate::native_fs::Root;
use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

const STUDY_ROOT: &str = r"C:\Users\tim11\source\repos\Sky-Windows-v351-native";
const PYTHON: &str = r"C:\Users\tim11\AppData\Local\Programs\Python\Python313\python.exe";
const HELPER: &str =
    r"C:\Users\tim11\source\repos\Sky-Windows-v351-native\research\candidate-cleanup-v354-r1\sky_oci_command.py";
// These pins are updated only with the separate operator-reviewed Windows runtime.
const RUNTIME_PINS: &[(&str, &str)] = &[
    (
        "sky_oci_command.py",
        "35be1f3eed8919c9e40b80015d9044fc9e505e7c19d66405cdff6b708506cbaf",
    ),
    (
        "oci_environment.py",
        "ce4440316b0dcab0980c193661be0644a166673747fde754282b0036ad577652",
    ),
    (
        "profile.json",
        "4c6455418795dc0560bfd8f20120b80478c6e807ba8e3cab812ac9d661608ab8",
    ),
];
fn verify_runtime(root: &Root) -> Result<(), String> {
    root.verify_private_acl()?;
    for &(name, digest) in RUNTIME_PINS {
        let value = root.read(name, 4_194_304)?.ok_or_else(failed)?;
        if value.sha256 != digest {
            return Err("WINDOWS_OCI_RUNTIME_PIN_MISMATCH".into());
        }
    }
    Ok(())
}
const CLEANUP: Duration = Duration::from_secs(20);
static NEXT: AtomicU64 = AtomicU64::new(1);

#[repr(C)]
struct BasicLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    min_ws: usize,
    max_ws: usize,
    active: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
}
#[repr(C)]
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
    fn CreateJobObjectW(sa: *const c_void, name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(job: *mut c_void, class: u32, info: *const c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn TerminateJobObject(job: *mut c_void, code: u32) -> i32;
}
fn failed() -> String {
    COMMAND_FAILED.into()
}
fn check(cancel: &AtomicBool, deadline: Deadline) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("CANCELLED".into());
    }
    if matches!(deadline,Deadline::At(t) if Instant::now()>=t) {
        return Err("BUDGET_EXHAUSTED".into());
    }
    Ok(())
}
fn reader<R: Read + Send + 'static>(
    mut stream: R,
    limit: usize,
    overflow: Arc<AtomicBool>,
) -> std::thread::JoinHandle<Result<Vec<u8>, String>> {
    std::thread::spawn(move || {
        let mut saved = Vec::new();
        let mut block = [0u8; 8192];
        loop {
            let count = stream.read(&mut block).map_err(|_| failed())?;
            if count == 0 {
                break;
            }
            let keep = count.min(limit.saturating_sub(saved.len()));
            saved.extend_from_slice(&block[..keep]);
            if keep < count {
                overflow.store(true, Ordering::Relaxed);
            }
        }
        Ok(saved)
    })
}
pub fn execute(row: &PolicyRow, paths: &CommandPaths) -> Result<CommandReceipt, String> {
    execute_until(row, paths, &AtomicBool::new(false), Deadline::Unlimited)
}
pub fn execute_until(
    row: &PolicyRow,
    paths: &CommandPaths,
    cancel: &AtomicBool,
    deadline: Deadline,
) -> Result<CommandReceipt, String> {
    check(cancel, deadline)?;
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
            .any(|a| a.is_empty() || a.len() > 4000 || a.contains('\0'))
        || row.cwd != "."
        || !(1..=120).contains(&row.timeout)
        || !paths.extra_read.is_empty()
    {
        return Err(crate::command_spec::INVALID_COMMAND.into());
    }
    let anchor = std::path::Path::new(STUDY_ROOT);
    for path in [&paths.workspace, &paths.scratch] {
        if !path.starts_with(anchor) {
            return Err(crate::command_spec::INVALID_PATH.into());
        }
    }
    let ws_text = paths.workspace.to_str().ok_or_else(failed)?.to_lowercase();
    let sc_text = paths.scratch.to_str().ok_or_else(failed)?.to_lowercase();
    if ws_text == sc_text
        || ws_text.starts_with(&(sc_text.clone() + "\\"))
        || sc_text.starts_with(&(ws_text + "\\"))
    {
        return Err(crate::command_spec::INVALID_PATH.into());
    }
    let runtime = Root::open(std::path::Path::new(r"C:\Users\tim11\source\repos\Sky-Windows-v351-native\research\candidate-cleanup-v354-r1"))?;
    let workspace = Root::open(&paths.workspace)?;
    let scratch = Root::open(&paths.scratch)?;
    let verify = || {
        verify_runtime(&runtime)?;
        workspace
            .verify_private_acl()
            .and_then(|()| scratch.verify_private_acl())
    };
    verify()?;
    let hard_end = match deadline {
        Deadline::At(t) => t,
        Deadline::Unlimited => started + Duration::from_secs(row.timeout) + CLEANUP,
    };
    let row_end = started + Duration::from_secs(row.timeout);
    let work_end = std::cmp::min(
        row_end,
        hard_end.checked_sub(CLEANUP).ok_or("BUDGET_EXHAUSTED")?,
    );
    let remaining = work_end
        .saturating_duration_since(Instant::now())
        .as_secs_f64();
    if remaining <= 0.0 {
        return Err("BUDGET_EXHAUSTED".into());
    }
    let leaf = format!(
        "sky-oci-cancel-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    if scratch.read(&leaf, 64)?.is_some() {
        return Err(failed());
    }
    let marker = paths.scratch.join(&leaf);
    let request = stringify(&J::Object(vec![
        ("schema".into(), J::Number("1".into())),
        (
            "argv".into(),
            J::Array(row.argv.iter().cloned().map(J::String).collect()),
        ),
        ("cwd".into(), J::String(row.cwd.clone())),
        (
            "workspace".into(),
            J::String(paths.workspace.to_str().ok_or_else(failed)?.into()),
        ),
        (
            "scratch".into(),
            J::String(paths.scratch.to_str().ok_or_else(failed)?.into()),
        ),
        ("timeout".into(), J::Number(remaining.to_string())),
    ]));
    let raw_job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw_job.is_null() {
        return Err(failed());
    }
    let job = unsafe { File::from_raw_handle(raw_job) };
    let mut limits: ExtendedLimits = unsafe { std::mem::zeroed() };
    limits.basic.flags = 0x2000;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            9,
            (&limits as *const ExtendedLimits).cast(),
            std::mem::size_of::<ExtendedLimits>() as u32,
        )
    } == 0
    {
        return Err(failed());
    }
    let mut command = Command::new(PYTHON);
    command
        .args(["-I", "-B", HELPER])
        .env_clear()
        .env("SystemRoot", r"C:\Windows")
        .env("WINDIR", r"C:\Windows")
        .env("PATH", &paths.scratch)
        .env("HOME", &paths.scratch)
        .env("USERPROFILE", &paths.scratch)
        .env("TEMP", &paths.scratch)
        .env("TMP", &paths.scratch)
        .env("TMPDIR", &paths.scratch)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("SKY_OCI_CANCEL_PATH", &marker)
        .current_dir(&paths.scratch)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    verify()?;
    check(cancel, deadline)?;
    let mut child = command.spawn().map_err(|_| failed())?;
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed());
    }
    let overflow = Arc::new(AtomicBool::new(false));
    let out = reader(
        child.stdout.take().ok_or_else(failed)?,
        256000,
        overflow.clone(),
    );
    let err = reader(
        child.stderr.take().ok_or_else(failed)?,
        65536,
        overflow.clone(),
    );
    let write_ok = child
        .stdin
        .take()
        .ok_or_else(failed)?
        .write_all(request.as_bytes())
        .is_ok();
    let mut stopped: Option<(&str, Instant)> = None;
    let mut marker_hash = None;
    let mut forced = false;
    let result = (|| {
        if !write_ok {
            return Err(failed());
        }
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|_| failed())? {
                break status;
            }
            let now = Instant::now();
            if stopped.is_none() {
                let reason = if overflow.load(Ordering::Relaxed) {
                    Some(OUTPUT_LIMIT)
                } else if cancel.load(Ordering::Relaxed) {
                    Some("CANCELLED")
                } else if now >= work_end {
                    Some(if work_end < row_end {
                        "BUDGET_EXHAUSTED"
                    } else {
                        "ROW_TIMEOUT"
                    })
                } else {
                    None
                };
                if let Some(reason) = reason {
                    let created = scratch.create(&leaf, b"1", 0o600)?;
                    marker_hash = Some(created.sha256);
                    stopped = Some((reason, std::cmp::min(now + CLEANUP, hard_end)));
                }
            }
            if stopped.is_some_and(|(_, end)| now >= end) || now >= hard_end {
                unsafe {
                    TerminateJobObject(job.as_raw_handle(), 124);
                }
                let _ = child.kill();
                forced = true;
                break child.wait().map_err(|_| failed())?;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if forced {
            return Err(failed());
        }
        verify()?;
        if let Some((_reason, _)) = stopped {
            if !status.success() {
                return Err(failed());
            }
            return Ok(CommandReceipt {
                exit_code: Some(0),
                timed_out: true,
                wall_seconds: started.elapsed().as_secs_f64(),
                stdout: String::new(),
                stderr: String::new(),
                output_truncated: false,
            });
        }
        check(cancel, deadline)?;
        if !status.success() {
            return Err(failed());
        }
        // Process ended before joining readers; its Job remains owned here.
        Ok(CommandReceipt {
            exit_code: Some(0),
            timed_out: false,
            wall_seconds: 0.0,
            stdout: String::new(),
            stderr: String::new(),
            output_truncated: false,
        })
    })();
    if result.is_err() {
        unsafe {
            TerminateJobObject(job.as_raw_handle(), 125);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    drop(job);
    let raw = out.join().map_err(|_| failed())??;
    let _diagnostic = err.join().map_err(|_| failed())??;
    if let Some(hash) = marker_hash {
        scratch.remove(&leaf, &hash)?;
    }
    result?;
    if overflow.load(Ordering::Relaxed) {
        return Err(OUTPUT_LIMIT.into());
    }
    let value = parse(std::str::from_utf8(&raw).map_err(|_| failed())?).map_err(|_| failed())?;
    let fields = value.as_object().ok_or_else(failed)?;
    let keys = [
        "exit_code",
        "timed_out",
        "wall_seconds",
        "stdout",
        "stderr",
        "output_truncated",
    ];
    if fields.len() != 6 || fields.iter().any(|(key, _)| !keys.contains(&key.as_str())) {
        return Err(failed());
    }
    let exit_code = match value.get("exit_code").ok_or_else(failed)? {
        J::Null => None,
        v => Some(i32::try_from(v.as_i64().ok_or_else(failed)?).map_err(|_| failed())?),
    };
    let timed_out = value
        .get("timed_out")
        .and_then(J::as_bool)
        .ok_or_else(failed)?;
    let wall = value
        .get("wall_seconds")
        .and_then(J::as_f64)
        .ok_or_else(failed)?;
    if !wall.is_finite() || wall < 0.0 {
        return Err(failed());
    }
    let stdout = value.get("stdout").and_then(J::as_str).ok_or_else(failed)?;
    let stderr = value.get("stderr").and_then(J::as_str).ok_or_else(failed)?;
    let truncated = value
        .get("output_truncated")
        .and_then(J::as_bool)
        .ok_or_else(failed)?;
    if stdout.len().saturating_add(stderr.len()) > 16 * 1024 * 1024 {
        return Err(OUTPUT_LIMIT.into());
    }
    if let Some((reason, _)) = stopped {
        // Process success is insufficient: require the helper's cleanup receipt.
        if exit_code != Some(0) || !timed_out {
            return Err(failed());
        }
        return if reason == "ROW_TIMEOUT" {
            Ok(CommandReceipt {
                exit_code: None,
                timed_out: true,
                wall_seconds: started.elapsed().as_secs_f64(),
                stdout: stdout.chars().take(12000).collect(),
                stderr: stderr.chars().take(12000).collect(),
                output_truncated: truncated,
            })
        } else {
            Err(reason.into())
        };
    }
    let cut_out = stdout.chars().count() > 12000;
    let cut_err = stderr.chars().count() > 12000;
    Ok(CommandReceipt {
        exit_code,
        timed_out,
        wall_seconds: started.elapsed().as_secs_f64(),
        stdout: stdout.chars().take(12000).collect(),
        stderr: stderr.chars().take(12000).collect(),
        output_truncated: truncated || cut_out || cut_err,
    })
}
