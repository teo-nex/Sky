use super::{Opts, runner, selection, unique_id, util};
use std::path::{Path, PathBuf};

pub fn run(base: &Path, opts: &Opts) -> Result<i32, String> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .ok_or("No home directory")?;
    let requested = opts
        .one("workspace")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("Sky"));
    let parent = requested
        .parent()
        .ok_or("Invalid workspace")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let project = parent.join(requested.file_name().ok_or("Invalid workspace")?);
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
    let mut names = Vec::new();
    selection::walk(&inputs, "", &mut names, 0)?;
    run.values.insert(
        "read".into(),
        names.iter().map(|s| format!("Inputs/{s}")).collect(),
    );
    runner::run(&base, &run).map(|(_, code)| code)
}
