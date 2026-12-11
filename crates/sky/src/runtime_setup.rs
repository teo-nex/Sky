// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Provision the optional Podman runtime. Only the CLI boundary emits JSON.
mod guest;
mod image;
mod machine;
mod profile;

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
    let obj = vec![
        ("ok".to_string(), JsonValue::Bool(false)),
        ("code".to_string(), JsonValue::String(code.to_string())),
    ];
    println!("{}", json::stringify(&JsonValue::Object(obj)));
    2
}

fn emit_success(profile_path: &Path, language: &str) -> i32 {
    let obj = vec![
        ("ok".to_string(), JsonValue::Bool(true)),
        (
            "profile".to_string(),
            JsonValue::String(profile_path.to_string_lossy().into_owned()),
        ),
        (
            "machine".to_string(),
            JsonValue::String(MACHINE_NAME.to_string()),
        ),
        (
            "language".to_string(),
            JsonValue::String(language.to_string()),
        ),
        ("runtime_ready".to_string(), JsonValue::Bool(true)),
        (
            "command_isolation".to_string(),
            JsonValue::String("validated on each command".to_string()),
        ),
    ];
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
            if cp <= 0x1f || cp == 0x7f || (0x80..=0x9f).contains(&cp) {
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
        if cli_args.len() >= 2
            && cli_args[1] == "init"
            && cli_args.len() == 3
            && (cli_args[2] == "--help" || cli_args[2] == "-h" || cli_args[2] == "help")
        {
            println!(
                "Usage: sky runtime init --home ABS --stage ABS --journal ABS --language python|node|rust --output ABS [--allow-download]"
            );
            println!();
            println!("Required flags:");
            println!("  --home ABS        Absolute path to home directory");
            println!("  --stage ABS       Absolute path to stage directory (mode 0700)");
            println!("  --journal ABS     Absolute path to empty journal directory (mode 0700)");
            println!("  --language LANG   Target language runtime (python|node|rust)");
            println!("  --output ABS      Absolute path to target profile file to create");
            println!("Optional flags:");
            println!("  --allow-download  Allow machine init image download and image pull");
            return 0;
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

    match initialize(&parsed_args) {
        Ok(path) => emit_success(&path, &parsed_args.language),
        Err(code) => emit_failure(code),
    }
}

struct Host {
    home: PathBuf,
    stage: PathBuf,
    journal: PathBuf,
    output: PathBuf,
    home_root: Root,
    output_root: Root,
    uid: u32,
    gid: u32,
}

fn prepare_host(parsed_args: &Args) -> Result<Host, &'static str> {
    let podman_path = Path::new(PODMAN_PATH);
    let resolved_podman = match std::fs::canonicalize(podman_path) {
        Ok(p) => p,
        Err(_) => return Err("UNSUPPORTED_PLATFORM"),
    };
    let podman_meta = match std::fs::metadata(&resolved_podman) {
        Ok(m) => m,
        Err(_) => return Err("UNSUPPORTED_PLATFORM"),
    };
    if !podman_meta.is_file() {
        return Err("UNSUPPORTED_PLATFORM");
    }

    #[cfg(target_os = "macos")]
    let (current_uid, current_gid) = unsafe { (getuid(), getgid()) };
    #[cfg(not(target_os = "macos"))]
    let (current_uid, current_gid) = (0u32, 0u32);

    if current_uid == 0 || current_gid == 0 {
        return Err("ROOT_EXECUTION_DISALLOWED");
    }

    let home_path = validate_clean_path(&parsed_args.home, false).map_err(|_| "INVALID_PATH")?;
    let stage_path = validate_clean_path(&parsed_args.stage, false).map_err(|_| "INVALID_PATH")?;
    let journal_path =
        validate_clean_path(&parsed_args.journal, false).map_err(|_| "INVALID_PATH")?;
    let output_path =
        validate_clean_path(&parsed_args.output, false).map_err(|_| "INVALID_PATH")?;

    if !valid_home(&home_path) {
        return Err("INVALID_PATH");
    }

    let output_parent = match output_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => return Err("INVALID_PATH"),
    };
    if journal_path
        .parent()
        .is_none_or(|p| p.as_os_str().is_empty())
    {
        return Err("INVALID_PATH");
    }

    if stage_path == home_path
        || stage_path == journal_path
        || stage_path == output_parent
        || home_path == journal_path
    {
        return Err("PATH_COLLISION");
    }
    if is_prefix_of(&stage_path, &home_path) || is_prefix_of(&stage_path, &journal_path) {
        return Err("PATH_COLLISION");
    }
    if is_prefix_of(&stage_path, &output_path) {
        return Err("PATH_COLLISION");
    }

    use std::os::unix::fs::MetadataExt;

    let home_meta = get_file_metadata(&home_path).map_err(|_| "PRECONDITION_FAILED")?;
    if !home_meta.is_dir() || home_meta.uid() != current_uid {
        return Err("PRECONDITION_FAILED");
    }
    let home_mode = home_meta.mode() & 0o777;
    if (home_mode & 0o022) != 0 {
        return Err("PRECONDITION_FAILED");
    }

    let stage_meta = get_file_metadata(&stage_path).map_err(|_| "PRECONDITION_FAILED")?;
    if !stage_meta.is_dir()
        || stage_meta.uid() != current_uid
        || (stage_meta.mode() & 0o7777) != 0o700
    {
        return Err("PRECONDITION_FAILED");
    }

    let journal_meta = get_file_metadata(&journal_path).map_err(|_| "PRECONDITION_FAILED")?;
    if !journal_meta.is_dir()
        || journal_meta.uid() != current_uid
        || journal_meta.gid() != current_gid
        || (journal_meta.mode() & 0o7777) != 0o700
    {
        return Err("PRECONDITION_FAILED");
    }
    match is_empty_dir(&journal_path) {
        Ok(true) => {}
        _ => return Err("PRECONDITION_FAILED"),
    }

    let out_parent_meta = get_file_metadata(output_parent).map_err(|_| "PRECONDITION_FAILED")?;
    if !out_parent_meta.is_dir()
        || out_parent_meta.uid() != current_uid
        || (out_parent_meta.mode() & 0o7777) != 0o700
    {
        return Err("PRECONDITION_FAILED");
    }

    if output_path.exists() || std::fs::symlink_metadata(&output_path).is_ok() {
        return Err("OUTPUT_ALREADY_EXISTS");
    }

    if check_symlinks_and_open_root(&home_path).is_err()
        || check_symlinks_and_open_root(&stage_path).is_err()
        || Root::open(&journal_path).is_err()
        || check_symlinks_and_open_root(output_parent).is_err()
    {
        return Err("PATH_SECURITY_VIOLATION");
    }

    let output_root = Root::open(output_parent).map_err(|_| "PATH_SECURITY_VIOLATION")?;
    if output_root.verify_visible_root().is_err() {
        return Err("PATH_SECURITY_VIOLATION");
    }

    let home_root = Root::open(&home_path).map_err(|_| "PATH_SECURITY_VIOLATION")?;

    Ok(Host {
        home: home_path,
        stage: stage_path,
        journal: journal_path,
        output: output_path,
        home_root,
        output_root,
        uid: current_uid,
        gid: current_gid,
    })
}

fn initialize(args: &Args) -> Result<PathBuf, &'static str> {
    let host = prepare_host(args)?;
    let stage = host.stage.to_str().ok_or("INVALID_PATH")?;
    let machine = machine::connect(&host, stage, args.allow_download)?;
    let profile = match verify_runtime(&host, stage, &machine.share_tag, args) {
        Ok(profile) => profile,
        Err(code) => {
            if machine.stop_on_error && stop_machine(&host.home).is_err() {
                return Err("MACHINE_STOP_FAILED");
            }
            return Err(code);
        }
    };
    if let Err(code) = profile::write(&host, &profile) {
        // Preserve the original validation or write error in the CLI response.
        if machine.stop_on_error {
            let _ = stop_machine(&host.home);
        }
        return Err(code);
    }
    Ok(host.output)
}

fn verify_runtime(
    host: &Host,
    stage: &str,
    tag: &str,
    args: &Args,
) -> Result<String, &'static str> {
    let guest = guest::verify(&host.home, host.uid, tag)?;
    let image = image::ensure(&host.home, &args.language, args.allow_download)?;
    read_stage_constraints(&StageExpected {
        host_stage: &host.stage,
        host_uid: host.uid,
        host_gid: host.gid,
    })
    .map_err(|_| "STAGE_CONSTRAINTS_VIOLATED")?;
    read_connected_constraints(
        &host.home,
        &Expected {
            host_stage: stage,
            share_tag: tag,
            host_uid: host.uid,
        },
    )
    .map_err(|_| "CONNECTED_CONSTRAINTS_VIOLATED")?;
    let nonce = generate_nonce_seed().map_err(|_| "RNG_FAILED")?;
    Ok(profile::encode(host, stage, tag, guest, image, nonce))
}
