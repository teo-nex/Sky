//! Explicit trusted-project dependency preparation. Never invoked during inference.
use super::{Opts, selection, util};
use sky::json::JsonValue;
use std::fs;
use std::path::Path;
use std::process::Stdio;

fn inspect(cli: &sky::container_engine::Engine, name: &str) -> Result<JsonValue, String> {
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
    let rows: JsonValue = sky::json::parse_control(text).map_err(|_| "Invalid image inspection")?;
    Ok(rows
        .as_array()
        .and_then(|rows| rows.first())
        .cloned()
        .unwrap_or(JsonValue::Null))
}

/// Remove the random base tag this run created, without ever deleting the
/// pinned base image itself. `image rm` on the final tag of an image deletes
/// the image, so pruning happens only when the image carries at least one tag
/// beyond ours and the removal is guaranteed to be a pure untag. A base image
/// with no other tags keeps this run's tag: leftover evidence is acceptable,
/// destroyed user content is not.
fn prune_base_tag(cli: &sky::container_engine::Engine, tag: &str, image_id: &str) {
    let Ok(row) = inspect(cli, tag) else { return };
    if row.get("Id").and_then(JsonValue::as_str) != Some(image_id) {
        return;
    }
    let real_tags = row
        .get("RepoTags")
        .and_then(JsonValue::as_array)
        .map(|tags| {
            tags.iter()
                .filter_map(JsonValue::as_str)
                .filter(|name| *name != "<none>:<none>")
                .count()
        })
        .unwrap_or(0);
    if real_tags < 2 {
        return;
    }
    let _ = cli
        .command()
        .args(["image", "rm", tag])
        .stdin(Stdio::null())
        .output();
}

/// Unwind for resources this run creates: the random base tag is pruned on
/// every exit path where that is provably a pure untag, and the partial
/// output tree is removed unless the run completed and published it.
struct Cleanup<'a> {
    cli: &'a sky::container_engine::Engine,
    out: &'a Path,
    image_id: &'a str,
    tag: Option<String>,
    keep: bool,
}
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if let Some(tag) = self.tag.take() {
            prune_base_tag(self.cli, &tag, self.image_id);
        }
        if !self.keep {
            let _ = fs::remove_dir_all(self.out);
        }
    }
}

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
    // create_dir is exclusive, so everything under `out` belongs to this run
    // and the unwind may remove the whole tree on failure.
    let mut cleanup = Cleanup {
        cli: &cli,
        out: &out,
        image_id,
        tag: None,
        keep: false,
    };
    let src = out.join("source");
    util::ensure_dir(&src, 0o700)?;
    for (name, snap) in files {
        let path = src.join(name);
        util::ensure_dir(path.parent().ok_or("Invalid source")?, 0o700)?;
        util::write_new(&path, &snap.bytes, 0o644)?;
    }
    if inspect(&cli, image)?.get("Id").and_then(JsonValue::as_str) != Some(image_id) {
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
        cleanup.tag = Some(refname.clone());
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
        || inspect(&cli, &reference)?.get("Id").and_then(JsonValue::as_str) != Some(image_id)
    {
        return Err("Build failed or base changed; inspect build.log".into());
    }
    let result = inspect(&cli, tag)?;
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
    // The evidence directory is published from here on; the unwind below only
    // prunes the random base tag once it is no longer needed by anything.
    cleanup.keep = true;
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
