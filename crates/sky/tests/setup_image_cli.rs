// SPDX-License-Identifier: MPL-2.0
//! Exercise installation and image preparation through the released CLI interface.
#![cfg(unix)]

use sky::json::{self, JsonValue};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_sky-rs");

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-image-{}-{nonce}-{sequence}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .current_dir(&self.0)
            .args(args)
            .env("PATH", &self.0)
            .output()
            .unwrap()
    }
    fn install(&self, base: &Path) {
        success(self.cli(&["install", "--prefix", base.to_str().unwrap()]));
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn success(out: Output) -> JsonValue {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap()
}

fn error(out: Output) -> String {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let doc = json::parse(std::str::from_utf8(&out.stderr).unwrap()).unwrap();
    doc.get("error").unwrap().as_str().unwrap().to_string()
}

#[test]
fn fresh_installation_work_error_links_to_available_setup_help() {
    let dir = Fixture::new();
    let base = dir.0.join("install");
    dir.install(&base);
    let installed = |args: &[&str]| {
        Command::new(base.join("bin/sky-rs"))
            .current_dir(&dir.0)
            .env("HOME", &dir.0)
            .args(args)
            .output()
            .unwrap()
    };
    let base_path = base.to_str().unwrap();
    success(installed(&["work", "--base", base_path, "--prepare"]));
    let work = installed(&["work", "--base", base_path]);
    assert_eq!(work.status.code(), Some(2), "{work:?}");
    let doc = json::parse(std::str::from_utf8(&work.stderr).unwrap()).unwrap();
    assert!(doc.get("error").unwrap().as_str().unwrap().contains("Sky setup is incomplete"));
    let next = doc.get("next_step").unwrap().as_str().unwrap();
    assert!(next.contains("sky-rs setup --help"), "{next}");
    let help = installed(&["setup", "--help"]);
    assert!(help.status.success(), "{help:?}");
    assert!(std::str::from_utf8(&help.stdout).unwrap().contains("usage: sky-rs setup"));
}

#[test]
fn setup_requires_an_installation_and_an_existing_explicit_python() {
    let dir = Fixture::new();
    let base = dir.0.join("install");
    let args = [
        "setup",
        "--base",
        base.to_str().unwrap(),
        "--model",
        "fixture",
        "--engine",
        "host",
    ];
    assert!(error(dir.cli(&args)).contains("installed Sky prefix"));
    assert!(!base.exists());
    dir.install(&base);
    let mut invalid = args.to_vec();
    invalid.extend(["--python", "./missing-python"]);
    assert!(error(dir.cli(&invalid)).contains("missing-python"));
    assert!(!base.join("config.json").exists());
    assert!(!base.join("runtime/engine.json").exists());

    let python = dir.0.join("chosen-python");
    fs::write(&python, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&python, fs::Permissions::from_mode(0o700)).unwrap();
    let mut valid = args.to_vec();
    valid.extend(["--python", "./chosen-python"]);
    let doc = success(dir.cli(&valid));
    assert_eq!(doc.get("credentials_saved").unwrap().as_bool(), Some(false));
    let stored = fs::read_to_string(base.join("runtime/python.path")).unwrap();
    assert_eq!(Path::new(stored.trim_end()), python);
}

#[test]
fn docker_and_podman_ids_and_output_paths_support_prepare_and_build_diagnostics() {
    let dir = Fixture::new();
    // AF_UNIX limits addresses to about 100 bytes. Typical temporary paths
    // fit; a short relative bind also supports long workspace/TMPDIR paths.
    let socket = dir.0.join("engine.sock");
    let (listener, socket) = if socket.as_os_str().len() < 100 {
        (UnixListener::bind(&socket).unwrap(), socket)
    } else {
        let short = format!(".sky-image-{}.sock", std::process::id());
        (
            UnixListener::bind(&short).unwrap(),
            std::env::current_dir().unwrap().join(short),
        )
    };
    drop(listener);
    struct SocketPath(PathBuf);
    impl Drop for SocketPath {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _unlink = SocketPath(socket.clone());
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    let endpoint = format!("unix://{}", socket.display());
    let digest = "a".repeat(64);
    let id = format!("sha256:{digest}");
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    let project = dir.0.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
    fs::write(project.join("Cargo.lock"), "version = 3\n").unwrap();

    for engine in ["podman", "docker"] {
        let cli = dir.0.join(engine);
        let observed_id = if engine == "podman" { &digest } else { &id };
        // Accept both engines' global endpoint options before the subcommand.
        let script = format!(
            r#"#!/bin/sh
[ "$1" != "--remote" ] || shift
[ "$1" != "--url" ] && [ "$1" != "--host" ] || shift 2
case "$1 $2" in
  'image inspect') printf '%s\n' '[{{"Id":"{observed_id}","Os":"linux","Architecture":"{arch}","Config":{{}},"RepoTags":["original:tag","sky-base:test"]}}]' ;;
  'tag '*|'image rm') exit 0 ;;
  'build '*) case "$4" in sky-fail:*) echo 'intentional build diagnostic' >&2; exit 72 ;; esac ;;
  *) echo "unexpected engine command $*" >&2; exit 19 ;;
esac
"#
        );
        fs::write(&cli, script).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let base = dir.0.join(format!("install-{engine}"));
        dir.install(&base);
        let base = base.to_str().unwrap();
        success(dir.cli(&[
            "setup",
            "--base",
            base,
            "--engine",
            engine,
            "--model",
            "fixture",
            "--engine-endpoint",
            &endpoint,
            "--image",
            &id,
        ]));
        let cfg =
            json::parse(&fs::read_to_string(Path::new(base).join("runtime/engine.json")).unwrap())
                .unwrap();
        assert_eq!(cfg.get("image_id").unwrap().as_str(), Some(id.as_str()));
        let prepare = |output: &str, tag: &str| {
            dir.cli(&[
                "prepare-image",
                "--base",
                base,
                "--project",
                "project",
                "--output",
                output,
                "--tag",
                tag,
            ])
        };
        let absolute = dir.0.join(format!("{engine}-absolute"));
        for output in [
            format!("{engine}-bare"),
            format!("./{engine}-dot"),
            absolute.display().to_string(),
        ] {
            let result = success(prepare(&output, "sky-pass:test"));
            assert_eq!(result.get("image").unwrap().as_str(), Some(id.as_str()));
            assert!(dir.0.join(&output).join("IMAGE.json").is_file());
        }
        let failed = format!("{engine}-failed");
        let reason = error(prepare(&failed, "sky-fail:test"));
        let (_, log) = reason.split_once("inspect ").unwrap();
        let log = Path::new(log);
        assert!(
            fs::read_to_string(log)
                .unwrap()
                .contains("intentional build diagnostic")
        );
        assert_eq!(fs::metadata(log).unwrap().permissions().mode() & 0o077, 0);
        assert!(!dir.0.join(&failed).join("IMAGE.json").exists());
        if !dir.0.join(&failed).exists() {
            success(prepare(&failed, "sky-pass:test"));
        }
    }
}
