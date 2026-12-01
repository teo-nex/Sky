//! Explicit, operator-only engine setup. Never called by run, MCP or a worker.
use super::Opts;
use ring::digest;
use std::fs;
use std::io::Write;
use std::path::Path;
#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

fn run_step(program: &Path, args: &[&str]) -> Result<ExitStatus, String> {
    let mut child = Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| format!("Cannot start {}: {e}", program.display()))?;
    let end = Instant::now() + Duration::from_secs(600);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(status);
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Engine setup step timed out; inspect the system before retrying".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn step(program: &Path, args: &[&str]) -> Result<(), String> {
    let status = run_step(program, args)?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} exited with {status}", program.display()))
    }
}

const ENGINE_READY: &str = "Wait for the local engine, then run setup with a pinned Linux image.";

#[cfg(any(windows, test))]
fn wsl_setup_next(code: Option<i32>) -> Result<&'static str, String> {
    match code {
        Some(0 | 3010 | 1641) => {
            Ok("Restart Windows after enabling WSL2, then rerun engine setup.")
        }
        Some(code) => Err(format!("WSL setup exited with code {code}")),
        None => Err("WSL setup was interrupted".into()),
    }
}

fn download(url: &str, file: &Path, expected: &str, limit: u64) -> Result<(), String> {
    let parsed = super::net::parse_url(url)?;
    if !parsed.https {
        return Err("Engine artifacts require HTTPS".into());
    }
    let deadline = Instant::now() + Duration::from_secs(600);
    let body_limit = usize::try_from(limit).map_err(|_| "Engine download limit unsupported")?;
    let mut res = super::net::exchange_with_limit("GET", &parsed, &[], &[], deadline, body_limit)
        .map_err(|error| format!("Cannot download engine artifact: {}", error.detail))?;
    if res.status != 200 {
        return Err(format!("Engine download HTTP {}", res.status));
    }
    let mut output = fs::File::create_new(file).map_err(|e| e.to_string())?;
    let mut size = 0u64;
    let mut sha = digest::Context::new(&digest::SHA256);
    while let Some(chunk) = res.read_chunk().map_err(|_| "Incomplete engine download")? {
        size += chunk.len() as u64;
        if size > limit {
            return Err("Engine download exceeds size limit".into());
        }
        sha.update(&chunk);
        output.write_all(&chunk).map_err(|e| e.to_string())?;
    }
    let actual: String = sha
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        return Err("Engine artifact SHA-256 mismatch".into());
    }
    output.sync_all().map_err(|e| e.to_string())
}

#[cfg(any(target_os = "linux", test))]
fn active_apt_source(path: &Path, origin: &str) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let matches_uri = |uri: &str| uri.trim_end_matches('/') == origin;
    if path.extension().and_then(|ext| ext.to_str()) == Some("list") {
        return text.lines().any(|line| {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some(("deb", tail)) = line.split_once(char::is_whitespace) else {
                return false;
            };
            let tail = tail.trim_start();
            let fields = if tail.starts_with('[') {
                let Some((_, rest)) = tail.split_once(']') else {
                    return false;
                };
                rest
            } else {
                tail
            };
            fields.split_whitespace().next().is_some_and(matches_uri)
        });
    }
    // Deb822 options apply to their own stanza; values may continue on
    // indented lines. A stanza is enabled by default.
    let mut enabled = true;
    let (mut binary, mut docker) = (false, false);
    let mut field = String::new();
    for line in text.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            if enabled && binary && docker {
                return true;
            }
            (enabled, binary, docker) = (true, false, false);
            field.clear();
            continue;
        }
        if line.trim_start().starts_with('#') {
            continue;
        }
        let value = if line.starts_with(char::is_whitespace) {
            line.trim()
        } else if let Some((name, value)) = line.split_once(':') {
            field = name.to_ascii_lowercase();
            value.trim()
        } else {
            field.clear();
            continue;
        };
        match field.as_str() {
            "enabled" if value.eq_ignore_ascii_case("no") => enabled = false,
            "types" => binary |= value.split_whitespace().any(|v| v == "deb"),
            "uris" => docker |= value.split_whitespace().any(matches_uri),
            _ => {}
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn prepare() -> Result<&'static str, String> {
    let sudo = Path::new("/usr/bin/sudo");
    if !Path::new("/usr/bin/docker").is_file() {
        let text =
            fs::read_to_string("/etc/os-release").map_err(|_| "Unknown Linux distribution")?;
        let fields: std::collections::BTreeMap<_, _> = text
            .lines()
            .filter_map(|s| s.split_once('='))
            .map(|(k, v)| (k, v.trim_matches('"')))
            .collect();
        let distro = fields
            .get("ID")
            .copied()
            .filter(|s| matches!(*s, "debian" | "ubuntu"))
            .ok_or("Automatic setup supports Debian and Ubuntu")?;
        let suite = fields
            .get("UBUNTU_CODENAME")
            .or(fields.get("VERSION_CODENAME"))
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            .ok_or("Invalid distribution codename")?;
        if std::env::consts::ARCH != "x86_64" {
            return Err("Automatic Linux engine setup requires amd64".into());
        }
        let origin = format!("https://download.docker.com/linux/{distro}");
        let mut sources = vec![PathBuf::from("/etc/apt/sources.list")];
        if let Ok(entries) = fs::read_dir("/etc/apt/sources.list.d") {
            sources.extend(entries.flatten().map(|e| e.path()).filter(|p| {
                matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("sources" | "list")
                )
            }));
        }
        if !sources.iter().any(|p| active_apt_source(p, &origin)) {
            let temp = super::util::TempDir::new()?;
            let key = temp.path().join("docker.asc");
            download(
                &format!("{origin}/gpg"),
                &key,
                "1500c1f56fa9e26b9b8f42452a553675796ade0807cdce11975eb98170b3a570",
                1_048_576,
            )?;
            let src = temp.path().join("docker.sources");
            fs::write(&src,format!("Types: deb\nURIs: {origin}\nSuites: {suite}\nComponents: stable\nArchitectures: amd64\nSigned-By: /etc/apt/keyrings/sky-docker.asc\n")).map_err(|e|e.to_string())?;
            step(
                sudo,
                &["/usr/bin/install", "-d", "-m", "0755", "/etc/apt/keyrings"],
            )?;
            for (from, to) in [
                (&key, "/etc/apt/keyrings/sky-docker.asc"),
                (&src, "/etc/apt/sources.list.d/sky-docker.sources"),
            ] {
                if Path::new(to).symlink_metadata().is_ok() {
                    if !Path::new(to).symlink_metadata().is_ok_and(|m| m.is_file())
                        || fs::read(to).ok() != fs::read(from).ok()
                    {
                        return Err(format!("Conflicting apt configuration: {to}"));
                    }
                } else {
                    step(
                        sudo,
                        &[
                            "/usr/bin/install",
                            "-m",
                            "0644",
                            from.to_str().ok_or("Invalid temporary path")?,
                            to,
                        ],
                    )?;
                }
            }
        }
        step(sudo, &["/usr/bin/apt-get", "update"])?;
        step(
            sudo,
            &[
                "/usr/bin/apt-get",
                "install",
                "-y",
                "--no-remove",
                "docker-ce",
                "docker-ce-cli",
                "containerd.io",
            ],
        )?;
    }
    step(sudo, &["/usr/bin/systemctl", "start", "docker"])?;
    // Group membership is a separate, root-equivalent grant. Never silently add the user.
    Ok(ENGINE_READY)
}

#[cfg(target_os = "macos")]
fn prepare() -> Result<&'static str, String> {
    if !Path::new("/Applications/Docker.app").is_dir() {
        if std::env::consts::ARCH != "aarch64" {
            return Err("Pinned automatic installation requires Apple Silicon".into());
        }
        let temp = super::util::TempDir::new()?;
        let dmg = temp.path().join("Docker.dmg");
        download(
            "https://desktop.docker.com/mac/main/arm64/247138/Docker.dmg",
            &dmg,
            "cb8b2d63b312173df166aef3da4cdb92a8cd6ac66947fba026745fa7890eb5df",
            2 << 30,
        )?;
        let mount = temp.path().join("mount");
        fs::create_dir(&mount).map_err(|e| e.to_string())?;
        let m = mount.to_str().ok_or("Invalid temporary path")?;
        step(
            Path::new("/usr/bin/hdiutil"),
            &[
                "attach",
                "-readonly",
                "-nobrowse",
                "-mountpoint",
                m,
                dmg.to_str().ok_or("Invalid disk path")?,
            ],
        )?;
        let app = mount.join("Docker.app");
        let install = (|| {
            step(
                Path::new("/usr/bin/codesign"),
                &[
                    "--verify",
                    "--deep",
                    "--strict",
                    app.to_str().ok_or("Invalid app path")?,
                ],
            )?;
            step(
                Path::new("/usr/bin/sudo"),
                &[app
                    .join("Contents/MacOS/install")
                    .to_str()
                    .ok_or("Invalid installer path")?],
            )
        })();
        step(Path::new("/usr/bin/hdiutil"), &["detach", m])?;
        install?;
    }
    step(
        Path::new("/usr/bin/open"),
        &["-a", "/Applications/Docker.app"],
    )?;
    Ok(ENGINE_READY)
}

#[cfg(windows)]
fn prepare() -> Result<&'static str, String> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LOCALAPPDATA")?);
    let app = local.join("Programs/DockerDesktop/Docker Desktop.exe");
    let global = PathBuf::from(std::env::var_os("ProgramFiles").ok_or("Missing ProgramFiles")?)
        .join("Docker/Docker/Docker Desktop.exe");
    if !app.is_file() && !global.is_file() {
        if std::env::consts::ARCH != "x86_64" {
            return Err("Pinned Docker installer requires Windows x64".into());
        }
        let sys = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?)
            .join("System32");
        if step(&sys.join("wsl.exe"), &["--status"]).is_err() {
            let status = run_step(
                &sys.join("WindowsPowerShell/v1.0/powershell.exe"),
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$p=Start-Process (Join-Path $env:SystemRoot 'System32\\wsl.exe') -ArgumentList '--install','--no-distribution' -Verb RunAs -PassThru -Wait; exit $p.ExitCode",
                ],
            )?;
            return wsl_setup_next(status.code());
        }
        let temp = super::util::TempDir::new()?;
        let exe = temp.path().join("Docker Desktop Installer.exe");
        download(
            "https://desktop.docker.com/win/main/amd64/247138/Docker%20Desktop%20Installer.exe",
            &exe,
            "98b24fd6f56313899953ca4d2ed05645d69963b598143b75c6585fa4f7f639b2",
            2 << 30,
        )?;
        step(&exe, &["install", "--user", "--backend=wsl-2", "--quiet"])?;
    }
    Command::new(if app.is_file() { app } else { global })
        .spawn()
        .map_err(|_| "Cannot start Docker Desktop")?;
    Ok(ENGINE_READY)
}

pub fn run(opts: &Opts) -> Result<i32, String> {
    if !opts.flag("install-engine") {
        return Err("Pass --install-engine to authorize Docker installation/start and OS permission prompts".into());
    }
    let next = prepare()?;
    println!(
        "{}",
        super::util::obj(vec![
            ("ok", sky::json::JsonValue::Bool(true)),
            ("next", super::util::s(next)),
        ])
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apt_requires_an_enabled_binary_source_with_the_exact_docker_uri() {
        let temp = super::super::util::TempDir::new().unwrap();
        let uri = "https://download.docker.com/linux/debian";
        for (ext, entry, active) in [
            ("list", format!("# deb {uri} bookworm stable\n"), false),
            ("list", format!("deb-src {uri} bookworm stable\n"), false),
            (
                "list",
                format!("deb https://elsewhere.test/ stable main # {uri}\n"),
                false,
            ),
            ("list", format!("deb {uri}-other stable main\n"), false),
            (
                "list",
                format!("deb [arch=amd64 signed-by=/key] {uri}/ bookworm stable\n"),
                true,
            ),
            (
                "sources",
                format!("Types: deb\nURIs: {uri}\nEnabled: no\n"),
                false,
            ),
            (
                "sources",
                format!(
                    "Types: deb-src\nURIs: {uri}\n\nTypes: deb\nURIs: https://elsewhere.test/\n"
                ),
                false,
            ),
            (
                "sources",
                format!(
                    "Types: deb\nURIs: {uri}\nEnabled: no\n\nTypes: deb-src deb\nURIs:\n {uri}/\n"
                ),
                true,
            ),
        ] {
            let path = temp.path().join(format!("docker.{ext}"));
            fs::write(&path, &entry).unwrap();
            assert_eq!(active_apt_source(&path, uri), active, "{entry}");
        }
    }

    #[test]
    fn wsl_reports_reboot_after_success_and_propagates_installation_errors() {
        for code in [0, 3010, 1641] {
            assert!(
                wsl_setup_next(Some(code))
                    .unwrap()
                    .contains("Restart Windows")
            );
        }
        assert!(wsl_setup_next(Some(1603)).unwrap_err().contains("1603"));
        assert!(wsl_setup_next(None).is_err());
    }
}
