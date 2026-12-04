//! Operator-facing verification that a built check image actually contains the
//! tools a project's acceptance commands need, before any worker model is called.
//!
//! `prepare-image` builds an image; nothing there knows about `policy.checks`,
//! because a policy belongs to a project and is created separately. A run then
//! discovers a missing tool only after the model has already burned its budget
//! (`CHECK_EXECUTABLE_MISSING`). This command closes that gap explicitly.
//!
//! It never runs the acceptance commands themselves. It resolves each declared
//! executable inside one restricted container, which is exactly what the runtime
//! preflight does, so a passing result here matches what a run will observe.

use super::{Opts, util};
use sky::command::CommandPaths;
use sky::container_engine::image_digest;
use sky::json::JsonValue;
use sky::sealed::PolicyRow;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Default per-command ceiling for the probe container.
const PROBE_TIMEOUT_SECONDS: u64 = 30;

/// Splits a declared acceptance command into argv the same way the runner does
/// for simple cases: whitespace separated, honouring single and double quotes.
///
/// This is deliberately not a shell. The runtime seals the raw argv an operator
/// writes; here we only need `argv[0]` to resolve, so a quote-aware split is
/// enough and shell syntax (`|`, `&&`, `$VAR`) is left untouched.
fn split_command(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    has_token = true;
                }
                c if c.is_whitespace() => {
                    if has_token || !current.is_empty() {
                        out.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                }
                c => {
                    current.push(c);
                    has_token = true;
                }
            },
        }
    }
    if has_token || !current.is_empty() {
        out.push(current);
    }
    out
}

/// Builds policy rows from operator-supplied command strings.
fn rows_from_commands(commands: &[String]) -> Result<Vec<PolicyRow>, String> {
    if commands.is_empty() {
        return Err("Supply at least one --check command".into());
    }
    let mut rows = Vec::with_capacity(commands.len());
    for (index, command) in commands.iter().enumerate() {
        let argv = split_command(command);
        if argv.is_empty() || argv[0].trim().is_empty() {
            return Err(format!("--check {} is empty", index + 1));
        }
        rows.push(PolicyRow {
            id: format!("check{}", index + 1),
            argv,
            cwd: ".".into(),
            timeout: PROBE_TIMEOUT_SECONDS,
        });
    }
    Ok(rows)
}

/// Resolves the engine marker for the image under test and rewrites it into a
/// temporary profile that pins `image`.
///
/// `missing_check_executable` reads `<profile>/image_id`, so the probe needs a
/// profile file pointing at the image we are verifying rather than at whatever
/// the installation currently has configured.
fn staged_profile(base: &Path, image: &str, scratch: &Path) -> Result<PathBuf, String> {
    let source = base.join("runtime/engine.json");
    let text = sky::contract::read_control_file(&source)?;
    let doc: JsonValue =
        sky::json::parse_control(&text).map_err(|_| "Invalid engine configuration")?;
    if !matches!(doc, JsonValue::Object(_)) {
        return Err("Invalid engine configuration".into());
    }

    // Accept either a full image id (`sha256:...`) or a reference, mirroring
    // `prepare-image`, so an operator can verify the image they just built by
    // tag without copying its digest by hand.
    let pinned = if image.strip_prefix("sha256:").is_some() {
        if image_digest(image).is_none() {
            return Err("Invalid --image digest".into());
        }
        image.to_string()
    } else {
        // Resolve the tag to an id through the same inspect path the builder uses.
        let cli = sky::container_engine::Engine::load(&doc)?;
        let out = cli
            .command()
            .args(["image", "inspect", image])
            .output()
            .map_err(|_| "Cannot inspect image")?;
        if !out.status.success() {
            return Err(format!("Image not installed: {image}"));
        }
        let rows: JsonValue = sky::json::parse_control(
            std::str::from_utf8(&out.stdout).map_err(|_| "Invalid image inspection")?,
        )
        .map_err(|_| "Invalid image inspection")?;
        let id = rows
            .as_array()
            .and_then(|rows| rows.first())
            .and_then(|row| row.get("Id"))
            .and_then(JsonValue::as_str)
            .filter(|id| image_digest(id).is_some())
            .ok_or("Invalid inspected image ID")?;
        id.to_string()
    };

    let mut next: Vec<(String, JsonValue)> = Vec::new();
    let mut replaced = false;
    if let JsonValue::Object(fields) = &doc {
        for (key, value) in fields.iter() {
            if key == "image_id" {
                next.push((key.clone(), JsonValue::String(pinned.clone())));
                replaced = true;
            } else if key == "image" {
                next.push((key.clone(), JsonValue::String(image.to_string())));
            } else {
                next.push((key.clone(), value.clone()));
            }
        }
    }
    if !replaced {
        next.push(("image_id".into(), JsonValue::String(pinned)));
    }

    let path = scratch.join("engine-verify.json");
    util::save_json(&path, &JsonValue::Object(next))?;
    Ok(path)
}

pub fn verify(base: &Path, opts: &Opts) -> Result<i32, String> {
    let image = opts.one("image").ok_or("Supply --image TAG or sha256:ID")?;
    let commands = opts.all("check");
    let rows = rows_from_commands(&commands)?;

    let scratch = base.join("runs").join(format!("verify-{}", super::unique_id()));
    util::ensure_dir(&scratch, 0o700)?;
    let result = verify_inner(base, opts, image, &rows, &scratch);
    // The probe directory is disposable evidence; a failed verification keeps
    // nothing useful, and a passing one is summarised on stdout.
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

fn verify_inner(
    base: &Path,
    _opts: &Opts,
    image: &str,
    rows: &[PolicyRow],
    scratch: &Path,
) -> Result<i32, String> {
    // A profile is needed to resolve the container CLI and its endpoint.
    let profile = staged_profile(base, image, scratch)?;
    let workspace = scratch.join("work");
    util::ensure_dir(&workspace, 0o700)?;
    let paths = CommandPaths {
        workspace,
        scratch: scratch.to_path_buf(),
        extra_read: Vec::new(),
    };
    let cancel = AtomicBool::new(false);
    let deadline = sky::model_client::Deadline::At(
        std::time::Instant::now() + std::time::Duration::from_secs(PROBE_TIMEOUT_SECONDS * 4),
    );

    // `missing_check_executable` returns the first row whose argv[0] the image
    // does not provide, which is the same answer a real run would surface.
    let missing = sky::container_engine::missing_check_executable(
        rows, &paths, &cancel, deadline, &profile,
    )?;

    let mut report = JsonValue::Object(vec![
        ("ok".into(), JsonValue::Bool(missing.is_none())),
        ("image".into(), JsonValue::String(image.to_string())),
        (
            "checked".into(),
            JsonValue::Number(rows.len().to_string()),
        ),
    ]);

    match missing {
        None => {
            util::set_field(
                &mut report,
                "executables",
                JsonValue::Array(
                    rows.iter()
                        .map(|row| JsonValue::String(row.argv[0].clone()))
                        .collect(),
                ),
            );
            util::set_field(
                &mut report,
                "next_step",
                JsonValue::String(
                    "The image provides every declared check executable.".into(),
                ),
            );
            super::print_json(&report);
            Ok(0)
        }
        Some(row) => {
            // Report every row that resolves to the same missing executable so a
            // multi-check policy is diagnosed in one pass.
            let tool = row.argv[0].clone();
            util::set_field(&mut report, "error", JsonValue::String(sky::checks::CHECK_EXECUTABLE_MISSING.into()));
            util::set_field(&mut report, "error_code", JsonValue::String(sky::checks::CHECK_EXECUTABLE_MISSING.into()));
            util::set_field(&mut report, "check_id", JsonValue::String(row.id.clone()));
            util::set_field(&mut report, "executable", JsonValue::String(tool.clone()));
            util::set_field(
                &mut report,
                "affected_checks",
                JsonValue::Array(
                    rows.iter()
                        .filter(|other| other.argv[0] == tool)
                        .map(|other| JsonValue::String(other.id.clone()))
                        .collect(),
                ),
            );
            util::set_field(
                &mut report,
                "next_step",
                JsonValue::String(format!(
                    "Add '{tool}' to the check image (see images/Dockerfile.*) or choose a command the image provides, then rerun verify-image."
                )),
            );
            super::print_json(&report);
            Ok(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_plain_commands() {
        assert_eq!(split_command("npm test"), vec!["npm", "test"]);
        assert_eq!(split_command("  cargo   test --offline "), vec!["cargo", "test", "--offline"]);
    }

    #[test]
    fn keeps_quoted_arguments_together() {
        assert_eq!(
            split_command("sh -c 'pytest -q'"),
            vec!["sh", "-c", "pytest -q"]
        );
        assert_eq!(
            split_command("python3 -c \"print(1)\""),
            vec!["python3", "-c", "print(1)"]
        );
    }

    #[test]
    fn rejects_empty_commands() {
        assert!(rows_from_commands(&[]).is_err());
        assert!(rows_from_commands(&["".to_string()]).is_err());
        assert!(rows_from_commands(&["   ".to_string()]).is_err());
    }

    #[test]
    fn builds_one_row_per_command() {
        let rows = rows_from_commands(&["npm test".to_string(), "tsc --noEmit".to_string()])
            .expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "check1");
        assert_eq!(rows[1].argv, vec!["tsc", "--noEmit"]);
        assert_eq!(rows[0].timeout, PROBE_TIMEOUT_SECONDS);
    }
}
