//! Explicit, operator-only engine setup. Never called by run, MCP or a worker.
use super::Opts;
use ring::digest;
use std::fs;
use std::io::Write;
use std::path::Path;
#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

fn step(program: &Path, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| format!("Cannot start {}: {e}", program.display()))?;
    let end = Instant::now() + Duration::from_secs(600);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("{} exited with {status}", program.display()))
            };
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Engine setup step timed out; inspect the system before retrying".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

async fn download(url: &str, file: &Path, expected: &str, limit: u64) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|_| "Cannot start TLS")?;
    let mut res = client
        .get(url)
        .send()
        .await
        .map_err(|_| "Cannot download engine artifact")?;
    if !res.status().is_success() {
        return Err(format!("Engine download HTTP {}", res.status().as_u16()));
    }
    let mut output = fs::File::create_new(file).map_err(|e| e.to_string())?;
    let mut size = 0u64;
    let mut sha = digest::Context::new(&digest::SHA256);
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| "Incomplete engine download")?
    {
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

#[cfg(target_os = "linux")]
fn prepare() -> Result<(), String> {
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
        if !sources
            .iter()
            .any(|p| fs::read_to_string(p).is_ok_and(|s| s.contains(&origin)))
        {
            let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
            let key = temp.path().join("docker.asc");
            super::oauth::runtime()?.block_on(download(
                &format!("{origin}/gpg"),
                &key,
                "1500c1f56fa9e26b9b8f42452a553675796ade0807cdce11975eb98170b3a570",
                1_048_576,
            ))?;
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
    Ok(())
}

#[cfg(target_os = "macos")]
fn prepare() -> Result<(), String> {
    if !Path::new("/Applications/Docker.app").is_dir() {
        if std::env::consts::ARCH != "aarch64" {
            return Err("Pinned automatic installation requires Apple Silicon".into());
        }
        let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let dmg = temp.path().join("Docker.dmg");
        super::oauth::runtime()?.block_on(download(
            "https://desktop.docker.com/mac/main/arm64/247138/Docker.dmg",
            &dmg,
            "cb8b2d63b312173df166aef3da4cdb92a8cd6ac66947fba026745fa7890eb5df",
            2 << 30,
        ))?;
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
    )
}

#[cfg(windows)]
fn prepare() -> Result<(), String> {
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
            step(
                &sys.join("WindowsPowerShell/v1.0/powershell.exe"),
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$p=Start-Process (Join-Path $env:SystemRoot 'System32\\wsl.exe') -ArgumentList '--install','--no-distribution' -Verb RunAs -PassThru -Wait; exit $p.ExitCode",
                ],
            )?;
            return Err("Restart Windows after enabling WSL2, then rerun engine setup".into());
        }
        let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let exe = temp.path().join("Docker Desktop Installer.exe");
        super::oauth::runtime()?.block_on(download(
            "https://desktop.docker.com/win/main/amd64/247138/Docker%20Desktop%20Installer.exe",
            &exe,
            "98b24fd6f56313899953ca4d2ed05645d69963b598143b75c6585fa4f7f639b2",
            2 << 30,
        ))?;
        step(&exe, &["install", "--user", "--backend=wsl-2", "--quiet"])?;
    }
    Command::new(if app.is_file() { app } else { global })
        .spawn()
        .map_err(|_| "Cannot start Docker Desktop")?;
    Ok(())
}

pub fn run(opts: &Opts) -> Result<i32, String> {
    if !opts.flag("install-engine") {
        return Err("Pass --install-engine to authorize Docker installation/start and OS permission prompts".into());
    }
    prepare()?;
    println!(
        "{{\"ok\":true,\"next\":\"Wait for the local engine, then run setup with a pinned Linux image.\"}}"
    );
    Ok(0)
}
