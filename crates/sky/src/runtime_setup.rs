// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::json::{self, JsonValue};
use crate::native_fs::{Root, StageExpected, read_stage_constraints};
use crate::oci_probe::{
    CaptureStatus, GuestRole, collect_child_with_budget, guest_probe, valid_home,
};
use crate::oci_vm::{Expected, read_connected_constraints};
use crate::worker_tools::NativeProfile;

const SECCOMP_CANONICAL_DIGEST: &str =
    "4f4c3e4278b510d4512037aa14b0404c982221340fe7b6fe789538911b89d9a7";
const PODMAN_PATH: &str = "/opt/homebrew/bin/podman";
const MACHINE_NAME: &str = "sky-m3b";
const GUEST_STAGE_TARGET: &str = "/home/core/sky-stage";

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn getuid() -> u32;
    fn getgid() -> u32;
}

struct Args {
    home: PathBuf,
    stage: PathBuf,
    journal: PathBuf,
    language: String,
    output: PathBuf,
    allow_download: bool,
}

fn emit_failure(code: &str) -> i32 {
    let mut obj = Vec::new();
    obj.push(("ok".to_string(), JsonValue::Bool(false)));
    obj.push(("code".to_string(), JsonValue::String(code.to_string())));
    println!("{}", json::stringify(&JsonValue::Object(obj)));
    2
}

fn emit_success(profile_path: &Path, language: &str) -> i32 {
    let mut obj = Vec::new();
    obj.push(("ok".to_string(), JsonValue::Bool(true)));
    obj.push((
        "profile".to_string(),
        JsonValue::String(profile_path.to_string_lossy().into_owned()),
    ));
    obj.push((
        "machine".to_string(),
        JsonValue::String(MACHINE_NAME.to_string()),
    ));
    obj.push((
        "language".to_string(),
        JsonValue::String(language.to_string()),
    ));
    obj.push(("runtime_ready".to_string(), JsonValue::Bool(true)));
    obj.push((
        "command_isolation".to_string(),
        JsonValue::String("validated on each command".to_string()),
    ));
    println!("{}", json::stringify(&JsonValue::Object(obj)));
    0
}

fn check_clean_path_str(p_str: &str, allow_root: bool) -> bool {
    if p_str.is_empty() || p_str.len() > 4096 {
        return false;
    }
    if !p_str.starts_with('/') {
        return false;
    }
    if p_str.contains('\\') || p_str.contains(':') {
        return false;
    }
    if !allow_root && p_str == "/" {
        return false;
    }
    if p_str.len() > 1 && p_str.ends_with('/') {
        return false;
    }
    let bytes = p_str.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'/' {
            return false;
        }
        i += 1;
    }
    for part in p_str.split('/') {
        if part.is_empty() {
            continue;
        }
        if part == "." || part == ".." {
            return false;
        }
        for c in part.chars() {
            let cp = c as u32;
            if cp <= 0x1f || cp == 0x7f || (cp >= 0x80 && cp <= 0x9f) {
                return false;
            }
            if c == '*' || c == '?' || c == '[' || c == ']' {
                return false;
            }
        }
    }
    true
}

fn validate_clean_path(path: &Path, allow_root: bool) -> Result<PathBuf, &'static str> {
    let s = match path.to_str() {
        Some(val) => val,
        None => return Err("INVALID_PATH"),
    };
    if !check_clean_path_str(s, allow_root) {
        return Err("INVALID_PATH");
    }
    Ok(PathBuf::from(s))
}

fn check_symlinks_and_open_root(p: &Path) -> Result<Root, &'static str> {
    let root = match Root::open(p) {
        Ok(r) => r,
        Err(_) => return Err("PATH_SECURITY_VIOLATION"),
    };
    if root.verify_visible_root().is_err() {
        return Err("PATH_SECURITY_VIOLATION");
    }
    Ok(root)
}

fn get_file_metadata(p: &Path) -> Result<std::fs::Metadata, &'static str> {
    match std::fs::symlink_metadata(p) {
        Ok(m) => {
            if m.file_type().is_symlink() {
                return Err("PATH_SECURITY_VIOLATION");
            }
            Ok(m)
        }
        Err(_) => Err("METADATA_FAILED"),
    }
}

fn parse_cli_args(args: &[String]) -> Result<Args, &'static str> {
    let mut home = None;
    let mut stage = None;
    let mut journal = None;
    let mut language = None;
    let mut output = None;
    let mut allow_download = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--home" => {
                if home.is_some() || i + 1 >= args.len() {
                    return Err("USAGE");
                }
                let val = &args[i + 1];
                if val.is_empty() {
                    return Err("USAGE");
                }
                home = Some(PathBuf::from(val));
                i += 2;
            }
            "--stage" => {
                if stage.is_some() || i + 1 >= args.len() {
                    return Err("USAGE");
                }
                let val = &args[i + 1];
                if val.is_empty() {
                    return Err("USAGE");
                }
                stage = Some(PathBuf::from(val));
                i += 2;
            }
            "--journal" => {
                if journal.is_some() || i + 1 >= args.len() {
                    return Err("USAGE");
                }
                let val = &args[i + 1];
                if val.is_empty() {
                    return Err("USAGE");
                }
                journal = Some(PathBuf::from(val));
                i += 2;
            }
            "--language" => {
                if language.is_some() || i + 1 >= args.len() {
                    return Err("USAGE");
                }
                let val = &args[i + 1];
                if val != "python" && val != "node" && val != "rust" {
                    return Err("USAGE");
                }
                language = Some(val.clone());
                i += 2;
            }
            "--output" => {
                if output.is_some() || i + 1 >= args.len() {
                    return Err("USAGE");
                }
                let val = &args[i + 1];
                if val.is_empty() {
                    return Err("USAGE");
                }
                output = Some(PathBuf::from(val));
                i += 2;
            }
            "--allow-download" => {
                if allow_download {
                    return Err("USAGE");
                }
                allow_download = true;
                i += 1;
            }
            _ => return Err("USAGE"),
        }
    }

    let home = home.ok_or("USAGE")?;
    let stage = stage.ok_or("USAGE")?;
    let journal = journal.ok_or("USAGE")?;
    let language = language.ok_or("USAGE")?;
    let output = output.ok_or("USAGE")?;

    Ok(Args {
        home,
        stage,
        journal,
        language,
        output,
        allow_download,
    })
}

fn run_command_with_budget(
    cmd_path: &str,
    args: &[&str],
    home: &Path,
    timeout: Duration,
) -> Result<crate::oci_probe::Capture, &'static str> {
    let cancel = AtomicBool::new(false);
    let mut cmd = Command::new(cmd_path);
    cmd.args(args);
    cmd.env_clear();
    cmd.env("HOME", home.as_os_str());
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    cmd.env("LANG", "C");
    cmd.current_dir(home);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return Err("SPAWN_FAILED"),
    };

    let mut capture = collect_child_with_budget(child, timeout, &cancel);
    if let Some(mut retained) = capture.unreaped_child.take() {
        let _ = retained.kill();
        let _ = retained.wait();
        return Err("CHILD_TIMEOUT_OR_UNREAPED");
    }
    if !capture.child_reaped
        || !capture.output_complete
        || capture.status != CaptureStatus::Completed
    {
        return Err("COMMAND_INCOMPLETE");
    }
    Ok(capture)
}

fn is_prefix_of(prefix: &Path, p: &Path) -> bool {
    p.starts_with(prefix)
}

fn is_empty_dir(p: &Path) -> Result<bool, &'static str> {
    let mut rd = std::fs::read_dir(p).map_err(|_| "IO_ERROR")?;
    Ok(rd.next().is_none())
}

fn generate_nonce_seed() -> Result<String, &'static str> {
    use std::io::Read;
    let mut f = File::open("/dev/urandom").map_err(|_| "RNG_ERROR")?;
    let mut buf = [0u8; 16];
    f.read_exact(&mut buf).map_err(|_| "RNG_ERROR")?;
    let mut s = String::with_capacity(32);
    for b in &buf {
        use std::fmt::Write;
        let _ = write!(&mut s, "{:02x}", b);
    }
    Ok(s)
}

fn checked_guest_probe(
    home: &Path,
    role: GuestRole,
    cancel: &AtomicBool,
) -> Result<crate::oci_probe::Capture, &'static str> {
    let mut cap = guest_probe(home, role, cancel).map_err(|_| "GUEST_PROBE_FAILED")?;
    if let Some(mut child) = cap.unreaped_child.take() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("GUEST_PROBE_FAILED");
    }
    if cap.status == CaptureStatus::Completed
        && cap.exit_code == Some(0)
        && cap.output_complete
        && cap.child_reaped
        && cap.pipes_closed
        && cap.signals_before_reap == 0
        && cap.signals_after_reap == 0
        && cap.unreaped_child.is_none()
    {
        Ok(cap)
    } else {
        Err("GUEST_PROBE_FAILED")
    }
}

fn stop_machine(home: &Path) -> Result<(), &'static str> {
    let cap = run_command_with_budget(
        PODMAN_PATH,
        &["machine", "stop", MACHINE_NAME],
        home,
        Duration::from_secs(120),
    )?;
    if cap.exit_code != Some(0) {
        return Err("MACHINE_STOP_FAILED");
    }
    Ok(())
}

enum ImageOperation {
    Inspect,
    Pull,
}

fn image_command_args(image: &str, operation: ImageOperation) -> [&str; 6] {
    match operation {
        ImageOperation::Inspect => [
            "--remote",
            "--connection",
            MACHINE_NAME,
            "image",
            "inspect",
            image,
        ],
        ImageOperation::Pull => [
            "--remote",
            "--connection",
            MACHINE_NAME,
            "pull",
            "--quiet",
            image,
        ],
    }
}

pub fn run(cli_args: &[String]) -> i32 {
    if cli_args.len() >= 2 && cli_args[0] == "runtime" {
        if cli_args.len() == 2
            && (cli_args[1] == "--help" || cli_args[1] == "-h" || cli_args[1] == "help")
        {
            println!(
                "Usage: sky runtime init --home ABS --stage ABS --journal ABS --language python|node|rust --output ABS [--allow-download]"
            );
            return 0;
        }
        if cli_args.len() >= 2 && cli_args[1] == "init" {
            if cli_args.len() == 3
                && (cli_args[2] == "--help" || cli_args[2] == "-h" || cli_args[2] == "help")
            {
                println!(
                    "Usage: sky runtime init --home ABS --stage ABS --journal ABS --language python|node|rust --output ABS [--allow-download]"
                );
                println!();
                println!("Required flags:");
                println!("  --home ABS        Absolute path to home directory");
                println!("  --stage ABS       Absolute path to stage directory (mode 0700)");
                println!(
                    "  --journal ABS     Absolute path to empty journal directory (mode 0700)"
                );
                println!("  --language LANG   Target language runtime (python|node|rust)");
                println!("  --output ABS      Absolute path to target profile file to create");
                println!("Optional flags:");
                println!("  --allow-download  Allow machine init image download and image pull");
                return 0;
            }
        }
    }

    if cli_args.len() < 2 || cli_args[0] != "runtime" || cli_args[1] != "init" {
        return emit_failure("USAGE");
    }

    let parsed_args = match parse_cli_args(&cli_args[2..]) {
        Ok(a) => a,
        Err(_) => return emit_failure("USAGE"),
    };

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        return emit_failure("UNSUPPORTED_PLATFORM");
    }

    let podman_path = Path::new(PODMAN_PATH);
    let resolved_podman = match std::fs::canonicalize(podman_path) {
        Ok(p) => p,
        Err(_) => return emit_failure("UNSUPPORTED_PLATFORM"),
    };
    let podman_meta = match std::fs::metadata(&resolved_podman) {
        Ok(m) => m,
        Err(_) => return emit_failure("UNSUPPORTED_PLATFORM"),
    };
    if !podman_meta.is_file() {
        return emit_failure("UNSUPPORTED_PLATFORM");
    }

    #[cfg(target_os = "macos")]
    let (current_uid, current_gid) = unsafe { (getuid(), getgid()) };
    #[cfg(not(target_os = "macos"))]
    let (current_uid, current_gid) = (0u32, 0u32);

    if current_uid == 0 || current_gid == 0 {
        return emit_failure("ROOT_EXECUTION_DISALLOWED");
    }

    let home_path = match validate_clean_path(&parsed_args.home, false) {
        Ok(p) => p,
        Err(_) => return emit_failure("INVALID_PATH"),
    };
    let stage_path = match validate_clean_path(&parsed_args.stage, false) {
        Ok(p) => p,
        Err(_) => return emit_failure("INVALID_PATH"),
    };
    let journal_path = match validate_clean_path(&parsed_args.journal, false) {
        Ok(p) => p,
        Err(_) => return emit_failure("INVALID_PATH"),
    };
    let output_path = match validate_clean_path(&parsed_args.output, false) {
        Ok(p) => p,
        Err(_) => return emit_failure("INVALID_PATH"),
    };

    if !valid_home(&home_path) {
        return emit_failure("INVALID_PATH");
    }

    let output_parent = match output_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => return emit_failure("INVALID_PATH"),
    };
    if journal_path
        .parent()
        .is_none_or(|p| p.as_os_str().is_empty())
    {
        return emit_failure("INVALID_PATH");
    }

    if stage_path == home_path
        || stage_path == journal_path
        || stage_path == output_parent
        || home_path == journal_path
    {
        return emit_failure("PATH_COLLISION");
    }
    if is_prefix_of(&stage_path, &home_path) || is_prefix_of(&stage_path, &journal_path) {
        return emit_failure("PATH_COLLISION");
    }
    if is_prefix_of(&stage_path, &output_path) {
        return emit_failure("PATH_COLLISION");
    }

    use std::os::unix::fs::MetadataExt;

    let home_meta = match get_file_metadata(&home_path) {
        Ok(m) => m,
        Err(_) => return emit_failure("PRECONDITION_FAILED"),
    };
    if !home_meta.is_dir() || home_meta.uid() != current_uid {
        return emit_failure("PRECONDITION_FAILED");
    }
    let home_mode = home_meta.mode() & 0o777;
    if (home_mode & 0o022) != 0 {
        return emit_failure("PRECONDITION_FAILED");
    }

    let stage_meta = match get_file_metadata(&stage_path) {
        Ok(m) => m,
        Err(_) => return emit_failure("PRECONDITION_FAILED"),
    };
    if !stage_meta.is_dir()
        || stage_meta.uid() != current_uid
        || (stage_meta.mode() & 0o7777) != 0o700
    {
        return emit_failure("PRECONDITION_FAILED");
    }

    let journal_meta = match get_file_metadata(&journal_path) {
        Ok(m) => m,
        Err(_) => return emit_failure("PRECONDITION_FAILED"),
    };
    if !journal_meta.is_dir()
        || journal_meta.uid() != current_uid
        || journal_meta.gid() != current_gid
        || (journal_meta.mode() & 0o7777) != 0o700
    {
        return emit_failure("PRECONDITION_FAILED");
    }
    match is_empty_dir(&journal_path) {
        Ok(true) => {}
        _ => return emit_failure("PRECONDITION_FAILED"),
    }

    let out_parent_meta = match get_file_metadata(output_parent) {
        Ok(m) => m,
        Err(_) => return emit_failure("PRECONDITION_FAILED"),
    };
    if !out_parent_meta.is_dir()
        || out_parent_meta.uid() != current_uid
        || (out_parent_meta.mode() & 0o7777) != 0o700
    {
        return emit_failure("PRECONDITION_FAILED");
    }

    if output_path.exists() || std::fs::symlink_metadata(&output_path).is_ok() {
        return emit_failure("OUTPUT_ALREADY_EXISTS");
    }

    if check_symlinks_and_open_root(&home_path).is_err()
        || check_symlinks_and_open_root(&stage_path).is_err()
        || Root::open(&journal_path).is_err()
        || check_symlinks_and_open_root(output_parent).is_err()
    {
        return emit_failure("PATH_SECURITY_VIOLATION");
    }

    let output_root = match Root::open(output_parent) {
        Ok(r) => r,
        Err(_) => return emit_failure("PATH_SECURITY_VIOLATION"),
    };
    if output_root.verify_visible_root().is_err() {
        return emit_failure("PATH_SECURITY_VIOLATION");
    }

    let home_root = match Root::open(&home_path) {
        Ok(r) => r,
        Err(_) => return emit_failure("PATH_SECURITY_VIOLATION"),
    };

    let config_rel_path = ".config/containers/podman/machine/applehv/sky-m3b.json";
    let full_config_path = home_path.join(config_rel_path);

    let stage_str = stage_path.to_str().unwrap();

    let mut created_machine_in_this_run = false;
    let mut started_machine_in_this_run = false;

    let share_tag: String;

    if full_config_path.exists() {
        let snapshot = match home_root.read_oci_machine_config() {
            Ok(Some(s)) => s,
            _ => return emit_failure("CONFIG_MISMATCH"),
        };
        let cfg_val = match json::parse(match std::str::from_utf8(&snapshot.bytes) {
            Ok(s) => s,
            Err(_) => return emit_failure("CONFIG_MISMATCH"),
        }) {
            Ok(v) => v,
            Err(_) => return emit_failure("CONFIG_MISMATCH"),
        };

        let mounts_arr = match cfg_val.get("Mounts").and_then(|v| v.as_array()) {
            Some(a) if a.len() == 1 => a,
            _ => return emit_failure("CONFIG_MISMATCH"),
        };
        if mounts_arr[0].as_object().is_none() {
            return emit_failure("CONFIG_MISMATCH");
        }

        let source = match mounts_arr[0].get("Source").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return emit_failure("CONFIG_MISMATCH"),
        };
        let target = match mounts_arr[0].get("Target").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return emit_failure("CONFIG_MISMATCH"),
        };
        if source != stage_str || target != GUEST_STAGE_TARGET {
            return emit_failure("CONFIG_MISMATCH");
        }

        let tag = match mounts_arr[0].get("Tag").and_then(|v| v.as_str()) {
            Some(s) => s.to_string(),
            None => return emit_failure("CONFIG_MISMATCH"),
        };

        let exp = Expected {
            host_stage: stage_str,
            share_tag: &tag,
            host_uid: current_uid,
        };
        if read_connected_constraints(&home_path, &exp).is_err() {
            return emit_failure("CONFIG_MISMATCH");
        }
        share_tag = tag;
    } else {
        if !parsed_args.allow_download {
            return emit_failure("DOWNLOAD_NOT_ALLOWED");
        }
        match is_empty_dir(&stage_path) {
            Ok(true) => {}
            _ => return emit_failure("STAGE_NOT_EMPTY"),
        }
        if home_path
            .join(".podman/sky-m3b-ignition.sock")
            .as_os_str()
            .as_encoded_bytes()
            .len()
            > 103
        {
            return emit_failure("RUNTIME_HOME_PATH_TOO_LONG");
        }

        let volume_arg = format!("{}:{}", stage_str, GUEST_STAGE_TARGET);
        let init_args = [
            "machine",
            "init",
            MACHINE_NAME,
            "--provider=applehv",
            "--cpus=2",
            "--memory=3072",
            "--disk-size=12",
            "--swap=0",
            "--rootful=false",
            "--import-native-ca=false",
            "--user-mode-networking=false",
            "--username=core",
            &format!("--volume={}", volume_arg),
        ];

        let cap = match run_command_with_budget(
            PODMAN_PATH,
            &init_args,
            &home_path,
            Duration::from_secs(600),
        ) {
            Ok(c) => c,
            Err(_) => return emit_failure("MACHINE_INIT_FAILED"),
        };
        if cap.exit_code != Some(0) {
            return emit_failure("MACHINE_INIT_FAILED");
        }
        created_machine_in_this_run = true;

        let snapshot = match home_root.read_oci_machine_config() {
            Ok(Some(s)) => s,
            _ => return emit_failure("CONFIG_MISMATCH"),
        };
        let cfg_val = match json::parse(match std::str::from_utf8(&snapshot.bytes) {
            Ok(s) => s,
            Err(_) => return emit_failure("CONFIG_MISMATCH"),
        }) {
            Ok(v) => v,
            Err(_) => return emit_failure("CONFIG_MISMATCH"),
        };

        let mounts_arr = match cfg_val.get("Mounts").and_then(|v| v.as_array()) {
            Some(a) if a.len() == 1 => a,
            _ => return emit_failure("CONFIG_MISMATCH"),
        };
        let tag = match mounts_arr[0].get("Tag").and_then(|v| v.as_str()) {
            Some(s) => s.to_string(),
            None => return emit_failure("CONFIG_MISMATCH"),
        };

        let exp = Expected {
            host_stage: stage_str,
            share_tag: &tag,
            host_uid: current_uid,
        };
        if read_connected_constraints(&home_path, &exp).is_err() {
            return emit_failure("CONFIG_MISMATCH");
        }
        share_tag = tag;
    }

    let inspect_res = run_command_with_budget(
        PODMAN_PATH,
        &["machine", "inspect", MACHINE_NAME],
        &home_path,
        Duration::from_secs(55),
    );
    let inspect_cap = match inspect_res {
        Ok(c) if c.exit_code == Some(0) => c,
        _ => return emit_failure("MACHINE_INSPECT_FAILED"),
    };
    let inspect_out = match std::str::from_utf8(&inspect_cap.stdout) {
        Ok(s) => s,
        Err(_) => return emit_failure("MACHINE_INSPECT_FAILED"),
    };
    let inspect_json = match json::parse(inspect_out) {
        Ok(v) => v,
        Err(_) => return emit_failure("MACHINE_INSPECT_FAILED"),
    };

    let inspect_obj = match inspect_json {
        JsonValue::Array(ref arr) if arr.len() == 1 => &arr[0],
        JsonValue::Object(_) => &inspect_json,
        _ => return emit_failure("MACHINE_INSPECT_FAILED"),
    };
    let state_str = match inspect_obj.get("State").and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return emit_failure("MACHINE_INSPECT_FAILED"),
    };

    if state_str == "running" {
        // Already running is okay
    } else if state_str == "stopped" {
        let start_timeout = if created_machine_in_this_run {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(120)
        };
        let start_res = run_command_with_budget(
            PODMAN_PATH,
            &["machine", "start", MACHINE_NAME],
            &home_path,
            start_timeout,
        );
        match start_res {
            Ok(c) if c.exit_code == Some(0) => {
                started_machine_in_this_run = true;
            }
            _ => {
                if stop_machine(&home_path).is_err() {
                    return emit_failure("MACHINE_START_CLEANUP_FAILED");
                }
                return emit_failure("MACHINE_START_FAILED");
            }
        }
    } else {
        return emit_failure("MACHINE_INVALID_STATE");
    }

    let mut final_result = Ok(());

    let cancel = AtomicBool::new(false);
    let uid_cap = match checked_guest_probe(&home_path, GuestRole::UserUid, &cancel) {
        Ok(c) => Some(c),
        Err(_) => {
            final_result = Err("GUEST_PROBE_FAILED");
            None
        }
    };
    let guest_uid = if final_result.is_ok() {
        match uid_cap
            .as_ref()
            .and_then(|c| std::str::from_utf8(&c.stdout).ok())
            .map(|s| s.trim().parse::<u32>())
        {
            Some(Ok(u)) if u == current_uid => u,
            _ => {
                final_result = Err("GUEST_UID_MISMATCH");
                0
            }
        }
    } else {
        0
    };

    let gid_cap = if final_result.is_ok() {
        match checked_guest_probe(&home_path, GuestRole::UserGid, &cancel) {
            Ok(c) => Some(c),
            Err(_) => {
                final_result = Err("GUEST_PROBE_FAILED");
                None
            }
        }
    } else {
        None
    };
    let guest_gid = if final_result.is_ok() {
        match gid_cap
            .as_ref()
            .and_then(|c| std::str::from_utf8(&c.stdout).ok())
            .map(|s| s.trim().parse::<u32>())
        {
            Some(Ok(g)) if g > 0 => g,
            _ => {
                final_result = Err("GUEST_GID_INVALID");
                0
            }
        }
    } else {
        0
    };
    if final_result.is_ok() {
        match checked_guest_probe(&home_path, GuestRole::CanonicalStage, &cancel) {
            Ok(c) if c.exit_code == Some(0) => {
                let p = std::str::from_utf8(&c.stdout).unwrap_or("").trim();
                if p != "/var/home/core/sky-stage" {
                    final_result = Err("STAGE_CANONICAL_MISMATCH");
                }
            }
            _ => final_result = Err("GUEST_PROBE_FAILED"),
        }
    }

    if final_result.is_ok() {
        match checked_guest_probe(&home_path, GuestRole::VirtiofsMounts, &cancel) {
            Ok(c) if c.exit_code == Some(0) => {
                let out = std::str::from_utf8(&c.stdout).unwrap_or("");
                let mut tag_found = false;
                for line in out.lines() {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2
                        && parts[0] == share_tag
                        && parts[1] == "/var/home/core/sky-stage"
                    {
                        tag_found = true;
                        break;
                    }
                }
                if !tag_found {
                    final_result = Err("SHARE_TAG_MISMATCH");
                }
            }
            _ => final_result = Err("GUEST_PROBE_FAILED"),
        }
    }

    if final_result.is_ok() {
        for role in [
            GuestRole::NoUsers,
            GuestRole::NoPrivate,
            GuestRole::NoVarFolders,
        ] {
            match checked_guest_probe(&home_path, role, &cancel) {
                Ok(c) if c.exit_code == Some(0) => {}
                _ => {
                    final_result = Err("GUEST_SECURITY_CHECK_FAILED");
                    break;
                }
            }
        }
    }

    let (schema_version, image_ref) = match parsed_args.language.as_str() {
        "python" => (
            2u32,
            "docker.io/library/python@sha256:26730869004e2b9c4b9ad09cab8625e81d256d1ce97e72df5520e806b1709f92",
        ),
        "node" => (
            3u32,
            "docker.io/library/node@sha256:38a36422dc7de80f3ced964270f23b3b17f73af816728d21a5fbbf84bf8be46f",
        ),
        "rust" => (
            1u32,
            "docker.io/library/rust@sha256:64232e656c058f4468e8d024e990acff04f0fd5a5c0a88a574dc37773d7325c9",
        ),
        _ => unreachable!(),
    };

    let platform_digest = match image_ref.split('@').nth(1) {
        Some(d) => d,
        None => "invalid",
    };

    if final_result.is_ok() {
        let inspect_res = run_command_with_budget(
            PODMAN_PATH,
            &image_command_args(image_ref, ImageOperation::Inspect),
            &home_path,
            Duration::from_secs(55),
        );
        let exists = match inspect_res {
            Ok(c) if c.exit_code == Some(0) => true,
            _ => false,
        };

        if !exists {
            if !parsed_args.allow_download {
                final_result = Err("DOWNLOAD_NOT_ALLOWED");
            } else {
                let pull_res = run_command_with_budget(
                    PODMAN_PATH,
                    &image_command_args(image_ref, ImageOperation::Pull),
                    &home_path,
                    Duration::from_secs(600),
                );
                match pull_res {
                    Ok(c) if c.exit_code == Some(0) => {}
                    _ => final_result = Err("IMAGE_PULL_FAILED"),
                }
            }
        }
    }

    if final_result.is_ok() {
        let insp_res = run_command_with_budget(
            PODMAN_PATH,
            &image_command_args(image_ref, ImageOperation::Inspect),
            &home_path,
            Duration::from_secs(55),
        );
        let insp_cap = match insp_res {
            Ok(c) if c.exit_code == Some(0) => Some(c),
            _ => {
                final_result = Err("IMAGE_INSPECT_FAILED");
                None
            }
        };

        if final_result.is_ok() {
            if let Some(ref cap) = insp_cap {
                let insp_str = std::str::from_utf8(&cap.stdout).unwrap_or("");
                let parsed_insp = json::parse(insp_str).map_err(|_| "IMAGE_INSPECT_FAILED");
                match parsed_insp {
                    Ok(JsonValue::Array(ref arr)) if arr.len() == 1 => {
                        let img_obj = &arr[0];
                        let os = img_obj.get("Os").and_then(|v| v.as_str());
                        let arch = img_obj.get("Architecture").and_then(|v| v.as_str());
                        if os != Some("linux") || arch != Some("arm64") {
                            final_result = Err("IMAGE_ARCHITECTURE_MISMATCH");
                        } else {
                            let repo_digests =
                                img_obj.get("RepoDigests").and_then(|v| v.as_array());
                            let has_exact_digest = match repo_digests {
                                Some(digests) => {
                                    digests.iter().any(|d| d.as_str() == Some(image_ref))
                                }
                                None => false,
                            };
                            if !has_exact_digest {
                                final_result = Err("IMAGE_DIGEST_MISMATCH");
                            }
                        }
                    }
                    _ => final_result = Err("IMAGE_INSPECT_FAILED"),
                }
            } else {
                final_result = Err("IMAGE_INSPECT_FAILED");
            }
        }
    }
    if final_result.is_ok() {
        let stage_exp = StageExpected {
            host_stage: &stage_path,
            host_uid: current_uid,
            host_gid: current_gid,
        };
        if read_stage_constraints(&stage_exp).is_err() {
            final_result = Err("STAGE_CONSTRAINTS_VIOLATED");
        }
    }

    if final_result.is_ok() {
        let exp = Expected {
            host_stage: stage_str,
            share_tag: &share_tag,
            host_uid: current_uid,
        };
        if read_connected_constraints(&home_path, &exp).is_err() {
            final_result = Err("CONNECTED_CONSTRAINTS_VIOLATED");
        }
    }

    let nonce_seed = if final_result.is_ok() {
        match generate_nonce_seed() {
            Ok(s) => s,
            Err(_) => {
                final_result = Err("RNG_FAILED");
                String::new()
            }
        }
    } else {
        String::new()
    };

    if let Err(err_code) = final_result {
        if created_machine_in_this_run || started_machine_in_this_run {
            if stop_machine(&home_path).is_err() {
                return emit_failure("MACHINE_STOP_FAILED");
            }
        }
        return emit_failure(err_code);
    }

    let mut profile_obj = Vec::new();
    profile_obj.push((
        "schema_version".to_string(),
        JsonValue::Number(schema_version.to_string()),
    ));
    profile_obj.push((
        "podman".to_string(),
        JsonValue::String(PODMAN_PATH.to_string()),
    ));
    profile_obj.push((
        "machine".to_string(),
        JsonValue::String(MACHINE_NAME.to_string()),
    ));
    profile_obj.push((
        "connection".to_string(),
        JsonValue::String(MACHINE_NAME.to_string()),
    ));
    profile_obj.push((
        "image".to_string(),
        JsonValue::String(image_ref.to_string()),
    ));
    profile_obj.push((
        "platform_digest".to_string(),
        JsonValue::String(platform_digest.to_string()),
    ));
    profile_obj.push((
        "home".to_string(),
        JsonValue::String(home_path.to_string_lossy().into_owned()),
    ));
    profile_obj.push((
        "host_stage".to_string(),
        JsonValue::String(stage_str.to_string()),
    ));
    profile_obj.push((
        "configured_stage".to_string(),
        JsonValue::String(GUEST_STAGE_TARGET.to_string()),
    ));
    profile_obj.push((
        "canonical_stage".to_string(),
        JsonValue::String("/var/home/core/sky-stage".to_string()),
    ));
    profile_obj.push(("share_tag".to_string(), JsonValue::String(share_tag)));
    profile_obj.push((
        "journal".to_string(),
        JsonValue::String(journal_path.to_string_lossy().into_owned()),
    ));
    profile_obj.push((
        "host_uid".to_string(),
        JsonValue::Number(current_uid.to_string()),
    ));
    profile_obj.push((
        "host_gid".to_string(),
        JsonValue::Number(current_gid.to_string()),
    ));
    profile_obj.push((
        "guest_uid".to_string(),
        JsonValue::Number(guest_uid.to_string()),
    ));
    profile_obj.push((
        "guest_gid".to_string(),
        JsonValue::Number(guest_gid.to_string()),
    ));
    profile_obj.push((
        "container_gid".to_string(),
        JsonValue::Number(current_uid.to_string()),
    ));
    profile_obj.push((
        "seccomp_digest".to_string(),
        JsonValue::String(SECCOMP_CANONICAL_DIGEST.to_string()),
    ));
    profile_obj.push(("nonce_seed".to_string(), JsonValue::String(nonce_seed)));
    profile_obj.push(("capacity".to_string(), JsonValue::Null));

    let profile_json_str = json::stringify(&JsonValue::Object(profile_obj));

    if NativeProfile::parse(&profile_json_str).is_err() {
        if created_machine_in_this_run || started_machine_in_this_run {
            let _ = stop_machine(&home_path);
        }
        return emit_failure("PROFILE_VALIDATION_FAILED");
    }

    let output_basename = match output_path.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => {
            if created_machine_in_this_run || started_machine_in_this_run {
                let _ = stop_machine(&home_path);
            }
            return emit_failure("OUTPUT_WRITE_FAILED");
        }
    };

    if crate::contract::validate_path_syntax(output_basename, true).is_err() {
        if created_machine_in_this_run || started_machine_in_this_run {
            let _ = stop_machine(&home_path);
        }
        return emit_failure("OUTPUT_WRITE_FAILED");
    }

    if output_root
        .create(output_basename, profile_json_str.as_bytes(), 0o600)
        .is_err()
    {
        if created_machine_in_this_run || started_machine_in_this_run {
            let _ = stop_machine(&home_path);
        }
        return emit_failure("OUTPUT_WRITE_FAILED");
    }
    emit_success(&output_path, &parsed_args.language)
}

#[cfg(test)]
mod tests {
    use super::{ImageOperation, image_command_args};

    #[test]
    fn image_inspection_binds_the_named_remote_connection() {
        assert_eq!(
            image_command_args("synthetic-image@sha256:fixture", ImageOperation::Inspect),
            [
                "--remote",
                "--connection",
                "sky-m3b",
                "image",
                "inspect",
                "synthetic-image@sha256:fixture"
            ]
        );
    }

    #[test]
    fn image_pull_binds_the_named_remote_connection() {
        assert_eq!(
            image_command_args("synthetic-image@sha256:fixture", ImageOperation::Pull),
            [
                "--remote",
                "--connection",
                "sky-m3b",
                "pull",
                "--quiet",
                "synthetic-image@sha256:fixture"
            ]
        );
    }
}
