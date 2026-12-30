// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Parse a check as argv without evaluating it in a shell.
pub fn parse_command(text: &str) -> Result<Vec<String>, String> {
    let mut argv = Vec::new();
    let mut token = String::new();
    let mut started = false;
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\0' {
            return Err("Check must be a bounded argv command".into());
        }
        if escaped {
            token.push(ch);
            started = true;
            escaped = false;
            continue;
        }
        if single {
            if ch == '\'' {
                single = false;
            } else {
                token.push(ch);
            }
            continue;
        }
        if double {
            match ch {
                '"' => double = false,
                '\\' if matches!(chars.peek(), Some('"' | '\\')) => escaped = true,
                _ => token.push(ch),
            }
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                started = true;
            }
            '\'' => {
                single = true;
                started = true;
            }
            '"' => {
                double = true;
                started = true;
            }
            ' ' | '\t' | '\r' | '\n' => {
                if started {
                    argv.push(std::mem::take(&mut token));
                    started = false;
                }
            }
            c => {
                token.push(c);
                started = true;
            }
        }
    }
    if escaped || single || double {
        return Err("Check has an unterminated quote or escape".into());
    }
    if started {
        argv.push(token);
    }
    if argv.is_empty() || argv.len() > 48 || argv.iter().map(String::len).sum::<usize>() > 2000 {
        return Err("Check must be a bounded argv command".into());
    }
    let bin = &mut argv[0];
    if bin.contains('=') {
        return Err(
            "Checks run without a shell. Start with the executable, without a VAR=value prefix."
                .into(),
        );
    }
    if bin.is_empty()
        || bin.contains('/')
        || bin.contains('\\')
        || !bin
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
    {
        return Err("Use a tool basename in the pinned image PATH".into());
    }
    if bin == "python" {
        *bin = "python3".to_string();
    }
    if bin == "sky-file-check" && !crate::builtin_check::supported(&argv) {
        return Err("Invalid built-in sky-file-check. Use sky-file-check markdown FILE, sky-file-check json FILE key:string,count:integer or sky-file-check sha256 FILE HASH (64 hex digits). For code behavior, use a focused project test.".into());
    }
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_file_checks_get_syntax_help_without_echoing_arguments() {
        for check in [
            "sky-file-check",
            "sky-file-check exists CANARY",
            "sky-file-check markdown CANARY extra",
            "sky-file-check json CANARY broken",
            "sky-file-check sha256 CANARY abc",
        ] {
            let error = parse_command(check).unwrap_err();
            for mode in ["markdown", "json", "sha256"] {
                assert!(error.contains(mode));
            }
            assert!(!error.contains("CANARY"));
        }
        assert_eq!(
            parse_command("sky-file-check markdown 'a b.md'").unwrap()[2],
            "a b.md"
        );
        assert!(parse_command("sky-file-check json data.json total:integer,items:array").is_ok());
        assert!(parse_command(&format!("sky-file-check sha256 file {}", "a".repeat(64))).is_ok());
        assert!(parse_command("node --test tests/math.js").is_ok());
    }

    #[test]
    fn distinguishes_environment_prefixes_from_arguments() {
        let error = parse_command("MODE=test cargo test").unwrap_err();
        assert!(error.contains("VAR=value"));
        assert!(!error.contains("MODE"));
        assert_eq!(parse_command("go test -run=Lex").unwrap()[2], "-run=Lex");
    }
}
