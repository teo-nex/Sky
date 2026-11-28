//! Closed, read-only checks used by the bundled demo and document workspace.
//! They are not a general interpreter, and only open files under the sealed root.
use crate::command::{CommandPaths, CommandReceipt};
use crate::native_fs::Root;
use std::time::Instant;

pub fn supported(argv: &[String]) -> bool {
    match argv {
        [tool, mode, path] if tool == "sky-file-check" && mode == "markdown" => !path.is_empty(),
        [tool, mode, path, hash] if tool == "sky-file-check" && mode == "sha256" => {
            !path.is_empty() && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        }
        _ => false,
    }
}

pub(crate) fn run(argv: &[String], paths: &CommandPaths) -> Result<CommandReceipt, String> {
    let start = Instant::now();
    if !supported(argv) {
        return Err("Invalid built-in file check".into());
    }
    let snap = Root::open(&paths.workspace)?
        .read(&argv[2], crate::candidate_delivery::MAX_FILE as usize)?;
    let ok = snap.is_some_and(|file| {
        if argv[1] == "markdown" {
            std::str::from_utf8(&file.bytes)
                .is_ok_and(|text| !text.trim().is_empty() && !text.contains('\0'))
        } else {
            file.sha256 == argv[3]
        }
    });
    Ok(CommandReceipt {
        exit_code: Some(if ok { 0 } else { 1 }),
        timed_out: false,
        wall_seconds: start.elapsed().as_secs_f64(),
        stdout: String::new(),
        stderr: if ok {
            String::new()
        } else {
            "File did not meet acceptance criteria".into()
        },
        output_truncated: false,
    })
}
