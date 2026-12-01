use super::{Opts, runner, selection, unique_id, util};
use std::path::{Path, PathBuf};

fn workspace_path(requested: &Path) -> Result<PathBuf, String> {
    let parent = requested
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(|e| e.to_string())?;
    Ok(parent.join(requested.file_name().ok_or("Invalid workspace")?))
}

pub fn run(base: &Path, opts: &Opts) -> Result<i32, String> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .ok_or("No home directory")?;
    let requested = opts
        .one("workspace")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("Sky"));
    let project = workspace_path(&requested)?;
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    if project == home || project.starts_with(&base) || base.starts_with(&project) {
        return Err("Choose a dedicated workspace outside the installation".into());
    }
    let inputs = project.join("Inputs");
    for dir in [&project, &inputs] {
        if dir.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            return Err("Workspace directories must not be links".into());
        }
    }
    if opts.flag("prepare") {
        util::ensure_dir(&project, 0o700)?;
        util::ensure_dir(&inputs, 0o700)?;
        super::print_json(&util::obj(vec![
            ("workspace", util::s(project.display().to_string())),
            ("inputs", util::s(inputs.display().to_string())),
            (
                "task",
                util::s(project.join("TASK.md").display().to_string()),
            ),
        ]));
        return Ok(0);
    }
    let mut run = Opts::default();
    run.flags.insert("scoped".into());
    if !cfg!(windows) {
        run.flags.insert("apply".into());
    }
    let report = format!("Result-{}.md", unique_id());
    let check = format!("sky-file-check markdown {report}");
    for (key, value) in [
        ("project", project.to_str().ok_or("Non-Unicode workspace")?),
        ("task-file", "TASK.md"),
        ("create", &report),
        ("check", &check),
        ("check-timeout", "30"),
        ("workspace-report", &report),
    ] {
        run.values.insert(key.into(), vec![value.to_owned()]);
    }
    if let Some(engine) = opts.one("engine") {
        run.values.insert("engine".into(), vec![engine.to_owned()]);
    }
    if let Some(model) = opts.one("model") {
        run.values.insert("model".into(), vec![model.to_owned()]);
    }
    let mut names = Vec::new();
    selection::walk(&inputs, "", &mut names, 0)?;
    run.values.insert(
        "read".into(),
        names.iter().map(|s| format!("Inputs/{s}")).collect(),
    );
    runner::run(&base, &run).map(|(_, code)| code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_and_dot_relative_workspaces_resolve_identically() {
        let expected = std::env::current_dir().unwrap().canonicalize().unwrap().join("workspace");
        for name in ["workspace", "./workspace"] {
            assert_eq!(workspace_path(Path::new(name)).unwrap(), expected);
        }
    }
}
