//! Isolated raw-argv checks through a local Docker/Podman CLI. Never use
//! the ambient Docker context, forward credentials, or bind mount host files.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::command::{CommandPaths, CommandReceipt};
use crate::model_client::Deadline;
use crate::sealed::PolicyRow;

const OUT_LIMIT: usize = 16 * 1024 * 1024;
const CHECK: &str = r#"set -eu
umask 077
mkdir -p /work/project /work/home /work/tmp /work/cargo
cd /work/project
tar -xf -
if test -d /opt/sky/cargo/registry; then cp -R /opt/sky/cargo/registry /work/cargo/; fi
if test -f /opt/sky/node-deps/project.sha256 && sha256sum -c /opt/sky/node-deps/project.sha256 >/dev/null 2>&1; then
    ln -s /opt/sky/node-deps/project/node_modules node_modules
fi
exec "$@" </dev/null"#;

fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_image(image: &str) -> bool {
    if let Some(id) = image.strip_prefix("sha256:") {
        return hash(id);
    }
    image.split_once("@sha256:").is_some_and(|(name, id)| {
        !name.is_empty()
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"./-_:".contains(&b))
            && hash(id)
    })
}

fn object(fields: Vec<(&str, crate::json::JsonValue)>) -> crate::json::JsonValue {
    crate::json::JsonValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn set_field(object: &mut crate::json::JsonValue, key: &str, value: crate::json::JsonValue) {
    let crate::json::JsonValue::Object(fields) = object else {
        unreachable!("OCI profile document must be an object");
    };
    if let Some((_, slot)) = fields.iter_mut().find(|(name, _)| name == key) {
        *slot = value;
    } else {
        fields.push((key.into(), value));
    }
}

fn field<'a>(
    value: Option<&'a crate::json::JsonValue>,
    key: &str,
) -> Option<&'a crate::json::JsonValue> {
    value.and_then(|value| value.get(key))
}

fn index<'a>(
    value: &'a crate::json::JsonValue,
    index: usize,
) -> Option<&'a crate::json::JsonValue> {
    value.as_array().and_then(|items| items.get(index))
}

pub struct Engine {
    binary: PathBuf,
    endpoint: String,
    kind: String,
}

impl Engine {
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.env_clear();
        for name in [
            "HOME",
            "USERPROFILE",
            "SystemRoot",
            "TMP",
            "TEMP",
            "TMPDIR",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        if self.kind == "docker" {
            cmd.arg("--host").arg(&self.endpoint);
        } else {
            cmd.arg("--remote").arg("--url").arg(&self.endpoint);
        }
        cmd
    }

    pub fn load(doc: &crate::json::JsonValue) -> Result<Self, String> {
        let kind = doc
            .get("engine")
            .and_then(|v| v.as_str())
            .ok_or("Invalid OCI kind")?;
        if !matches!(kind, "docker" | "podman") {
            return Err("Invalid OCI kind".into());
        }
        let binary = PathBuf::from(
            doc.get("binary")
                .and_then(|v| v.as_str())
                .ok_or("Invalid OCI binary")?,
        );
        if !binary.is_absolute() || !binary.is_file() {
            return Err("Missing pinned engine CLI".into());
        }
        let endpoint = doc
            .get("endpoint")
            .and_then(|v| v.as_str())
            .ok_or("Missing engine endpoint")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let path = Path::new(
                endpoint
                    .strip_prefix("unix://")
                    .ok_or("OCI requires a local Unix socket")?,
            );
            let meta = std::fs::metadata(path).map_err(|_| "OCI socket unavailable")?;
            if !path.is_absolute()
                || !meta.file_type().is_socket()
                || !(meta.uid() == 0 || meta.uid() == rustix::process::getuid().as_raw())
                || meta.mode() & 0o002 != 0
            {
                return Err("Untrusted OCI socket".into());
            }
        }
        #[cfg(windows)]
        if endpoint != "npipe:////./pipe/dockerDesktopLinuxEngine" || kind != "docker" {
            return Err("Windows requires the Docker Desktop Linux engine pipe".into());
        }
        Ok(Self {
            binary,
            kind: kind.into(),
            endpoint: endpoint.into(),
        })
    }
}

struct Output {
    status: std::process::ExitStatus,
    out: Vec<u8>,
    err: Vec<u8>,
}

fn capture(
    mut cmd: Command,
    args: &[String],
    input: Vec<u8>,
    end: Instant,
    cancel: &AtomicBool,
) -> Result<Output, String> {
    if Instant::now() >= end {
        return Err("ROW_TIMEOUT".into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("CANCELLED".into());
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Cannot start OCI CLI")?;
    let mut stdin = child.stdin.take().ok_or("Missing engine stdin")?;
    let stdout = child.stdout.take().ok_or("Missing engine stdout")?;
    let stderr = child.stderr.take().ok_or("Missing engine stderr")?;
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    fn bounded(mut r: impl Read) -> std::io::Result<Vec<u8>> {
        let mut data = Vec::new();
        r.by_ref()
            .take(OUT_LIMIT as u64 + 1)
            .read_to_end(&mut data)?;
        Ok(data)
    }
    let out = std::thread::spawn(move || bounded(stdout));
    let err = std::thread::spawn(move || bounded(stderr));
    let status = loop {
        if let Some(s) = child
            .try_wait()
            .map_err(|_| "Cannot wait for OCI process")?
        {
            break s;
        }
        if cancel.load(Ordering::Relaxed) || Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancel.load(Ordering::Relaxed) {
                "CANCELLED"
            } else {
                "ROW_TIMEOUT"
            }
            .into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = out
        .join()
        .map_err(|_| "OCI reader stopped")?
        .map_err(|_| "Cannot read OCI stdout")?;
    let err = err
        .join()
        .map_err(|_| "OCI reader stopped")?
        .map_err(|_| "Cannot read OCI stderr")?;
    if out.len() + err.len() > OUT_LIMIT {
        return Err("OUTPUT_LIMIT".into());
    }
    if writer.join().map_err(|_| "OCI writer stopped")?.is_err() && status.success() {
        return Err("Incomplete OCI input".into());
    }
    Ok(Output { status, out, err })
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

pub fn provision(
    kind: &str,
    binary: &Path,
    endpoint: &str,
    image: &str,
    pull: bool,
) -> Result<crate::json::JsonValue, String> {
    if !valid_image(image) {
        return Err("Use an immutable image ID or repository@sha256:digest".into());
    }
    let mut doc = object(vec![
        ("engine", crate::json::JsonValue::String(kind.into())),
        (
            "binary",
            crate::json::JsonValue::String(
                binary
                    .to_str()
                    .expect("path contains invalid UTF-8 characters")
                    .into(),
            ),
        ),
        ("endpoint", crate::json::JsonValue::String(endpoint.into())),
        ("image", crate::json::JsonValue::String(image.into())),
    ]);
    let engine = Engine::load(&doc)?;
    let cancel = AtomicBool::new(false);
    let end = Instant::now() + Duration::from_secs(600);
    if pull {
        if !image.contains('@') {
            return Err("Pull requires an immutable repository digest".into());
        }
        if !capture(
            engine.command(),
            &args(&["pull", image]),
            vec![],
            end,
            &cancel,
        )?
        .status
        .success()
        {
            return Err("Image pull failed".into());
        }
    }
    let inspected = capture(
        engine.command(),
        &args(&["image", "inspect", image]),
        vec![],
        end,
        &cancel,
    )?;
    if !inspected.status.success() {
        return Err("Pinned image not installed".into());
    }
    let text = std::str::from_utf8(&inspected.out).map_err(|_| "Invalid image inspection")?;
    let rows: crate::json::JsonValue =
        crate::json::parse_control(text).map_err(|_| "Invalid image inspection")?;
    let img = index(&rows, 0);
    if field(img, "Os").and_then(|v| v.as_str()) != Some("linux")
        || field(field(img, "Config"), "Volumes")
            .and_then(|v| v.as_object())
            .is_some_and(|v| !v.is_empty())
    {
        return Err("Expected a Linux image without implicit volumes".into());
    }
    let id = field(img, "Id")
        .and_then(|v| v.as_str())
        .ok_or("Missing image ID")?;
    if !id.strip_prefix("sha256:").is_some_and(hash) {
        return Err("Invalid image ID".into());
    }
    set_field(
        &mut doc,
        "image_id",
        crate::json::JsonValue::String(id.into()),
    );
    Ok(doc)
}

pub fn execute(
    row: &PolicyRow,
    paths: &CommandPaths,
    cancel: &AtomicBool,
    deadline: Deadline,
) -> Result<CommandReceipt, String> {
    let file = std::env::var_os("SKY_STANDALONE_OCI").ok_or("Missing OCI profile")?;
    execute_profile(row, paths, cancel, deadline, Path::new(&file))
}

pub fn execute_profile(
    row: &PolicyRow,
    paths: &CommandPaths,
    cancel: &AtomicBool,
    deadline: Deadline,
    file: &Path,
) -> Result<CommandReceipt, String> {
    if !paths.extra_read.is_empty()
        || row.cwd != "."
        || !(1..=120).contains(&row.timeout)
        || row.argv.is_empty()
    {
        return Err("Invalid OCI command".into());
    }
    let profile = crate::contract::read_control_file(file)?;
    let doc: crate::json::JsonValue =
        crate::json::parse_control(&profile).map_err(|_| "Invalid OCI profile")?;
    let engine = Engine::load(&doc)?;
    let id = doc
        .get("image_id")
        .and_then(|v| v.as_str())
        .filter(|id| id.strip_prefix("sha256:").is_some_and(hash))
        .ok_or("Invalid image ID")?;
    let start = Instant::now();
    let row_end = start + Duration::from_secs(row.timeout);
    let end = match deadline {
        Deadline::Unlimited => row_end,
        Deadline::At(t) => t.min(row_end),
    };
    let archive = crate::container_input::archive(&paths.workspace)?;
    let mut random = [0; 32];
    crate::secutil::fill_random(&mut random).map_err(|_| "Cannot allocate OCI identity")?;
    let owner = crate::sha256::hex(&random);
    let name = format!("sky-{}", &owner[..24]);
    let mut create = args(&[
        "create",
        "-i",
        "--name",
        &name,
        "--label",
        &format!("sky.owner={owner}"),
        "--pull=never",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--user=65534:65534",
        "--pids-limit=128",
        "--memory=2g",
        "--memory-swap=2g",
        "--cpus=2",
        "--ipc=private",
        "--log-driver=none",
        "--no-healthcheck",
        "--restart=no",
        "--tmpfs",
        "/work:rw,nosuid,nodev,size=512m,mode=1777",
        "--workdir=/work",
        "--env=HOME=/work/home",
        "--env=TMPDIR=/work/tmp",
        "--env=CARGO_NET_OFFLINE=true",
        "--env=CARGO_HOME=/work/cargo",
        "--env=GOMODCACHE=/opt/sky/go-mod",
        "--env=GOCACHE=/work/home/go-cache",
        "--env=GOPROXY=off",
        "--env=GOTOOLCHAIN=local",
        "--entrypoint=/usr/bin/timeout",
        id,
        "--kill-after=2",
        &format!("{}", row.timeout + 3),
        "/bin/sh",
        "-c",
        CHECK,
        "sky-check",
    ]);
    create.extend(row.argv.iter().cloned());
    let run = || -> Result<(Output, i32), String> {
        let created = capture(engine.command(), &create, vec![], end, cancel)?;
        if !created.status.success() {
            return Err("OCI create failed".into());
        }
        let cid = std::str::from_utf8(&created.out)
            .map_err(|_| "Invalid container identity")?
            .trim();
        if !hash(cid) {
            return Err("Invalid container identity".into());
        }
        let result = capture(
            engine.command(),
            &args(&["inspect", cid]),
            vec![],
            end,
            cancel,
        )?;
        let text = std::str::from_utf8(&result.out).map_err(|_| "Container attestation failed")?;
        let inspect: crate::json::JsonValue =
            crate::json::parse_control(text).map_err(|_| "Container attestation failed")?;
        let spec = index(&inspect, 0);
        let host = field(spec, "HostConfig");
        if !result.status.success()
            || field(spec, "Id").and_then(|v| v.as_str()) != Some(cid)
            || field(spec, "Image").and_then(|v| v.as_str()) != Some(id)
            || field(field(field(spec, "Config"), "Labels"), "sky.owner")
                .and_then(|v| v.as_str())
                != Some(owner.as_str())
            || field(field(spec, "Config"), "User").and_then(|v| v.as_str())
                != Some("65534:65534")
            || field(host, "NetworkMode").and_then(|v| v.as_str()) != Some("none")
            || field(host, "Privileged").and_then(|v| v.as_bool()) != Some(false)
            || field(host, "ReadonlyRootfs").and_then(|v| v.as_bool()) != Some(true)
            || !field(host, "CapDrop")
                .and_then(|v| v.as_array())
                .is_some_and(|v| {
                    v.iter()
                        .any(|x| x.as_str().is_some_and(|c| c.eq_ignore_ascii_case("ALL")))
                })
            || !field(host, "SecurityOpt")
                .and_then(|v| v.as_array())
                .is_some_and(|v| {
                    v.iter().any(|x| {
                        matches!(
                            x.as_str(),
                            Some("no-new-privileges" | "no-new-privileges:true")
                        )
                    })
                })
            || field(host, "PidsLimit").and_then(|v| v.as_i64()) != Some(128)
            || field(host, "Memory").and_then(|v| v.as_i64()) != Some(2_147_483_648)
            || field(host, "MemorySwap").and_then(|v| v.as_i64()) != Some(2_147_483_648)
            || field(host, "CapAdd")
                .and_then(|v| v.as_array())
                .is_some_and(|v| !v.is_empty())
            || field(host, "Devices")
                .and_then(|v| v.as_array())
                .is_some_and(|v| !v.is_empty())
            || field(host, "PidMode").and_then(|v| v.as_str()) == Some("host")
            || field(host, "IpcMode").and_then(|v| v.as_str()) == Some("host")
            || field(host, "UTSMode").and_then(|v| v.as_str()) == Some("host")
            || field(host, "Binds")
                .and_then(|v| v.as_array())
                .is_some_and(|v| !v.is_empty())
            || field(spec, "Mounts")
                .and_then(|v| v.as_array())
                .is_some_and(|v| {
                    v.iter().any(|m| {
                        m.get("Type").and_then(|v| v.as_str()) != Some("tmpfs")
                    })
                })
        {
            return Err("OCI isolation attestation failed".into());
        }
        let io = capture(
            engine.command(),
            &args(&["start", "-a", "-i", cid]),
            archive,
            end,
            cancel,
        )?;
        let state = capture(
            engine.command(),
            &args(&["inspect", cid]),
            vec![],
            end,
            cancel,
        )?;
        let text = std::str::from_utf8(&state.out).map_err(|_| "Missing OCI exit receipt")?;
        let observed: crate::json::JsonValue =
            crate::json::parse_control(text).map_err(|_| "Missing OCI exit receipt")?;
        let container = index(&observed, 0);
        let status = field(container, "State");
        if !state.status.success()
            || field(container, "Id").and_then(|v| v.as_str()) != Some(cid)
            || field(status, "Status").and_then(|v| v.as_str()) != Some("exited")
            || field(status, "OOMKilled").and_then(|v| v.as_bool()) != Some(false)
            || field(status, "Error")
                .and_then(|v| v.as_str())
                .is_some_and(|e| !e.is_empty())
        {
            return Err("Container did not exit cleanly".into());
        }
        let code = field(status, "ExitCode")
            .and_then(|v| v.as_i64())
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("Missing OCI exit code")?;
        if !io.status.success() && code == 0 {
            return Err("Container attachment failed".into());
        }
        Ok((io, code))
    };
    let result = run();
    // Clean up by verified identity even when the create/start CLI timed out.
    let clean = AtomicBool::new(false);
    let until = Instant::now() + Duration::from_secs(15);
    let list = capture(
        engine.command(),
        &args(&[
            "ps",
            "-aq",
            "--no-trunc",
            "--filter",
            &format!("label=sky.owner={owner}"),
        ]),
        vec![],
        until,
        &clean,
    )?;
    if !list.status.success() {
        return Err("Cannot confirm OCI cleanup".into());
    }
    for cid in std::str::from_utf8(&list.out)
        .map_err(|_| "Invalid cleanup response")?
        .lines()
    {
        if !hash(cid)
            || !capture(
                engine.command(),
                &args(&["rm", "-f", cid]),
                vec![],
                until,
                &clean,
            )?
            .status
            .success()
        {
            return Err("Cannot remove owned check container".into());
        }
    }
    let (out, code) = match result {
        Err(e) if e == "ROW_TIMEOUT" && end == row_end => {
            return Ok(CommandReceipt {
                exit_code: None,
                timed_out: true,
                wall_seconds: start.elapsed().as_secs_f64(),
                stdout: String::new(),
                stderr: String::new(),
                output_truncated: false,
            });
        }
        other => other?,
    };
    let stdout = String::from_utf8_lossy(&out.out);
    let stderr = String::from_utf8_lossy(&out.err);
    let clipped = stdout.chars().count() > 12000 || stderr.chars().count() > 12000;
    Ok(CommandReceipt {
        exit_code: Some(code),
        timed_out: code == 124,
        wall_seconds: start.elapsed().as_secs_f64(),
        stdout: stdout.chars().take(12000).collect(),
        stderr: stderr.chars().take(12000).collect(),
        output_truncated: clipped,
    })
}
