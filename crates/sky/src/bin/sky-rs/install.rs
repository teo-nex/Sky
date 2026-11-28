//! Install the currently running Rust binary in a new private prefix. Uninstall
//! requires its ownership marker; never recursively remove an arbitrary --base.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::util::{obj, s};
use super::{Opts, VERSION, util};
use sky::json::JsonValue;

fn executable() -> &'static str {
    if cfg!(windows) {
        "bin/sky-rs.exe"
    } else {
        "bin/sky-rs"
    }
}

pub fn install(prefix: &Path, expected: Option<&str>) -> Result<JsonValue, String> {
    if !prefix.is_absolute() || prefix.file_name().is_none() || prefix.symlink_metadata().is_ok() {
        return Err("Install requires a new absolute --prefix".into());
    }
    let parent = prefix
        .parent()
        .ok_or("Invalid prefix")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let prefix = parent.join(prefix.file_name().ok_or("Invalid prefix")?);
    let bytes =
        fs::read(std::env::current_exe().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let digest = sky::sha256::hex(&bytes);
    if expected.is_some_and(|hash| hash != digest) {
        return Err("Executable SHA-256 does not match the supplied digest".into());
    }
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(&prefix).map_err(|e| e.to_string())?;

    util::ensure_dir(&prefix.join("bin"), 0o700)?;
    util::write_new(&prefix.join(executable()), &bytes, 0o700)?;
    let marker = obj(vec![
        ("owner", s("sky-rs")),
        ("version", s(VERSION)),
        ("prefix", s(prefix.display().to_string())),
        ("binary_sha256", s(digest)),
    ]);
    util::save_json(&prefix.join("INSTALL.json"), &marker)?;
    Ok(obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("installed", s(prefix.display().to_string())),
        (
            "command",
            s(prefix.join(executable()).display().to_string()),
        ),
    ]))
}

pub fn verify(prefix: &Path) -> Result<JsonValue, String> {
    let root = prefix.canonicalize().map_err(|e| e.to_string())?;
    let marker = util::read_json(&root.join("INSTALL.json"), 8192)?;
    if util::get_str(&marker, "owner") != Some("sky-rs")
        || util::get_str(&marker, "prefix") != root.to_str()
    {
        return Err("Not an owned standalone installation".into());
    }
    let bin = root.join(executable());
    if !bin.symlink_metadata().is_ok_and(|m| m.is_file())
        || !root
            .join("bin")
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir())
    {
        return Err("Invalid installed executable".into());
    }
    let hash = sky::sha256::hex(&fs::read(bin).map_err(|e| e.to_string())?);
    if Some(hash.as_str()) != util::get_str(&marker, "binary_sha256") {
        return Err("Installed executable changed".into());
    }
    Ok(obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("binary_sha256", s(hash)),
    ]))
}

pub fn uninstall(prefix: &Path, opts: &Opts) -> Result<JsonValue, String> {
    if !opts.flag("yes") {
        return Err("Use uninstall --yes after archiving your results".into());
    }
    let root = prefix.canonicalize().map_err(|e| e.to_string())?;
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if root.parent().is_none()
        || home
            .as_ref()
            .is_some_and(|p| p == &root || p.starts_with(&root))
    {
        return Err("Refusing to remove a home directory or its ancestor".into());
    }
    verify(&root)?;
    if cfg!(windows)
        && std::env::current_exe()
            .map_err(|e| e.to_string())?
            .starts_with(&root)
    {
        return Err("Run uninstall from the original binary outside this prefix".into());
    }
    let allowed: BTreeSet<&str> = [
        executable(),
        "INSTALL.json",
        "config.json",
        "runtime/engine.json",
        "runtime/python.path",
        "auth/session.lock",
        "auth/chatgpt.json",
        "auth/host-id",
    ]
    .into_iter()
    .collect();
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut todo = vec![root.clone()];
    while let Some(dir) = todo.pop() {
        dirs.push(dir.clone());
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let relative = path
                .strip_prefix(&root)
                .map_err(|_| "Invalid installation path")?;
            let name = relative
                .to_str()
                .ok_or("Non-Unicode installation entry")?
                .replace('\\', "/");
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if name.starts_with("runs/") && !opts.flag("purge") {
                return Err("Archive run evidence or explicitly pass --purge".into());
            }
            let policy = name
                .strip_prefix("policies/")
                .and_then(|s| s.strip_suffix(".json"))
                .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            if kind.is_dir()
                && (matches!(
                    name.as_str(),
                    "runs" | "policies" | "auth" | "bin" | "runtime" | "integrations"
                ) || name.starts_with("runs/"))
            {
                todo.push(path);
            } else if (kind.is_file() && (allowed.contains(name.as_str()) || policy))
                || (name.starts_with("runs/") && !kind.is_dir())
            {
                files.push(path);
            } else {
                return Err(format!("Unrecognized entry prevents uninstall: {name}"));
            }
        }
    }
    if root.join("auth/chatgpt.json").exists() {
        if !super::oauth::runtime()?.block_on(super::oauth::logout(&root))? {
            eprintln!(
                "Remote session revocation not confirmed. Disconnect Sky in ChatGPT settings."
            );
        }
    }
    for file in files {
        fs::remove_file(file).map_err(|e| e.to_string())?;
    }
    // remove_dir refuses new/unrecognized content introduced after preflight.
    for dir in dirs.into_iter().rev() {
        fs::remove_dir(dir).map_err(|e| e.to_string())?;
    }
    Ok(obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("removed", s(root.display().to_string())),
    ]))
}
