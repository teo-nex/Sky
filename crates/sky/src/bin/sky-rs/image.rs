//! Explicit trusted-project dependency preparation. Never invoked during inference.
use super::{Opts, selection, util};
use sky::json::JsonValue;
use std::fs;
use std::path::Path;
use std::process::Stdio;

pub fn prepare(base: &Path, opts: &Opts) -> Result<i32, String> {
    let text = sky::contract::read_control_file(&base.join("runtime/engine.json"))?;
    let cfg: JsonValue =
        sky::json::parse_control(&text).map_err(|_| "Invalid engine configuration")?;
    let cli = sky::container_engine::Engine::load(&cfg)?;
    let image_id = cfg
        .get("image_id")
        .and_then(JsonValue::as_str)
        .ok_or("Missing pinned base image")?;
    let image = cfg
        .get("image")
        .and_then(JsonValue::as_str)
        .ok_or("Missing pinned base reference")?;
    let tag = opts.one("tag").ok_or("Supply --tag sky-NAME:VERSION")?;
    let valid = |s: &str| {
        !s.is_empty()
            && s.as_bytes()[0].is_ascii_alphanumeric()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    };
    if !tag
        .strip_prefix("sky-")
        .and_then(|s| s.split_once(':'))
        .is_some_and(|(a, b)| valid(a) && valid(b))
    {
        return Err("Invalid owned image tag".into());
    }
    let project = Path::new(opts.one("project").ok_or("Missing --project")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let output = Path::new(
        opts.one("output")
            .ok_or("Supply a new --output directory")?,
    );
    let out = output
        .parent()
        .ok_or("Invalid output")?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join(output.file_name().ok_or("Invalid output")?);
    if project.starts_with(&out)
        || out.starts_with(&project)
        || out.starts_with(base)
        || base.starts_with(&out)
    {
        return Err("Project, installation and output must be disjoint".into());
    }
    let selected = selection::select(&project, None)?;
    let files = &selected.files;
    let unlocked = opts.flag("allow-unlocked");
    let node = files.contains_key("package.json");
    let rust = files.contains_key("Cargo.toml");
    let go = files.contains_key("go.mod");
    if !(node || rust || go) {
        return Err("Missing supported root dependency manifest".into());
    }
    if !unlocked
        && (node && !files.contains_key("package-lock.json")
            || rust && !files.contains_key("Cargo.lock"))
    {
        return Err("Missing dependency lockfile. Supply --allow-unlocked explicitly".into());
    }
    fs::create_dir(&out).map_err(|e| e.to_string())?;
    util::set_mode(&out, 0o700)?;
    let src = out.join("source");
    util::ensure_dir(&src, 0o700)?;
    for (name, snap) in files {
        let path = src.join(name);
        util::ensure_dir(path.parent().ok_or("Invalid source")?, 0o700)?;
        util::write_new(&path, &snap.bytes, 0o644)?;
    }
    let inspect = |name: &str| -> Result<JsonValue, String> {
        let out = cli
            .command()
            .args(["image", "inspect", name])
            .stdin(Stdio::null())
            .output()
            .map_err(|_| "Cannot inspect image")?;
        if !out.status.success() {
            return Err("Image not installed".into());
        }
        let text = std::str::from_utf8(&out.stdout).map_err(|_| "Invalid image inspection")?;
        let rows: JsonValue =
            sky::json::parse_control(text).map_err(|_| "Invalid image inspection")?;
        Ok(rows
            .as_array()
            .and_then(|rows| rows.first())
            .cloned()
            .unwrap_or(JsonValue::Null))
    };
    if inspect(image)?.get("Id").and_then(JsonValue::as_str) != Some(image_id) {
        return Err("Pinned base image changed".into());
    }
    let reference = if image.starts_with("sha256:") {
        let refname = format!("sky-base:{}", super::unique_id());
        if !cli
            .command()
            .args(["tag", image_id, &refname])
            .status()
            .map_err(|_| "Cannot tag base")?
            .success()
        {
            return Err("Cannot pin local build base".into());
        }
        refname
    } else {
        image.to_owned()
    };
    let mut dockerfile = format!(
        "FROM {reference}\nUSER root\nCOPY source /opt/sky/dependency-source\nWORKDIR /opt/sky/dependency-source\n"
    );
    if node {
        let lock = if files.contains_key("package-lock.json") {
            "package-lock.json"
        } else {
            "package.json"
        };
        util::write_new(
            &out.join("project.sha256"),
            format!("{}  {lock}\n", files[lock].sha256).as_bytes(),
            0o600,
        )?;
        dockerfile.push_str("RUN mkdir -p /opt/sky/node-deps/project && cp package*.json /opt/sky/node-deps/project/\nWORKDIR /opt/sky/node-deps/project\n");
        let install = if lock == "package.json" {
            "npm install --package-lock=true"
        } else {
            "npm ci"
        };
        let peers = if opts.flag("legacy-peer-deps") {
            " --legacy-peer-deps"
        } else {
            ""
        };
        dockerfile.push_str(&format!("RUN {install}{peers} --ignore-scripts --no-audit --no-fund\nCOPY project.sha256 /opt/sky/node-deps/project.sha256\nWORKDIR /opt/sky/dependency-source\n"));
    }
    if rust {
        dockerfile.push_str(if files.contains_key("Cargo.lock") {
            "RUN CARGO_HOME=/opt/sky/cargo cargo fetch --locked\n"
        } else {
            "RUN CARGO_HOME=/opt/sky/cargo cargo fetch\n"
        });
    }
    if go {
        dockerfile.push_str("RUN GOMODCACHE=/opt/sky/go-mod go mod download\n");
    }
    dockerfile.push_str("WORKDIR /\n");
    util::write_new(&out.join("Dockerfile"), dockerfile.as_bytes(), 0o600)?;
    let project_files = JsonValue::Object(
        selected
            .baselines()
            .into_iter()
            .map(|(name, sha256)| (name, util::s(sha256)))
            .collect(),
    );
    let inputs = util::obj(vec![
        ("project_files", project_files),
        ("base_id", util::s(image_id)),
        ("allow_unlocked", JsonValue::Bool(unlocked)),
    ]);
    util::write_new(
        &out.join("INPUTS.json"),
        sky::json::stringify(&inputs).as_bytes(),
        0o600,
    )?;
    let log = fs::File::create_new(out.join("build.log")).map_err(|e| e.to_string())?;
    let status = cli
        .command()
        .args(["build", "--pull=false", "-t", tag])
        .arg(&out)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .status()
        .map_err(|_| "Cannot execute image build")?;
    if !status.success()
        || inspect(&reference)?.get("Id").and_then(JsonValue::as_str) != Some(image_id)
    {
        return Err("Build failed or base changed; inspect build.log".into());
    }
    let result = inspect(tag)?;
    if result
        .get("Config")
        .and_then(|config| config.get("Volumes"))
        .and_then(JsonValue::as_object)
        .is_some_and(|volumes| !volumes.is_empty())
    {
        return Err("Result image has implicit mounts".into());
    }
    util::write_new(
        &out.join("IMAGE.json"),
        sky::json::stringify(&result).as_bytes(),
        0o600,
    )?;
    let result_id = result.get("Id").cloned().unwrap_or(JsonValue::Null);
    let evidence = out.to_str().expect("path contains invalid UTF-8 characters");
    println!(
        "{}",
        util::obj(vec![
            ("ok", JsonValue::Bool(true)),
            ("image", result_id),
            ("base", util::s(image_id)),
            ("network_during_preparation", JsonValue::Bool(true)),
            ("model_calls", util::n(0)),
            ("evidence", util::s(evidence)),
        ])
    );
    Ok(0)
}
