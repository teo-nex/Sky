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

pub(crate) fn run(
    argv: &[String],
    cwd: &str,
    paths: &CommandPaths,
) -> Result<CommandReceipt, String> {
    let start = Instant::now();
    if !supported(argv) {
        return Err("Invalid built-in file check".into());
    }
    let relative = if cwd == "." {
        argv[2].clone()
    } else {
        format!("{cwd}/{}", argv[2])
    };
    let snap = Root::open(&paths.workspace)?
        .read(&relative, crate::candidate_delivery::MAX_FILE as usize)?;
    let ok = snap.is_some_and(|file| {
        if argv[1] == "markdown" {
            std::str::from_utf8(&file.bytes).is_ok_and(|text| {
                let text = text.strip_prefix('\u{feff}').unwrap_or(text);
                !text.trim().is_empty() && !text.contains('\0')
            })
        } else {
            file.sha256.eq_ignore_ascii_case(&argv[3])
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn sha256_acceptance_handles_hex_case_and_rejects_mismatch() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-hash-check-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("answer.md"), b"OK\n").unwrap();
        let paths = CommandPaths {
            workspace: root.clone(),
            scratch: root.clone(),
            extra_read: vec![],
        };
        let lower = crate::sha256::hex(b"OK\n");
        let mixed = lower[..32].to_ascii_uppercase() + &lower[32..];
        for (hash, exit) in [
            (lower.clone(), 0),
            (lower.to_ascii_uppercase(), 0),
            (mixed, 0),
            ("0".repeat(64), 1),
        ] {
            let argv = vec![
                "sky-file-check".into(),
                "sha256".into(),
                "answer.md".into(),
                hash,
            ];
            assert_eq!(run(&argv, ".", &paths).unwrap().exit_code, Some(exit));
        }
        let argv = ["sky-file-check", "markdown", "answer.md"].map(str::to_owned);
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(root.join("nested/answer.md"), b"").unwrap();
        assert_eq!(run(&argv, "nested", &paths).unwrap().exit_code, Some(1));
        fs::remove_file(root.join("answer.md")).unwrap();
        fs::write(root.join("nested/answer.md"), b"nested").unwrap();
        assert_eq!(run(&argv, "nested", &paths).unwrap().exit_code, Some(0));
        fs::remove_dir_all(root).unwrap();
    }
}
