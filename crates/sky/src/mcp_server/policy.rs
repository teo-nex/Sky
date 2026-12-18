// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Load and validate an installation policy before launching a worker.
use super::*;

pub const NATIVE_PINS: &[(&str, &str)] = &[
    ("config_sha256", "config.json"),
    ("engine_sha256", "runtime/engine.json"),
    ("python_path_sha256", "runtime/python.path"),
];
const PACKAGE_PINS: &[(&str, &str)] = &[
    ("manifest_sha256", "MANIFEST.json"),
    ("config_sha256", "config.json"),
    ("profile_sha256", "runtime/profile.json"),
];

/// Optional schema-2 policy pin verified by this server when present. The
/// registration owner must emit it for new policies; development policies
/// without the field are still checked against INSTALL.json when that receipt exists.
pub const NATIVE_WORKER_BINARY_PIN: &str = "binary_sha256";

fn worker_binary_relative() -> &'static str {
    if cfg!(windows) {
        "bin/sky-rs.exe"
    } else {
        "bin/sky-rs"
    }
}

#[derive(Clone)]
pub(super) enum Launcher {
    Package,
    Standalone(PathBuf),
}

impl Launcher {
    pub(super) fn command(&self, policy: &Policy) -> Result<Command, String> {
        let install = Path::new(&policy.installation);
        match self {
            Self::Standalone(binary) => {
                let mut cmd = Command::new(binary);
                cmd.arg("run").arg("--base").arg(install);
                cmd.arg("--engine").arg(&policy.engine);
                Ok(cmd)
            }
            Self::Package => {
                // A missing or unreadable interpreter pin is a closed failure.
                // In particular, never substitute a PATH lookup for the pinned installation.
                let python = fs::read_to_string(install.join("runtime/python.path"))
                    .map_err(|e| format!("Cannot read pinned Python interpreter: {e}"))?;
                let python = python.trim();
                if python.is_empty() {
                    return Err("Pinned Python interpreter is empty".into());
                }
                let mut cmd = Command::new(python);
                cmd.args(["-I", "-B"])
                    .arg(install.join("sky.py"))
                    .arg("run");
                Ok(cmd)
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Policy {
    pub(super) raw: JsonValue,
    pub(super) project: String,
    pub(super) installation: String,
    pub(super) engine: String,
    pub(super) model: Option<String>,
    pub(super) write: Vec<String>,
    pub(super) create: Vec<String>,
    pub(super) checks: Vec<String>,
    pub(super) check_timeout: u64,
    pub(super) max_context_bytes: Option<u64>,
    pub(super) max_changed_files: Option<usize>,
    pub(super) max_jobs: usize,
    pub(super) max_parallel: usize,
}

fn path_exists_including_dangling(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(unix)]
type WorkerHashKey = (PathBuf, u64, u64, u64, i64, i64, i64, i64);

#[cfg(unix)]
static WORKER_HASH_CACHE: Mutex<Option<(WorkerHashKey, String)>> = Mutex::new(None);

/// Hash the worker binary, reusing a cached digest while its file identity
/// and ctime tuple is unchanged. Policy and receipt pins are still compared
/// on every call; only the expensive bytes-to-SHA step is cached.
pub(super) fn worker_binary_sha(path: &Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut file =
            fs::File::open(path).map_err(|e| format!("Cannot open worker executable: {e}"))?;
        let identity = |file: &fs::File| -> Result<WorkerHashKey, String> {
            let meta = file
                .metadata()
                .map_err(|e| format!("Cannot stat worker executable: {e}"))?;
            if !meta.is_file() {
                return Err("Worker executable is not a regular file".into());
            }
            Ok((
                path.to_path_buf(),
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec(),
            ))
        };
        let key = identity(&file)?;
        let mut cache = WORKER_HASH_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, hash)) = cache.as_ref().filter(|(cached, _)| *cached == key) {
            return Ok(hash.clone());
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read worker executable: {e}"))?;
        if identity(&file)? != key {
            return Err("Worker executable changed during verification".into());
        }
        let hash = sha256::hex(&bytes);
        *cache = Some((key, hash.clone()));
        Ok(hash)
    }
    #[cfg(not(unix))]
    {
        let bytes = fs::read(path).map_err(|e| format!("Cannot read worker executable: {e}"))?;
        Ok(sha256::hex(&bytes))
    }
}

fn verify_worker_binary(installation: &str, binary: &Path, raw: &JsonValue) -> Result<(), String> {
    let install = Path::new(installation);
    let actual = binary
        .canonicalize()
        .map_err(|e| format!("Cannot resolve worker executable: {e}"))?;
    let installed = install.join(worker_binary_relative());
    if path_exists_including_dangling(&installed)? {
        let installed = installed
            .canonicalize()
            .map_err(|e| format!("Cannot resolve installed worker executable: {e}"))?;
        if actual != installed {
            return Err("Worker executable is outside the pinned installation".into());
        }
    }
    let actual_sha = worker_binary_sha(&actual)?;
    if let Some(pin) = raw.get(NATIVE_WORKER_BINARY_PIN) {
        let pin = pin
            .as_str()
            .ok_or("Invalid policy binary_sha256 pin".to_string())?;
        if pin != actual_sha {
            return Err("Pinned worker executable changed".into());
        }
    }
    let receipt_path = install.join("INSTALL.json");
    if path_exists_including_dangling(&receipt_path)? {
        let text = crate::contract::read_control_file(&receipt_path)
            .map_err(|e| format!("Cannot verify installation receipt: {e}"))?;
        let receipt = parse_json(&text).map_err(|_| "Invalid installation receipt".to_string())?;
        let expected = receipt
            .get("binary_sha256")
            .and_then(JsonValue::as_str)
            .ok_or("Installation receipt is missing binary_sha256")?;
        if expected != actual_sha {
            return Err("Installation receipt does not match the worker executable".into());
        }
    }
    Ok(())
}

impl Policy {
    pub(super) fn load_and_verify(
        path: &Path,
        expected_sha: &str,
        launcher: &Launcher,
        verify_binary: bool,
    ) -> Result<Self, String> {
        let text = crate::contract::read_control_file(path)?;
        let actual_sha = sha256::hex(text.as_bytes());
        if actual_sha != expected_sha {
            return Err("Policy SHA mismatch; refusing work".into());
        }
        let raw = crate::json::parse_control(&text)
            .map_err(|_| "Policy is not valid JSON".to_string())?;
        let (schema, pins) = match launcher {
            Launcher::Package => (1, PACKAGE_PINS),
            Launcher::Standalone(_) => (2, NATIVE_PINS),
        };
        if raw.get("schema").and_then(JsonValue::as_u64) != Some(schema)
            || raw.get("allow_apply").and_then(JsonValue::as_bool) != Some(false)
            || raw.get("nested_workers").and_then(JsonValue::as_bool) != Some(false)
        {
            return Err("Invalid delegation policy".into());
        }
        let project = raw
            .get("project")
            .and_then(JsonValue::as_str)
            .ok_or("Missing policy.project")?
            .to_string();
        let installation = raw
            .get("installation")
            .and_then(JsonValue::as_str)
            .ok_or("Missing policy.installation")?
            .to_string();
        for (key, value) in [("project", &project), ("installation", &installation)] {
            let path = Path::new(value);
            if !path.is_absolute() {
                return Err(format!("Policy {key} must be an absolute canonical path"));
            }
            let canonical = path
                .canonicalize()
                .map_err(|e| format!("Policy {key} does not resolve: {e}"))?;
            if canonical != path {
                return Err(format!("Policy {key} must be an absolute canonical path"));
            }
        }
        let engine = match launcher {
            Launcher::Package => "",
            Launcher::Standalone(_) => match raw.get("engine").and_then(JsonValue::as_str) {
                Some(engine @ ("host" | "native_macos" | "docker" | "podman")) => engine,
                _ => return Err("Standalone policy requires an explicit supported engine".into()),
            },
        };
        for &(key, file) in pins {
            let expected = raw
                .get(key)
                .and_then(JsonValue::as_str)
                .ok_or_else(|| format!("Missing policy.{key}"))?;
            if file == "runtime/python.path"
                && expected == "absent"
                && matches!(launcher, Launcher::Standalone(_))
                && !path_exists_including_dangling(&Path::new(&installation).join(file))?
            {
                continue;
            }
            let content = crate::contract::read_control_file(&Path::new(&installation).join(file))
                .map_err(|e| format!("Cannot verify {file}: {e}"))?;
            if expected != sha256::hex(content.as_bytes()) {
                return Err(format!("Pinned installation file changed: {file}"));
            }
        }
        // Hashing the multi-megabyte worker binary on every read-only status
        // call dominated tool latency; only job submission or explicit verification pays
        // for it. Read-only tools never launch workers, so skipping the binary
        // verification there loses nothing: a swapped binary is still detected
        // before any job is accepted.
        if verify_binary && let Launcher::Standalone(binary) = launcher {
            verify_worker_binary(&installation, binary, &raw)?;
        }
        for key in ["parent_feedback", "handoff_only"] {
            if matches!(launcher, Launcher::Package)
                && raw.get(key).and_then(JsonValue::as_bool) == Some(true)
            {
                return Err(format!("{key} policies require the Python MCP adapter"));
            }
        }
        if matches!(launcher, Launcher::Package) && raw.get("max_changed_files").is_some() {
            return Err("max_changed_files policies require a standalone worker".into());
        }
        if raw
            .get("check_inputs")
            .is_some_and(|pins| pins.as_object().is_none())
        {
            return Err("Invalid policy.check_inputs".into());
        }
        let engine = engine.to_owned();
        if matches!(launcher, Launcher::Package)
            && (raw.get("model").is_some() || raw.get("max_context_bytes").is_some())
        {
            return Err("Per-policy model or context overrides require a standalone worker".into());
        }
        let model = match raw.get("model") {
            None => None,
            Some(value) => {
                let name = value
                    .as_str()
                    .filter(|name| crate::model_client::valid_model_name(name))
                    .ok_or("Invalid policy.model")?;
                Some(name.to_owned())
            }
        };
        let str_list = |key: &str| -> Result<Vec<String>, String> {
            let arr = raw
                .get(key)
                .and_then(JsonValue::as_array)
                .ok_or_else(|| format!("Missing policy.{key}"))?;
            arr.iter()
                .map(|v| {
                    v.as_str()
                        .map(String::from)
                        .ok_or_else(|| format!("Invalid string in policy.{key}"))
                })
                .collect()
        };
        let write = str_list("write")?;
        let create = str_list("create")?;
        if let Some(name) = raw.get("return_file") {
            let name = name.as_str().ok_or("Invalid policy.return_file")?;
            if !write.iter().chain(&create).any(|p| p == name) {
                return Err("policy.return_file is outside the writable scope".into());
            }
        }
        let checks = str_list("checks")?;
        for name in write.iter().chain(&create) {
            if name == "AGENTS.md" || name.starts_with(".sky-agent/") || name.starts_with(".codex/")
            {
                return Err("The agent integration policy is not a worker-editable input".into());
            }
        }
        if let Some(paths) = raw.get("scoped_inputs") {
            let paths = paths.as_array().ok_or("Invalid scoped input policy")?;
            let scoped: BTreeSet<&str> = paths
                .iter()
                .map(|v| v.as_str().ok_or("Invalid scoped input policy"))
                .collect::<Result<_, _>>()?;
            if !write.iter().all(|name| scoped.contains(name.as_str())) {
                return Err("Invalid scoped input policy".into());
            }
            if let Some(pins) = raw.get("check_inputs") {
                let pins = pins.as_object().ok_or("Invalid scoped input policy")?;
                if !pins.iter().all(|(name, _)| scoped.contains(name.as_str())) {
                    return Err("Invalid scoped input policy".into());
                }
            }
            if raw.get("exclude_media").and_then(JsonValue::as_bool) == Some(true) {
                return Err("Invalid media exclusion policy".into());
            }
        } else if raw.get("exclude_media").is_some()
            && raw.get("exclude_media").and_then(JsonValue::as_bool) != Some(true)
        {
            return Err("Invalid media exclusion policy".into());
        }
        if let Some(build) = raw.get("include_build_files") {
            let build = build.as_array().ok_or("Invalid exact build input policy")?;
            if !build.iter().all(|name| name.as_str().is_some()) {
                return Err("Invalid exact build input policy".into());
            }
        }
        let number = |key| {
            raw.get(key)
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("Invalid policy.{key}"))
        };
        let check_timeout = number("check_timeout")?;
        let max_context_bytes = match raw.get("max_context_bytes") {
            None => None,
            Some(value) => {
                let n = value
                    .as_u64()
                    .filter(|n| (1..=crate::sealed::MAX_CONTEXT_BUDGET).contains(n))
                    .ok_or("Invalid policy.max_context_bytes")?;
                Some(n)
            }
        };
        let max_changed_files = match raw.get("max_changed_files") {
            None => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .filter(|n| (1..=64).contains(n))
                    .ok_or("Invalid policy.max_changed_files")? as usize,
            ),
        };
        let max_jobs = number("max_jobs")?;
        let max_parallel = number("max_parallel")?;
        if !(1..=64).contains(&max_jobs)
            || !(1..=8).contains(&max_parallel)
            || !(1..=120).contains(&check_timeout)
            || !(1..=MAX_CHECKS).contains(&checks.len())
            || !(1..=MAX_WRITABLE_PATHS).contains(&(write.len() + create.len()))
        {
            return Err("Invalid delegation limits".into());
        }
        Ok(Self {
            raw,
            project,
            installation,
            engine,
            model,
            write,
            create,
            checks,
            check_timeout,
            max_context_bytes,
            max_changed_files,
            max_jobs: max_jobs as usize,
            max_parallel: max_parallel as usize,
        })
    }
}
