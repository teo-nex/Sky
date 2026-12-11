//! Isolated raw-argv checks through a local Docker/Podman CLI. Never use
//! the ambient Docker context, forward credentials, or bind mount host files.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::command::{CommandPaths, CommandReceipt};
use crate::model_client::Deadline;
use crate::sealed::PolicyRow;

const OUT_LIMIT: usize = 16 * 1024 * 1024;
const MIB: i64 = 1024 * 1024;
const MEMORY_BYTES: i64 = 2048 * MIB;
const TMPFS_WORK: &str = "/work:rw,nosuid,nodev,size=512m,mode=1777";
const TMPFS_WORK_OPTS: &[&str] = &["mode=1777", "nodev", "nosuid", "rw", "size=512m"];
const CONTAINER_USER: &str = "65534:65534";
const CONTAINER_UID: u64 = 65534;
const CONTAINER_GID: u64 = 65534;
const PROBE_BEGIN: &str = "SKY-PROBE-v1-BEGIN";
const PROBE_END: &str = "SKY-PROBE-v1-END";
// Slack beyond the in-container timeout for the outer capture backstop,
// mirroring the Python transport's `seconds + 10` exec budget.
const OUTER_SLACK: Duration = Duration::from_secs(10);
const BOUNDARY_PROBE: &str = r#"set -eu
umask 077
# Read the trusted shell's own status before unpacking or executing project data.
masks=0
while read -r key value rest; do
    case "$key" in
        CapInh:|CapPrm:|CapEff:|CapBnd:|CapAmb:)
            case "$value" in ''|*[!0]*) exit 126;; esac
            masks=$((masks + 1));;
    esac
done < /proc/self/status
test "$masks" -eq 5 || exit 126
printf '%s\n' 'SKY-PROBE-v1-BEGIN'
cat /proc/self/status
printf '%s\n' 'SKY-PROBE-v1-END'"#;

const CHECK: &str = r#"mkdir -p /work/project /work/home /work/tmp /work/cargo
cd /work/project
tar -xf -
for cache in registry git; do
    if test -d "/opt/sky/cargo/$cache"; then cp -R "/opt/sky/cargo/$cache" /work/cargo/ || exit 1; fi
done
if test -d /opt/sky/node-deps && ! test -r /opt/sky/node-deps/project.sha256; then
    printf '%s\n' 'Cannot read prepared Node dependency checksums' >&2
    exit 1
fi
if test -f /opt/sky/node-deps/project.sha256 && sha256sum -c /opt/sky/node-deps/project.sha256 >/dev/null 2>&1; then
    if test -f /opt/sky/node-deps/workspaces; then
        (cd /opt/sky/node-deps/project && find . -type d -name node_modules -prune -exec sh -ec '
            for d do
                parent=/work/project/${d%/*}
                test ! -d "$parent" || cp -a "$d" "$parent/"
            done' sky-deps {} +)
    else
        ln -s /opt/sky/node-deps/project/node_modules node_modules
    fi
fi
# Expose image-installed console scripts only after trusted workspace setup.
export PATH="/opt/sky/python-venv/bin:$PATH"
exec "$@" </dev/null"#;

// Only inspect the fixed PATH. A shell builtin/alias may be reported by
// command -v even when raw exec cannot launch it. Never run the check itself.
const CHECK_EXECUTABLES: &str = r#"export PATH="/opt/sky/python-venv/bin:$PATH"
IFS=:
i=0
for tool do
    found=0
    for dir in $PATH; do
        if test -f "$dir/$tool" && test -x "$dir/$tool"; then found=1; break; fi
    done
    if test "$found" -eq 0; then printf 'missing %s\n' "$i"; exit 42; fi
    i=$((i + 1))
done
printf 'available\n'"#;

// Pinned container environment. PATH resolution inside the container must
// never depend on workspace content or mutable image defaults, so the exact
// list is passed at create time and attested exactly after inspection.
const CONTAINER_ENV: &[(&str, &str)] = &[
    (
        "PATH",
        "/usr/local/go/bin:/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin",
    ),
    ("HOME", "/work/home"),
    ("TMPDIR", "/work/tmp"),
    ("LANG", "C.UTF-8"),
    ("CARGO_NET_OFFLINE", "true"),
    ("CARGO_HOME", "/work/cargo"),
    ("GOMODCACHE", "/opt/sky/go-mod"),
    ("GOCACHE", "/work/home/go-cache"),
    ("GOPROXY", "off"),
    ("GOTOOLCHAIN", "local"),
];

fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Accept Docker and Podman inspect output, and store one canonical digest.
pub fn image_digest(id: &str) -> Option<&str> {
    let digest = id.strip_prefix("sha256:").unwrap_or(id);
    hash(digest).then_some(digest)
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

/// Python-style falsiness for inspect values: missing, null, false, zero,
/// empty array and empty object all count as absent.
fn absent(value: Option<&crate::json::JsonValue>) -> bool {
    use crate::json::JsonValue as J;
    match value {
        None | Some(J::Null) => true,
        Some(J::Bool(b)) => !*b,
        Some(J::Number(n)) => n.parse::<f64>() == Ok(0.0),
        Some(J::Array(items)) => items.is_empty(),
        Some(J::Object(entries)) => entries.is_empty(),
        Some(J::String(_)) => false,
    }
}

fn str_array(value: Option<&crate::json::JsonValue>) -> Option<Vec<String>> {
    value?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn expected_image_architecture() -> &'static str {
    // Native-architecture images only, mirroring the Python setup contract:
    // arm64 on Apple silicon/arm64 hosts, amd64 on x86_64.
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    }
}

fn validate_image_shape(image: Option<&crate::json::JsonValue>) -> Result<Vec<String>, String> {
    if field(image, "Os").and_then(|v| v.as_str()) != Some("linux") {
        return Err("Expected a Linux toolchain image".into());
    }
    if field(image, "Architecture").and_then(|v| v.as_str()) != Some(expected_image_architecture())
    {
        return Err("Container image architecture does not match this host".into());
    }
    if !absent(field(field(image, "Config"), "Volumes")) {
        return Err("Expected a Linux image without implicit volumes".into());
    }
    let env = str_array(field(field(image, "Config"), "Env")).unwrap_or_default();
    if env
        .iter()
        .any(|row| !row.contains('=') || row.contains('\0'))
    {
        return Err("Invalid image environment".into());
    }
    Ok(env)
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

enum Capture {
    Exited(Output),
    // The capture deadline was reached or cancellation was requested. The
    // bounded partial output collected so far is preserved, never discarded.
    Expired { out: Vec<u8>, err: Vec<u8> },
}

mod capture_io;
use capture_io::capture;

/// Capture for engine operations whose partial output is irrelevant on
/// deadline expiry; the caller classifies ROW_TIMEOUT versus budget
/// exhaustion from its own deadline knowledge.
fn run_capture(
    cmd: Command,
    args: &[String],
    end: Instant,
    cancel: &AtomicBool,
) -> Result<Output, String> {
    match capture(cmd, args, None, end, cancel)? {
        Capture::Exited(output) => Ok(output),
        Capture::Expired { .. } => Err(if cancel.load(Ordering::Relaxed) {
            "CANCELLED"
        } else {
            "ROW_TIMEOUT"
        }
        .into()),
    }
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
                    .ok_or("OCI engine binary path is not valid UTF-8")?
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
        if !run_capture(engine.command(), &args(&["pull", image]), end, &cancel)?
            .status
            .success()
        {
            return Err("Image pull failed".into());
        }
    }
    let inspected = run_capture(
        engine.command(),
        &args(&["image", "inspect", image]),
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
    validate_image_shape(img)?;
    let id = field(img, "Id")
        .and_then(|v| v.as_str())
        .ok_or("Missing image ID")?;
    let digest = image_digest(id).ok_or("Invalid image ID")?;
    if image
        .strip_prefix("sha256:")
        .is_some_and(|pin| pin != digest)
    {
        return Err("Pinned base image changed".into());
    }
    set_field(
        &mut doc,
        "image_id",
        crate::json::JsonValue::String(format!("sha256:{digest}")),
    );
    Ok(doc)
}

fn hex_int(text: &str) -> Option<u64> {
    u64::from_str_radix(text.trim(), 16).ok()
}

/// Parse the runtime probe emitted by the pinned check shell before it execs
/// the check argv. The probe reflects the exact process boundary the check
/// inherits (no_new_privs, seccomp and capabilities survive exec), and it is
/// the first output in the stream, so check output cannot forge or precede it.
fn strip_probe(out: &[u8]) -> Option<(Vec<(String, String)>, &[u8])> {
    let begin = format!("{PROBE_BEGIN}\n");
    let rest = out.strip_prefix(begin.as_bytes())?;
    let end_marker = format!("{PROBE_END}\n");
    let pos = rest
        .windows(end_marker.len())
        .position(|w| w == end_marker.as_bytes())?;
    let body = &rest[..pos];
    let after = &rest[pos + end_marker.len()..];
    let mut rows = Vec::new();
    for line in body.split(|&b| b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            return None;
        };
        if line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once(':')?;
        rows.push((key.trim().to_string(), value.trim().to_string()));
    }
    Some((rows, after))
}

fn probe_boundary_valid(rows: &[(String, String)]) -> bool {
    let lookup = |key: &str| {
        rows.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    let ids_valid = |key: &str, expected: u64| {
        lookup(key).is_some_and(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            !columns.is_empty() && columns.iter().all(|c| c.parse::<u64>() == Ok(expected))
        })
    };
    let groups_valid = lookup("Groups").is_some_and(|line| {
        line.split_whitespace()
            .all(|g| g.parse::<u64>() == Ok(CONTAINER_GID))
    });
    ids_valid("Uid", CONTAINER_UID)
        && ids_valid("Gid", CONTAINER_GID)
        && groups_valid
        && lookup("CapEff").and_then(hex_int) == Some(0)
        && lookup("CapBnd").and_then(hex_int) == Some(0)
        && lookup("NoNewPrivs") == Some("1")
        && lookup("Seccomp") == Some("2")
}

// The trusted shell escapes natural exits that overlap GNU/BusyBox timeout
// statuses. Only the timeout utility itself can return a reserved status.
fn decode_exit(code: i32, stderr: &mut Vec<u8>) -> Result<(i32, bool), String> {
    if code == 125 {
        for original in [124, 125, 137, 143] {
            let trailer = format!("\nSKY-NATURAL-EXIT={original}\n");
            if stderr.ends_with(trailer.as_bytes()) {
                stderr.truncate(stderr.len() - trailer.len());
                return Ok((original, false));
            }
        }
        return Err("Missing OCI command exit receipt".into());
    }
    Ok((code, matches!(code, 124 | 137 | 143)))
}

fn exact_env_matches(
    actual: Option<&crate::json::JsonValue>,
    image_env: &[String],
    podman: bool,
) -> bool {
    let Some(actual) = actual.and_then(|v| v.as_array()) else {
        return false;
    };
    let mut expected: Vec<(String, String)> = Vec::new();
    let merge = |row: &str, expected: &mut Vec<(String, String)>| {
        if let Some((key, value)) = row.split_once('=') {
            if let Some((_, slot)) = expected.iter_mut().find(|(name, _)| name == key) {
                *slot = value.to_string();
            } else {
                expected.push((key.to_string(), value.to_string()));
            }
        }
    };
    for row in image_env {
        merge(row, &mut expected);
    }
    for (key, value) in CONTAINER_ENV {
        merge(&format!("{key}={value}"), &mut expected);
    }
    if podman {
        merge("container=podman", &mut expected);
    }
    let mut observed: Vec<(String, String)> = Vec::new();
    for row in actual {
        let Some(row) = row.as_str() else {
            return false;
        };
        let Some((key, value)) = row.split_once('=') else {
            return false;
        };
        if observed.iter().any(|(name, _)| name == key) {
            return false;
        }
        observed.push((key.to_string(), value.to_string()));
    }
    observed.len() == expected.len()
        && observed
            .iter()
            .all(|(key, value)| expected.iter().any(|(k, v)| k == key && v == value))
}

fn exact_tmpfs_matches(
    tmpfs: Option<&crate::json::JsonValue>,
    extra_allowed_opt: Option<&str>,
) -> bool {
    let Some(entries) = tmpfs.and_then(|v| v.as_object()) else {
        return false;
    };
    if entries.len() != 1 {
        return false;
    }
    let Some((path, value)) = entries.first() else {
        return false;
    };
    if path != "/work" {
        return false;
    }
    let Some(options) = value.as_str() else {
        return false;
    };
    let mut expected: Vec<&str> = TMPFS_WORK_OPTS.to_vec();
    if let Some(extra) = extra_allowed_opt {
        expected.push(extra);
        expected.sort_unstable();
    }
    let mut observed: Vec<&str> = options.split(',').collect();
    observed.sort_unstable();
    observed == expected
}

fn create_argv(
    kind: &str,
    name: &str,
    owner: &str,
    arch: &str,
    id: &str,
    inner_seconds: f64,
    row_argv: &[String],
    script: &str,
) -> (Vec<String>, Vec<String>) {
    let mut create = args(&[
        "create",
        "-i",
        "--name",
        name,
        "--label",
        &format!("sky.owner={owner}"),
        "--pull=never",
        &format!("--platform=linux/{arch}"),
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        &format!("--user={CONTAINER_USER}"),
        "--ipc=private",
        "--cgroupns=private",
        "--pids-limit=128",
        "--memory=2147483648",
        "--memory-swap=2147483648",
        "--cpu-period=100000",
        "--cpu-quota=200000",
        "--restart=no",
        "--log-driver=none",
        "--no-healthcheck",
        "--workdir=/work",
    ]);
    if kind == "podman" {
        // Remote Podman injects the engine host's proxy variables into
        // containers unless explicitly disabled; credential-free checks must
        // never receive them (oci_macos.py --http-proxy=false). Podman also
        // accepts no Docker-style --runtime flag here.
        create.extend(args(&[
            "--read-only-tmpfs=false",
            "--http-proxy=false",
            "--systemd=false",
            "--sdnotify=ignore",
        ]));
    }
    let tmpfs = if kind == "podman" {
        format!("{TMPFS_WORK},notmpcopyup")
    } else {
        TMPFS_WORK.to_string()
    };
    create.extend(args(&["--tmpfs", &tmpfs]));
    for (key, value) in CONTAINER_ENV {
        create.push(format!("--env={key}={value}"));
    }
    create.push("--entrypoint=/usr/bin/timeout".into());
    create.push(id.into());
    let mut command = args(&[
        // The default Sky image uses BusyBox; GNU timeout also accepts -k.
        "-k",
        "2",
        &format!("{inner_seconds}"),
        "/bin/sh",
        "-c",
        r#"trap 'exit 143' TERM
/bin/sh -ec "$@"
rc=$?
case $rc in 124|125|137|143) printf '\nSKY-NATURAL-EXIT=%s\n' "$rc" >&2; exit 125;; esac
exit "$rc""#,
        "sky-timer",
        &format!("{BOUNDARY_PROBE}\n{script}"),
        "sky-check",
    ]);
    command.extend(row_argv.iter().cloned());
    create.extend(command.iter().cloned());
    (create, command)
}

// Podman on macOS expands --cap-drop=ALL to its default capability list in
// inspect. Accept this one exact representation only with the original flag.
fn expanded_podman_drops(drops: &[String], argv: &[String]) -> bool {
    const DEFAULTS: &[&str] = &[
        "CAP_CHOWN",
        "CAP_DAC_OVERRIDE",
        "CAP_FOWNER",
        "CAP_FSETID",
        "CAP_KILL",
        "CAP_NET_BIND_SERVICE",
        "CAP_SETFCAP",
        "CAP_SETGID",
        "CAP_SETPCAP",
        "CAP_SETUID",
        "CAP_SYS_CHROOT",
    ];
    let mut names: Vec<_> = drops.iter().map(String::as_str).collect();
    names.sort_unstable();
    names == DEFAULTS && argv.iter().any(|arg| arg == "--cap-drop=ALL")
}

fn attest_container(
    kind: &str,
    spec: Option<&crate::json::JsonValue>,
    cid: &str,
    id: &str,
    name: &str,
    owner: &str,
    expected_cmd: &[String],
    image_env: &[String],
) -> Result<(), String> {
    let podman = kind == "podman";
    let config = field(spec, "Config");
    let host = field(spec, "HostConfig");
    let mut failed: Vec<&str> = Vec::new();
    let mut check = |name: &'static str, ok: bool| {
        if !ok {
            failed.push(name);
        }
    };

    let observed_name = field(spec, "Name").and_then(|v| v.as_str());
    let name_matches = if podman {
        observed_name == Some(name)
    } else {
        observed_name == Some(format!("/{name}").as_str())
    };
    check(
        "owned_container_identity",
        name_matches && field(spec, "Id").and_then(|v| v.as_str()) == Some(cid),
    );
    let observed_image = field(spec, "Image").and_then(|v| v.as_str()).unwrap_or("");
    check(
        "image_id",
        if podman {
            image_digest(observed_image)
                .is_some_and(|digest| Some(digest) == id.strip_prefix("sha256:"))
        } else {
            observed_image == id
        },
    );
    check(
        "image_reference",
        field(config, "Image").and_then(|v| v.as_str()) == Some(id),
    );
    check(
        "nonroot_uid_gid",
        field(config, "User").and_then(|v| v.as_str()) == Some(CONTAINER_USER),
    );
    check(
        "entrypoint",
        str_array(field(config, "Entrypoint")) == Some(vec!["/usr/bin/timeout".to_string()]),
    );
    check(
        "command",
        str_array(field(config, "Cmd")).as_deref() == Some(expected_cmd),
    );
    check(
        "cwd",
        field(config, "WorkingDir").and_then(|v| v.as_str()) == Some("/work"),
    );
    check(
        "network_none",
        field(host, "NetworkMode").and_then(|v| v.as_str()) == Some("none"),
    );
    check(
        "readonly_rootfs",
        field(host, "ReadonlyRootfs").and_then(|v| v.as_bool()) == Some(true),
    );
    let capdrop_exact = str_array(field(host, "CapDrop")).is_some_and(|drops| {
        (drops.len() == 1 && drops[0].eq_ignore_ascii_case("ALL"))
            || (podman
                && str_array(field(config, "CreateCommand"))
                    .is_some_and(|argv| expanded_podman_drops(&drops, &argv)))
    });
    check(
        "capabilities_dropped",
        capdrop_exact && absent(field(host, "CapAdd")),
    );
    let security = str_array(field(host, "SecurityOpt")).unwrap_or_default();
    check(
        "no_new_privileges",
        security.len() == 1
            && matches!(
                security[0].as_str(),
                "no-new-privileges" | "no-new-privileges:true"
            ),
    );
    check(
        "not_privileged",
        field(host, "Privileged").and_then(|v| v.as_bool()) == Some(false),
    );
    if podman {
        check(
            "crun_runtime",
            field(spec, "OCIRuntime").and_then(|v| v.as_str()) == Some("crun"),
        );
    } else {
        check(
            "runc_runtime",
            field(host, "Runtime").and_then(|v| v.as_str()) == Some("runc"),
        );
    }
    let namespaces = if podman {
        ["PidMode", "IpcMode", "UTSMode", "CgroupMode"]
            .iter()
            .all(|key| field(host, key).and_then(|v| v.as_str()) == Some("private"))
    } else {
        field(host, "PidMode")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
            && field(host, "IpcMode").and_then(|v| v.as_str()) == Some("private")
            && field(host, "UTSMode")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .is_empty()
            && field(host, "CgroupnsMode").and_then(|v| v.as_str()) == Some("private")
    };
    check("private_namespaces", namespaces);
    check(
        "no_user_namespace_override",
        field(host, "UsernsMode")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty(),
    );
    check(
        "pids_limit",
        field(host, "PidsLimit").and_then(|v| v.as_i64()) == Some(128),
    );
    check(
        "memory_limit",
        field(host, "Memory").and_then(|v| v.as_i64()) == Some(MEMORY_BYTES)
            && field(host, "MemorySwap").and_then(|v| v.as_i64()) == Some(MEMORY_BYTES),
    );
    let cpu_exact = field(host, "CpuPeriod").and_then(|v| v.as_i64()) == Some(100000)
        && field(host, "CpuQuota").and_then(|v| v.as_i64()) == Some(200000)
        && if podman {
            field(host, "NanoCpus").and_then(|v| v.as_i64()) == Some(2_000_000_000)
        } else {
            absent(field(host, "NanoCpus"))
        };
    check("cpu_limit", cpu_exact);
    check(
        "no_extra_devices",
        absent(field(host, "Devices"))
            && absent(field(host, "DeviceRequests"))
            && absent(field(host, "DeviceCgroupRules")),
    );
    let mut network_keys: Vec<&str> = vec![
        "GroupAdd",
        "ExtraHosts",
        "PortBindings",
        "PublishAllPorts",
        "Links",
        "Sysctls",
    ];
    if podman {
        network_keys.extend(["Dns", "DnsOptions", "DnsSearch"]);
    }
    check(
        "no_extra_network_or_groups",
        network_keys.iter().all(|key| absent(field(host, key))),
    );
    check(
        "no_user_mounts",
        absent(field(host, "Binds"))
            && absent(field(host, "Mounts"))
            && absent(field(host, "VolumesFrom"))
            && absent(field(config, "Volumes"))
            && (!podman || absent(field(spec, "Mounts"))),
    );
    if podman {
        check(
            "exact_tmpfs_policy",
            exact_tmpfs_matches(field(host, "Tmpfs"), Some("rprivate")),
        );
    } else {
        let mounts_ok = field(spec, "Mounts")
            .and_then(|v| v.as_array())
            .is_some_and(|mounts| {
                mounts.iter().all(|m| {
                    m.get("Type").and_then(|v| v.as_str()) == Some("tmpfs")
                        && m.get("Destination").and_then(|v| v.as_str()) == Some("/work")
                        && absent(m.get("Source"))
                }) && {
                    let mut destinations: Vec<&str> = mounts
                        .iter()
                        .filter_map(|m| m.get("Destination").and_then(|v| v.as_str()))
                        .collect();
                    destinations.sort_unstable();
                    destinations.dedup();
                    destinations.len() == mounts.len()
                }
            });
        check("only_known_tmpfs_mounts", mounts_ok);
        check(
            "exact_tmpfs_policy",
            exact_tmpfs_matches(field(host, "Tmpfs"), None),
        );
    }
    check(
        "exact_pinned_environment",
        exact_env_matches(field(config, "Env"), image_env, podman),
    );
    let restart = field(host, "RestartPolicy");
    check(
        "no_restart",
        matches!(
            field(restart, "Name").and_then(|v| v.as_str()),
            Some("no" | "")
        ) && absent(field(restart, "MaximumRetryCount")),
    );
    check(
        "no_container_logging",
        field(field(host, "LogConfig"), "Type").and_then(|v| v.as_str()) == Some("none"),
    );
    check(
        "no_healthcheck",
        str_array(field(field(config, "Healthcheck"), "Test")) == Some(vec!["NONE".to_string()]),
    );
    check(
        "owner_label",
        field(field(config, "Labels"), "sky.owner").and_then(|v| v.as_str()) == Some(owner),
    );

    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "OCI isolation attestation failed: {}",
            failed.join(",")
        ))
    }
}

fn inspected_exit(
    kind: &str,
    cid: &str,
    container: Option<&crate::json::JsonValue>,
    attached: Option<i32>,
) -> Result<Option<i32>, String> {
    let state = field(container, "State");
    if field(container, "Id").and_then(|v| v.as_str()) != Some(cid)
        || field(state, "OOMKilled").and_then(|v| v.as_bool()) != Some(false)
        || field(state, "Error")
            .and_then(|v| v.as_str())
            .is_some_and(|e| !e.is_empty())
    {
        return Err("Container did not exit cleanly".into());
    }
    match field(state, "Status").and_then(|v| v.as_str()) {
        Some("exited") => {}
        // Podman can report stopped after the process exits, before its
        // runtime cleanup has advanced the container to exited.
        Some("stopped")
            if kind == "podman"
                && field(state, "Running").and_then(|v| v.as_bool()) == Some(false)
                && field(state, "FinishedAt")
                    .and_then(|v| v.as_str())
                    .is_some_and(|time| !time.is_empty() && !time.starts_with("0001-01-01")) => {}
        Some("running" | "stopping") => return Ok(None),
        _ => return Err("Container did not exit cleanly".into()),
    }
    let code = field(state, "ExitCode")
        .and_then(|v| v.as_i64())
        .and_then(|n| u8::try_from(n).ok())
        .map(i32::from)
        .ok_or("Missing OCI exit code")?;
    if attached != Some(code) {
        return Err("Container attachment failed".into());
    }
    Ok(Some(code))
}

static CLI_COUNTER: AtomicU64 = AtomicU64::new(1);

fn cli_command(engine: &Engine, home: &Path) -> Command {
    // The engine CLI must never read the operator's real HOME: credential
    // helpers, registry logins and engine configuration live there. Point it
    // at artifact-local scratch exactly like the Python transport's cli_env,
    // use a fixed minimal PATH, and keep XDG_RUNTIME_DIR for rootless Podman.
    let mut cmd = engine.command();
    cmd.env("HOME", home);
    #[cfg(unix)]
    {
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.env("LANG", "C.UTF-8");
    }
    #[cfg(windows)]
    {
        cmd.env("USERPROFILE", home);
    }
    cmd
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

enum Outcome {
    // The container exited and post-inspection succeeded.
    Done {
        out: Vec<u8>,
        err: Vec<u8>,
        exit_code: i32,
        timed_out: bool,
    },
    // The outer capture deadline ended the attach before container exit.
    Expired {
        out: Vec<u8>,
        err: Vec<u8>,
        raw_outer_end: Instant,
    },
}

/// Resolve declared raw executables in one restricted container. Shell
/// programs are checked by name; their arguments and project scripts are
/// intentionally left to normal verification.
pub fn missing_check_executable<'a>(
    rows: &'a [PolicyRow],
    paths: &CommandPaths,
    cancel: &AtomicBool,
    deadline: Deadline,
    profile: &Path,
) -> Result<Option<&'a PolicyRow>, String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut candidates = Vec::new();
    for row in rows {
        let Some(tool) = row.argv.first() else {
            return Err("Invalid OCI command".into());
        };
        if !crate::builtin_check::supported(&row.argv)
            && !tool.contains(['/', '\\'])
            && seen.insert(tool)
        {
            candidates.push(row);
        }
    }
    if candidates.is_empty() {
        return Ok(None);
    }
    let probe = PolicyRow {
        id: "check-executables".into(),
        cwd: ".".into(),
        timeout: 30,
        argv: candidates.iter().map(|row| row.argv[0].clone()).collect(),
    };
    let receipt = execute_profile_mode(&probe, paths, cancel, deadline, profile, true)?;
    if receipt.timed_out {
        return Err("CHECK_TIMEOUT".into());
    }
    if !receipt.output_truncated {
        if receipt.exit_code == Some(0) && receipt.stdout == "available\n" {
            return Ok(None);
        }
        if receipt.exit_code == Some(42) {
            if let Some(row) = receipt
                .stdout
                .strip_prefix("missing ")
                .and_then(|s| s.strip_suffix('\n'))
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|index| candidates.get(index))
            {
                return Ok(Some(*row));
            }
        }
    }
    Err("Invalid OCI executable preflight result".into())
}

pub fn execute_profile(
    row: &PolicyRow,
    paths: &CommandPaths,
    cancel: &AtomicBool,
    deadline: Deadline,
    file: &Path,
) -> Result<CommandReceipt, String> {
    execute_profile_mode(row, paths, cancel, deadline, file, false)
}

fn execute_profile_mode(
    row: &PolicyRow,
    paths: &CommandPaths,
    cancel: &AtomicBool,
    deadline: Deadline,
    file: &Path,
    probe_executables: bool,
) -> Result<CommandReceipt, String> {
    if !paths.extra_read.is_empty()
        || row.cwd != "."
        || !(1..=120).contains(&row.timeout)
        || row.argv.is_empty()
    {
        return Err("Invalid OCI command".into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("CANCELLED".into());
    }
    let start = Instant::now();
    if matches!(deadline, Deadline::At(end) if start >= end) {
        return Err("BUDGET_EXHAUSTED".into());
    }
    let profile = crate::contract::read_control_file(file)?;
    let doc: crate::json::JsonValue =
        crate::json::parse_control(&profile).map_err(|_| "Invalid OCI profile")?;
    let engine = Engine::load(&doc)?;
    let id = doc
        .get("image_id")
        .and_then(|v| v.as_str())
        .filter(|id| id.strip_prefix("sha256:").is_some_and(hash))
        .ok_or("Invalid image ID")?
        .to_string();
    let row_end = start + Duration::from_secs(row.timeout);
    let model_end = match deadline {
        Deadline::Unlimited => None,
        Deadline::At(t) => Some(t),
    };
    let bounded = |instant: Instant| -> Instant {
        match model_end {
            Some(end) => end.min(instant),
            None => instant,
        }
    };
    let op_end = bounded(row_end);
    // When the model budget is the tighter constraint, deadline expiry is
    // budget exhaustion, never a row timeout or a backend failure.
    let row_is_binding = model_end.is_none_or(|end| row_end <= end);

    let timeout_receipt = |out: Vec<u8>, err: Vec<u8>| -> CommandReceipt {
        // Preserve the capture-limit flag independently of the display excerpt.
        let byte_limited = out.len().saturating_add(err.len()) > OUT_LIMIT;
        let stdout_raw = strip_probe(&out).map(|(_, rest)| rest).unwrap_or(&out);
        let stdout = String::from_utf8_lossy(stdout_raw);
        let stderr = String::from_utf8_lossy(&err);
        CommandReceipt {
            exit_code: None,
            timed_out: true,
            wall_seconds: start.elapsed().as_secs_f64(),
            stdout: stdout.chars().take(12000).collect(),
            stderr: stderr.chars().take(12000).collect(),
            output_truncated: byte_limited,
        }
    };

    // Artifact-local CLI home; the engine CLI must never see the operator's
    // real HOME. Rootless Podman still receives XDG_RUNTIME_DIR.
    let sequence = CLI_COUNTER.fetch_add(1, Ordering::Relaxed);
    let cli_home = paths
        .scratch
        .join(format!(".oci-home-{}-{sequence}", std::process::id()));
    std::fs::create_dir(&cli_home).map_err(|_| "Cannot allocate OCI CLI home")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&cli_home, std::fs::Permissions::from_mode(0o700));
    }
    let cli_home = cli_home.as_path();

    let mut random = [0; 32];
    crate::secutil::fill_random(&mut random).map_err(|_| "Cannot allocate OCI identity")?;
    let owner = crate::sha256::hex(&random);
    let name = format!("sky-{}", &owner[..24]);

    let check_budget = || {
        if cancel.load(Ordering::Relaxed) {
            Err("CANCELLED".into())
        } else if Instant::now() >= op_end {
            Err("ROW_TIMEOUT".into())
        } else {
            Ok(())
        }
    };
    let mut creation_attempted = false;
    let mut run = || -> Result<Outcome, String> {
        let archive = if probe_executables {
            Vec::new()
        } else {
            crate::container_input::archive(&paths.workspace, check_budget)?
        };
        // Charge image preflight, archiving and creation against the row
        // budget exactly like the Python helper charges environment setup.
        check_budget()?;
        let inspected = run_capture(
            cli_command(&engine, cli_home),
            &args(&["image", "inspect", &id]),
            op_end,
            cancel,
        )?;
        if !inspected.status.success() {
            return Err("Pinned image not installed".into());
        }
        let text = std::str::from_utf8(&inspected.out).map_err(|_| "Invalid image inspection")?;
        let rows: crate::json::JsonValue =
            crate::json::parse_control(text).map_err(|_| "Invalid image inspection")?;
        let image = index(&rows, 0);
        let image_env = validate_image_shape(image)?;
        let observed_id = field(image, "Id").and_then(|v| v.as_str()).unwrap_or("");
        if image_digest(observed_id) != id.strip_prefix("sha256:") {
            return Err("Pinned image does not match the installed image".into());
        }
        let arch = field(image, "Architecture")
            .and_then(|v| v.as_str())
            .ok_or("Missing image architecture")?
            .to_string();

        // The in-container timeout is the row budget remaining after setup,
        // never the full row timeout; the outer capture deadline adds slack so
        // the inner timeout fires first and output arrives through the normal
        // container-exit path.
        let remaining = row_end
            .saturating_duration_since(Instant::now())
            .as_secs_f64();
        if remaining <= 0.0 {
            return Err("ROW_TIMEOUT".into());
        }
        let inner = remaining;
        let script = if probe_executables {
            CHECK_EXECUTABLES
        } else {
            CHECK
        };
        let (create, expected_cmd) = create_argv(
            &engine.kind,
            &name,
            &owner,
            &arch,
            &id,
            inner,
            &row.argv,
            script,
        );

        check_budget()?;
        creation_attempted = true;
        let created = run_capture(cli_command(&engine, cli_home), &create, op_end, cancel)?;
        if !created.status.success() {
            return Err("OCI create failed".into());
        }
        let cid = std::str::from_utf8(&created.out)
            .map_err(|_| "Invalid container identity")?
            .trim()
            .to_string();
        if !hash(&cid) {
            return Err("Invalid container identity".into());
        }
        let result = run_capture(
            cli_command(&engine, cli_home),
            &args(&["inspect", &cid]),
            op_end,
            cancel,
        )?;
        if !result.status.success() {
            return Err("Container attestation failed".into());
        }
        let text = std::str::from_utf8(&result.out).map_err(|_| "Container attestation failed")?;
        let inspect: crate::json::JsonValue =
            crate::json::parse_control(text).map_err(|_| "Container attestation failed")?;
        attest_container(
            &engine.kind,
            index(&inspect, 0),
            &cid,
            &id,
            &name,
            &owner,
            &expected_cmd,
            &image_env,
        )?;

        // The row budget binds the whole row, including create/inspect/
        // attestation latency after `inner` was frozen: cap the outer capture
        // at the row deadline plus slack rather than attach-start plus the
        // frozen inner timeout. Normally the inner timeout still fires first
        // (create+attestation is far below the slack); when setup was slow the
        // outer expiry produces a timeout receipt with partial output instead
        // of silently overrunning the budget. This matches the Python helper,
        // which treats setup exhaustion as a timeout.
        let attach_started = Instant::now();
        let raw_outer_end = (attach_started + Duration::from_secs_f64(inner) + OUTER_SLACK)
            .min(row_end + OUTER_SLACK);
        let outer_end = bounded(raw_outer_end);
        let io = capture(
            cli_command(&engine, cli_home),
            &args(&["start", "-a", "-i", &cid]),
            Some((&archive, cli_home)),
            outer_end,
            cancel,
        )?;
        let io = match io {
            Capture::Expired { out, err } => {
                return Ok(Outcome::Expired {
                    out,
                    err,
                    raw_outer_end,
                });
            }
            Capture::Exited(output) => output,
        };
        let exit_end = bounded(Instant::now() + Duration::from_secs(15)).min(outer_end);
        let inspect_exit = || -> Result<Option<i32>, String> {
            let state = run_capture(
                cli_command(&engine, cli_home),
                &args(&["inspect", &cid]),
                exit_end,
                cancel,
            )?;
            if !state.status.success() {
                return Err("Missing OCI exit receipt".into());
            }
            let text = std::str::from_utf8(&state.out).map_err(|_| "Missing OCI exit receipt")?;
            let observed =
                crate::json::parse_control(text).map_err(|_| "Missing OCI exit receipt")?;
            inspected_exit(&engine.kind, &cid, index(&observed, 0), io.status.code())
        };
        let code = match inspect_exit()? {
            Some(code) => code,
            None => {
                // A remote attach can close before the engine records the exit.
                let waited = run_capture(
                    cli_command(&engine, cli_home),
                    &args(&["wait", &cid]),
                    exit_end,
                    cancel,
                )?;
                let code = std::str::from_utf8(&waited.out)
                    .ok()
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .ok_or("Missing OCI wait receipt")?;
                if !waited.status.success() || inspect_exit()? != Some(code) {
                    return Err("OCI wait and inspect receipts disagree".into());
                }
                code
            }
        };
        let mut stderr = io.err;
        let (code, timed_out) = decode_exit(code, &mut stderr)?;
        Ok(Outcome::Done {
            out: io.out,
            err: stderr,
            exit_code: code,
            timed_out,
        })
    };

    let result = run();
    // Clean up by verified identity even when the create/start CLI timed out.
    let clean = AtomicBool::new(false);
    let until = Instant::now() + Duration::from_secs(15);
    let cleanup = (|| -> Result<(), String> {
        if !creation_attempted {
            return Ok(());
        }
        let list = run_capture(
            cli_command(&engine, cli_home),
            &args(&[
                "ps",
                "-aq",
                "--no-trunc",
                "--filter",
                &format!("label=sky.owner={owner}"),
            ]),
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
                || !run_capture(
                    cli_command(&engine, cli_home),
                    &args(&["rm", "-f", cid]),
                    until,
                    &clean,
                )?
                .status
                .success()
            {
                return Err("Cannot remove owned check container".into());
            }
        }
        Ok(())
    })();
    let removed_home = std::fs::remove_dir_all(cli_home);
    cleanup?;
    let _ = removed_home;

    let outcome = match result {
        Err(error) => {
            return match error.as_str() {
                "CANCELLED" => Err(error),
                "ROW_TIMEOUT" if row_is_binding => Ok(timeout_receipt(Vec::new(), Vec::new())),
                "ROW_TIMEOUT" => Err("BUDGET_EXHAUSTED".into()),
                _ => Err(error),
            };
        }
        Ok(outcome) => outcome,
    };

    match outcome {
        Outcome::Expired {
            out,
            err,
            raw_outer_end,
        } => {
            if cancel.load(Ordering::Relaxed) {
                return Err("CANCELLED".into());
            }
            if model_end.is_some_and(|end| end < raw_outer_end) {
                // The model budget, not the row timeout, ended the capture.
                return Err("BUDGET_EXHAUSTED".into());
            }
            Ok(timeout_receipt(out, err))
        }
        Outcome::Done {
            out,
            err,
            exit_code,
            timed_out,
        } => {
            // The pinned shell emits the runtime boundary probe before any
            // check output; missing or contradictory proof fails closed.
            let Some((probe, rest)) = strip_probe(&out) else {
                return Err("OCI runtime boundary attestation failed".into());
            };
            if !probe_boundary_valid(&probe) {
                return Err("OCI runtime boundary attestation failed".into());
            }
            let stdout = String::from_utf8_lossy(rest);
            let stderr = String::from_utf8_lossy(&err);
            Ok(CommandReceipt {
                exit_code: if timed_out { None } else { Some(exit_code) },
                timed_out,
                wall_seconds: start.elapsed().as_secs_f64(),
                stdout: stdout.chars().take(12000).collect(),
                stderr: stderr.chars().take(12000).collect(),
                output_truncated: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn podman_stopped_requires_a_completed_matching_exit_receipt() {
        let receipt = r#"{"Id":"owned","State":{"Status":"stopped","Running":false,"OOMKilled":false,"Error":"","ExitCode":42,"FinishedAt":"2026-12-09T06:54:25.750157773+03:00"}}"#;
        let check = |engine, id, attached, document: &str| {
            let value = crate::json::parse_control(document).unwrap();
            inspected_exit(engine, id, Some(&value), attached)
        };
        assert_eq!(
            check("podman", "owned", Some(42), receipt).unwrap(),
            Some(42)
        );
        assert!(check("docker", "owned", Some(42), receipt).is_err());
        assert!(check("podman", "other", Some(42), receipt).is_err());
        assert!(check("podman", "owned", Some(0), receipt).is_err());
        assert!(check("podman", "owned", None, receipt).is_err());
        let running = receipt
            .replace("stopped", "running")
            .replace(r#""Running":false"#, r#""Running":true"#);
        assert_eq!(check("podman", "owned", Some(42), &running).unwrap(), None);
        for invalid in [
            receipt.replace(
                "2026-12-09T06:54:25.750157773+03:00",
                "0001-01-01T00:00:00Z",
            ),
            receipt.replace(r#""Running":false"#, r#""Running":true"#),
            receipt.replace(r#""OOMKilled":false"#, r#""OOMKilled":true"#),
            receipt.replace(r#""Error":"""#, r#""Error":"failure""#),
        ] {
            assert!(check("podman", "owned", Some(42), &invalid).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn prepared_cargo_cache_checks_a_locked_git_dependency_offline() {
        // Relocate the production check script's two mount points into a
        // disposable directory. No daemon or remote dependency is required.
        let worker = format!(
            "IFS=; set -f\n{}",
            CHECK
                .replace("/work", "${R}/work")
                .replace("/opt/sky", "${R}/opt/sky")
        );
        let out = Command::new("/bin/sh")
            .args(["-eu", "-c", r#"
R=$(mktemp -d "${TMPDIR:-/tmp}/sky-cargo.XXXXXXXX")
trap 'rm -rf "$R"' EXIT
export R GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export CARGO_HOME="$R/opt/sky/cargo" CARGO_TARGET_DIR="$R/target"
mkdir -p "$R/dep/src" "$R/project/src"
printf '[package]\nname="dep"\nversion="0.1.0"\nedition="2021"\n' > "$R/dep/Cargo.toml"
printf 'pub fn value() -> u8 { 1 }\n' > "$R/dep/src/lib.rs"
git -C "$R/dep" init -q
git -C "$R/dep" add .
git -C "$R/dep" -c user.name=Sky -c user.email=sky@example.invalid commit -qm fixture
printf '[package]\nname="sample"\nversion="0.1.0"\nedition="2021"\n[dependencies]\ndep={git="file://%s/dep"}\n' "$R" > "$R/project/Cargo.toml"
printf 'pub fn value() -> u8 { dep::value() }\n' > "$R/project/src/lib.rs"
cd "$R/project"
"$CARGO" generate-lockfile
"$CARGO" fetch --locked
mv "$R/dep" "$R/removed-dependency"
export CARGO_HOME="$R/work/cargo" CARGO_NET_OFFLINE=true
tar -cf - Cargo.toml Cargo.lock src | /bin/sh -eu -c "$SKY_CHECK_SCRIPT" sky-check "$CARGO" check --offline --locked
"#])
            .env("CARGO", env!("CARGO"))
            .env_remove("CARGO_NET_OFFLINE")
            .env("SKY_CHECK_SCRIPT", worker)
            .output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn prepared_node_checksums_gate_the_dependency_tree() {
        let worker = CHECK
            .replace("/work/", "${R}/work/")
            .replace("/opt/sky", "${R}/opt/sky");
        let result = Command::new("/bin/sh")
            .args([
                "-eu",
                "-c",
                r#"
R=$(mktemp -d "${TMPDIR:-/tmp}/sky-node.XXXXXXXX")
export R
trap 'rm -rf "$R"' EXIT
deps="$R/opt/sky/node-deps"
mkdir -p "$deps/project/node_modules/fixture" "$R/project"
printf 'module.exports = 42\n' > "$deps/project/node_modules/fixture/index.js"
cd "$R/project"
printf '{}\n' > package.json
check() { tar -cf - package.json | /bin/sh -eu -c "$SKY_CHECK" sky-check "$@"; }
if check true 2>"$R/err"; then exit 1; fi
grep -q 'Cannot read prepared Node dependency checksums' "$R/err"
sha256sum package.json > "$deps/project.sha256"
check /bin/sh -ec 'test -r node_modules/fixture/index.js'
rm -rf "$R/work"
printf '{"changed":true}\n' > package.json
check /bin/sh -ec 'test ! -e node_modules'
"#,
            ])
            .env("SKY_CHECK", worker)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn prepared_python_and_console_scripts_are_available_only_to_checks() {
        let worker = CHECK
            .replace("/work/", "${R}/work/")
            .replace("/opt/sky", "${R}/opt/sky");
        let probe = CHECK_EXECUTABLES.replace("/opt/sky", "${R}/opt/sky");
        let result = Command::new("/bin/sh").args(["-eu", "-c", r#"
R=$(mktemp -d "${TMPDIR:-/tmp}/sky-python.XXXXXXXX")
export R
trap 'rm -rf "$R"' EXIT
venv="$R/opt/sky/python-venv"
python3 -m venv --without-pip "$venv"
"$venv/bin/python3" -c 'import pathlib, sysconfig; (pathlib.Path(sysconfig.get_path("purelib")) / "sky_fixture.py").write_text("value = 42\n")'
# A console script can have the same name as a trusted setup command.
printf '#!/bin/sh\nexit 91\n' > "$venv/bin/tar"
cp "$venv/bin/tar" "$venv/bin/sky-console"
chmod 755 "$venv/bin/tar" "$venv/bin/sky-console"
/bin/sh -eu -c "$SKY_PROBE" sky-probe sky-console
tar -cf - -T /dev/null | /bin/sh -eu -c "$SKY_CHECK" sky-check python3 -c 'import sky_fixture; assert sky_fixture.value == 42'
"#]).env("SKY_CHECK", worker).env("SKY_PROBE", probe).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, b"available\n");
    }

    #[cfg(unix)]
    #[test]
    fn executable_probe_uses_real_path_entries_and_reports_first_missing_tool() {
        let run = |names: &[&str]| {
            Command::new("/bin/sh")
                .args(["-c", CHECK_EXECUTABLES, "sky-check"])
                .args(names)
                .env_clear()
                .env("PATH", "/bin:/usr/bin")
                .output()
                .unwrap()
        };
        let available = run(&["sh", "ls"]);
        assert_eq!(available.status.code(), Some(0));
        assert_eq!(available.stdout, b"available\n");
        // "cd" is a shell builtin, so use ":" which has no executable of its
        // own on platforms that do ship an external cd.
        let missing = run(&["sh", ":", "also-missing"]);
        assert_eq!(missing.status.code(), Some(42));
        assert_eq!(missing.stdout, b"missing 1\n");
    }

    #[test]
    fn cancelled_and_expired_rows_skip_profile_io() {
        let row = PolicyRow {
            id: "noop".into(),
            argv: args(&["true"]),
            cwd: ".".into(),
            timeout: 1,
        };
        let paths = CommandPaths {
            workspace: PathBuf::new(),
            scratch: PathBuf::new(),
            extra_read: vec![],
        };
        let missing = Path::new("missing-profile.json");
        assert_eq!(
            execute_profile(
                &row,
                &paths,
                &AtomicBool::new(true),
                Deadline::Unlimited,
                missing
            )
            .unwrap_err(),
            "CANCELLED"
        );
        assert_eq!(
            execute_profile(
                &row,
                &paths,
                &AtomicBool::new(false),
                Deadline::At(Instant::now()),
                missing
            )
            .unwrap_err(),
            "BUDGET_EXHAUSTED"
        );
    }

    #[test]
    fn internal_and_project_checks_do_not_require_an_image_probe() {
        let rows: Vec<_> = [
            ["sky-file-check", "markdown", "README.md"].as_slice(),
            &["./gradlew"],
        ]
        .iter()
        .map(|args| PolicyRow {
            id: "check".into(),
            argv: args.iter().map(|s| s.to_string()).collect(),
            cwd: ".".into(),
            timeout: 1,
        })
        .collect();
        let paths = CommandPaths {
            workspace: PathBuf::new(),
            scratch: PathBuf::new(),
            extra_read: vec![],
        };
        let result = missing_check_executable(
            &rows,
            &paths,
            &AtomicBool::new(false),
            Deadline::Unlimited,
            Path::new("nonexistent-engine.json"),
        );
        assert_eq!(result, Ok(None));
    }

    #[test]
    fn natural_exits_remain_distinct_from_the_container_timer() {
        assert_eq!(decode_exit(0, &mut vec![]).unwrap(), (0, false));
        for rc in [124, 137, 143] {
            assert_eq!(decode_exit(rc, &mut vec![]).unwrap(), (rc, true));
            let mut err = format!("err\nSKY-NATURAL-EXIT={rc}\n").into_bytes();
            assert_eq!(decode_exit(125, &mut err).unwrap(), (rc, false));
            assert_eq!(err, b"err");
        }
    }

    #[test]
    fn expanded_capabilities_require_all_defaults_and_original_flag() {
        let mut drops = args(&[
            "CAP_CHOWN",
            "CAP_DAC_OVERRIDE",
            "CAP_FOWNER",
            "CAP_FSETID",
            "CAP_KILL",
            "CAP_NET_BIND_SERVICE",
            "CAP_SETFCAP",
            "CAP_SETGID",
            "CAP_SETPCAP",
            "CAP_SETUID",
            "CAP_SYS_CHROOT",
        ]);
        assert!(expanded_podman_drops(&drops, &args(&["--cap-drop=ALL"])));
        assert!(!expanded_podman_drops(&drops, &[]));
        drops.pop();
        assert!(!expanded_podman_drops(&drops, &args(&["--cap-drop=ALL"])));
    }

    #[test]
    fn test_probe_strip_and_validation() {
        let body = b"SKY-PROBE-v1-BEGIN\nUid:\t65534\t65534\t65534\t65534\nGid:\t65534\t65534\t65534\t65534\nGroups:\t65534 \nCapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t2\nSKY-PROBE-v1-END\nuser-output";
        let (rows, rest) = strip_probe(body).expect("probe parses");
        assert_eq!(rest, b"user-output");
        assert!(probe_boundary_valid(&rows));

        // Wrong capabilities must fail closed.
        let bad = b"SKY-PROBE-v1-BEGIN\nUid:\t65534\t65534\t65534\t65534\nGid:\t65534\t65534\t65534\t65534\nGroups:\t65534 \nCapEff:\t0000000000000001\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t2\nSKY-PROBE-v1-END\nx";
        let (rows, _) = strip_probe(bad).unwrap();
        assert!(!probe_boundary_valid(&rows));

        // Unconfined seccomp must fail closed.
        let bad = b"SKY-PROBE-v1-BEGIN\nUid:\t65534\t65534\t65534\t65534\nGid:\t65534\t65534\t65534\t65534\nGroups:\t65534 \nCapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t0\nSKY-PROBE-v1-END\nx";
        let (rows, _) = strip_probe(bad).unwrap();
        assert!(!probe_boundary_valid(&rows));

        // Root execution must fail closed.
        let bad = b"SKY-PROBE-v1-BEGIN\nUid:\t0\t0\t0\t0\nGid:\t65534\t65534\t65534\t65534\nGroups:\t65534 \nCapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t2\nSKY-PROBE-v1-END\nx";
        let (rows, _) = strip_probe(bad).unwrap();
        assert!(!probe_boundary_valid(&rows));

        // Missing probe is not acceptable output.
        assert!(strip_probe(b"no probe here").is_none());
    }

    #[test]
    fn test_exact_env_matches() {
        use crate::json::JsonValue as J;
        let actual = J::Array(vec![
            J::String(
                "PATH=/usr/local/go/bin:/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin".into(),
            ),
            J::String("HOME=/work/home".into()),
            J::String("TMPDIR=/work/tmp".into()),
            J::String("LANG=C.UTF-8".into()),
            J::String("CARGO_NET_OFFLINE=true".into()),
            J::String("CARGO_HOME=/work/cargo".into()),
            J::String("GOMODCACHE=/opt/sky/go-mod".into()),
            J::String("GOCACHE=/work/home/go-cache".into()),
            J::String("GOPROXY=off".into()),
            J::String("GOTOOLCHAIN=local".into()),
        ]);
        assert!(exact_env_matches(Some(&actual), &[], false));

        // A leaked proxy variable must fail exact attestation.
        let mut leaked = actual.as_array().unwrap().clone();
        leaked.push(J::String("HTTP_PROXY=http://engine:3128".into()));
        assert!(!exact_env_matches(Some(&J::Array(leaked)), &[], false));

        // A missing variable must fail exact attestation.
        let missing = actual.as_array().unwrap()[..9].to_vec();
        assert!(!exact_env_matches(Some(&J::Array(missing)), &[], false));

        // Duplicate keys must fail even with otherwise correct content.
        let mut dup = actual.as_array().unwrap().clone();
        dup.push(J::String("HOME=/work/home".into()));
        assert!(!exact_env_matches(Some(&J::Array(dup)), &[], false));

        // Image environment is merged and overridden by the pinned values.
        let image_env = vec![
            "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
            "GOLANG_VERSION=1.25".to_string(),
        ];
        let mut merged = vec![J::String("GOLANG_VERSION=1.25".into())];
        merged.extend(actual.as_array().unwrap().clone());
        assert!(exact_env_matches(
            Some(&J::Array(merged.clone())),
            &image_env,
            false
        ));

        // Podman adds its container marker.
        let mut pod = merged.clone();
        pod.push(J::String("container=podman".into()));
        assert!(exact_env_matches(Some(&J::Array(pod)), &image_env, true));
        assert!(!exact_env_matches(
            Some(&J::Array(merged)),
            &image_env,
            true
        ));
    }

    #[test]
    fn test_exact_tmpfs_matches() {
        use crate::json::JsonValue as J;
        let tmpfs = J::Object(vec![(
            "/work".into(),
            J::String("rw,nosuid,nodev,size=512m,mode=1777".into()),
        )]);
        assert!(exact_tmpfs_matches(Some(&tmpfs), None));
        // Option order does not matter.
        let reordered = J::Object(vec![(
            "/work".into(),
            J::String("mode=1777,size=512m,nodev,nosuid,rw".into()),
        )]);
        assert!(exact_tmpfs_matches(Some(&reordered), None));
        // Extra options fail on docker but rprivate is tolerated for podman.
        let extra = J::Object(vec![(
            "/work".into(),
            J::String("rw,nosuid,nodev,size=512m,mode=1777,rprivate".into()),
        )]);
        assert!(!exact_tmpfs_matches(Some(&extra), None));
        assert!(exact_tmpfs_matches(Some(&extra), Some("rprivate")));
        // Missing options or destinations fail.
        let shrunk = J::Object(vec![(
            "/work".into(),
            J::String("rw,nosuid,nodev,size=512m".into()),
        )]);
        assert!(!exact_tmpfs_matches(Some(&shrunk), None));
        assert!(!exact_tmpfs_matches(Some(&J::Object(vec![])), None));
    }
}

#[cfg(all(test, unix))]
mod live_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn docker_image_id() -> Option<String> {
        let socket = std::path::Path::new("/var/run/docker.sock");
        if !socket.exists() || !std::path::Path::new("/usr/bin/docker").is_file() {
            return None;
        }
        let out = std::process::Command::new("/usr/bin/docker")
            .args([
                "image",
                "inspect",
                "debian:bookworm-slim",
                "--format",
                "{{.Id}}",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if id.strip_prefix("sha256:").is_some_and(hash) {
            Some(id)
        } else {
            None
        }
    }

    struct Root(PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(id: &str) -> Option<(Root, CommandPaths, PathBuf)> {
        let root = std::env::temp_dir().join(format!(
            "sky-oci-test-{}-{}",
            std::process::id(),
            CLI_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        if std::fs::create_dir(&root).is_err() {
            return None;
        }
        let root = Root(root);
        let workspace = root.0.join("workspace");
        let scratch = root.0.join("scratch");
        std::fs::create_dir(&workspace).ok()?;
        std::fs::create_dir(&scratch).ok()?;
        std::fs::write(workspace.join("input"), b"sky").ok()?;
        let profile = root.0.join("engine.json");
        let doc = format!(
            "{{\"engine\":\"docker\",\"binary\":\"/usr/bin/docker\",\"endpoint\":\"unix:///var/run/docker.sock\",\"image\":\"{id}\",\"image_id\":\"{id}\"}}"
        );
        std::fs::write(&profile, doc).ok()?;
        Some((
            root,
            CommandPaths {
                workspace,
                scratch,
                extra_read: Vec::new(),
            },
            profile,
        ))
    }

    fn row(argv: &[&str], timeout: u64) -> PolicyRow {
        PolicyRow {
            id: "live".into(),
            argv: argv.iter().map(|s| (*s).to_string()).collect(),
            cwd: ".".into(),
            timeout,
        }
    }

    #[test]
    #[ignore = "requires a local docker daemon with debian:bookworm-slim"]
    fn live_docker_end_to_end() {
        let id =
            docker_image_id().expect("requires local Docker, its socket and debian:bookworm-slim");
        let cancel = AtomicBool::new(false);

        // Ordinary completion: exit code, probe-stripped exact output.
        let (_root, paths, profile) = fixture(&id).expect("could not create Docker test fixture");
        let receipt = execute_profile(
            &row(&["cat", "input"], 30),
            &paths,
            &cancel,
            Deadline::Unlimited,
            &profile,
        )
        .expect("basic check runs");
        assert_eq!(receipt.exit_code, Some(0));
        assert_eq!(receipt.stdout, "sky");
        assert!(!receipt.timed_out);
        assert!(!receipt.output_truncated);

        // Natural exit 124 well before the deadline is not a timeout.
        let receipt = execute_profile(
            &row(&["sh", "-c", "echo out; echo err >&2; exit 124"], 30),
            &paths,
            &cancel,
            Deadline::Unlimited,
            &profile,
        )
        .expect("exit-124 check runs");
        assert_eq!(receipt.exit_code, Some(124));
        assert!(
            !receipt.timed_out,
            "natural exit 124 must not report timed_out"
        );
        assert_eq!(receipt.stdout, "out\n");
        assert_eq!(receipt.stderr, "err\n");

        // A command exceeding its budget reports timed_out with partial output.
        let receipt = execute_profile(
            &row(&["sh", "-c", "echo partial; sleep 30"], 4),
            &paths,
            &cancel,
            Deadline::Unlimited,
            &profile,
        )
        .expect("timeout check runs");
        assert!(receipt.timed_out, "budget expiry must report timed_out");
        assert_eq!(receipt.exit_code, None);
        assert_eq!(receipt.stdout, "partial\n");

        // Failing checks propagate their exit code without timeout confusion.
        let receipt = execute_profile(
            &row(&["sh", "-c", "exit 3"], 30),
            &paths,
            &cancel,
            Deadline::Unlimited,
            &profile,
        )
        .expect("failing check runs");
        assert_eq!(receipt.exit_code, Some(3));
        assert!(!receipt.timed_out);

        // No owned containers may survive any of the runs.
        let left = std::process::Command::new("/usr/bin/docker")
            .args(["ps", "-aq", "--filter", "label=sky.owner"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output();
        if let Ok(out) = left {
            assert!(
                out.stdout.iter().all(|b| b.is_ascii_whitespace()),
                "owned containers leaked: {}",
                String::from_utf8_lossy(&out.stdout)
            );
        }
    }
}
