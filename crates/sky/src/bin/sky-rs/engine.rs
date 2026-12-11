// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Execution-engine selection.
//!
//! Checks always seal the operator's raw argv. The engine only decides where
//! that argv runs. Missing or unsupported engines never fall back to host.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// macOS Seatbelt (`sandbox-exec`) with a disposable writable workspace.
    NativeMacos,
    /// Ordinary host process. On Linux this is the current non-native backend.
    Host,
    /// Rootless or operator-configured local Podman service.
    Podman,
    /// Local Docker Engine or Docker Desktop.
    Docker,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::NativeMacos => "native_macos",
            Self::Host => "host",
            Self::Podman => "podman",
            Self::Docker => "docker",
        }
    }
}

/// Resolves `--engine` (or `auto`) against the installed engine marker.
pub fn resolve(requested: Option<&str>, installed: Option<&str>) -> Result<Engine, String> {
    let requested = requested.unwrap_or("auto");
    let engine = match requested {
        "auto" => match installed
            .ok_or("Missing or invalid engine marker; refusing to select a fallback")?
        {
            "native_macos" => Engine::NativeMacos,
            "host" => return Err(
                "Host checks are unsandboxed; explicitly select --engine host for trusted checks"
                    .into(),
            ),
            "podman" => Engine::Podman,
            "docker" => Engine::Docker,
            other => return Err(format!("unknown installed engine '{other}'")),
        },
        "native" | "native_macos" => Engine::NativeMacos,
        "host" => Engine::Host,
        "podman" => Engine::Podman,
        "docker" => Engine::Docker,
        other => return Err(format!("unknown engine '{other}'")),
    };
    match engine {
        Engine::NativeMacos if !cfg!(target_os = "macos") => {
            Err("native macOS sandbox is only available on macOS".into())
        }
        Engine::Podman | Engine::Docker if installed != Some(engine.name()) => Err(format!(
            "Configure a pinned {} image and local endpoint with setup first",
            engine.name()
        )),
        _ => Ok(engine),
    }
}

#[derive(Debug)]
pub struct Availability {
    pub native_macos: bool,
    pub python3: Option<PathBuf>,
    pub podman: Option<PathBuf>,
    pub docker: Option<PathBuf>,
}

pub fn detect() -> Availability {
    Availability {
        native_macos: cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").is_file(),
        python3: find_executable("python3"),
        podman: find_executable("podman"),
        docker: find_executable("docker"),
    }
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use rustix::fs::{Access, AtFlags, CWD, accessat};
        accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Finds an executable by name in `PATH`, without spawning anything.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return is_executable(&path).then_some(path);
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let mut candidate = dir.join(name);
        if cfg!(windows) && candidate.extension().is_none() {
            candidate.set_extension("exe");
        }
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Reads `<base>/runtime/engine.json` without trusting optional fields.
pub fn installed(base: &Path) -> Option<String> {
    let text = std::fs::read_to_string(base.join("runtime/engine.json")).ok()?;
    let value = sky::json::parse(&text).ok()?;
    value
        .get("engine")
        .and_then(sky::json::JsonValue::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn tool_requires_execute_permission() {
        use std::os::unix::fs::PermissionsExt;
        let temp = super::super::util::TempDir::new().unwrap();
        let executable = temp.path().join("tool");
        std::fs::write(&executable, b"fixture").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_executable(executable.to_str().unwrap()), None);
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            find_executable(executable.to_str().unwrap()),
            Some(executable)
        );
    }

    #[test]
    fn auto_prefers_installed_native_engine() {
        let native = resolve(None, Some("native_macos"));
        if cfg!(target_os = "macos") {
            assert_eq!(native.unwrap(), Engine::NativeMacos);
        } else {
            assert!(native.unwrap_err().contains("macOS"));
        }
        assert!(resolve(None, None).is_err());
        assert!(resolve(None, Some("host")).is_err());
        assert_eq!(resolve(Some("host"), None).unwrap(), Engine::Host);
    }

    #[test]
    fn container_engines_fail_explicitly() {
        assert!(resolve(Some("podman"), None).is_err());
        assert!(resolve(Some("docker"), None).is_err());
        assert_eq!(resolve(None, Some("docker")).unwrap(), Engine::Docker);
    }

    #[test]
    fn explicit_native_is_platform_gated() {
        let result = resolve(Some("native"), None);
        if cfg!(target_os = "macos") {
            assert_eq!(result.unwrap(), Engine::NativeMacos);
        } else {
            assert!(result.unwrap_err().contains("macOS"));
        }
    }
}
