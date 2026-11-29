//! The TOML subset Sky needs for Codex profile integration: serializing the
//! `[mcp_servers.sky]` registration block, and auditing an existing config
//! for the table names and top-level keys a merge would conflict with. This
//! is not a general TOML parser; it is deliberately strict about the shapes
//! it accepts and reports anything else as requiring a manual merge.

/// TOML basic-string escaping for the subset of values Sky writes.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub enum Scalar<'a> {
    Text(&'a str),
    Integer(i64),
    List(&'a [String]),
}

/// Renders one `[mcp_servers.sky]` table. Keys must be bare-key safe.
pub fn render_table(fields: &[(&str, Scalar)]) -> Result<String, String> {
    let mut out = String::from("[mcp_servers.sky]\n");
    for (key, value) in fields {
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("Invalid registration key".into());
        }
        out.push_str(key);
        out.push_str(" = ");
        match value {
            Scalar::Text(text) => out.push_str(&format!("\"{}\"", escape(text))),
            Scalar::Integer(n) => out.push_str(&n.to_string()),
            Scalar::List(items) => {
                let inner: Vec<String> = items
                    .iter()
                    .map(|item| format!("\"{}\"", escape(item)))
                    .collect();
                out.push_str(&format!("[{}]", inner.join(", ")));
            }
        }
        out.push('\n');
    }
    Ok(out)
}

pub struct Audit {
    /// Top-level bare keys assigned anywhere in the document.
    pub top_keys: Vec<String>,
    /// Table headers without brackets, e.g. "mcp_servers.sky".
    pub tables: Vec<String>,
}

/// Scan validating the shapes a Sky merge cares about. Returns an error for
/// content we cannot classify safely; callers treat that as "merge manually",
/// which is the conservative outcome.
///
/// String/comment aware: multiline arrays, inline tables, nested arrays,
/// comments after headers and quoted brackets are ordinary TOML and must not
/// force a manual merge or phantom structure. Anything still unrecognized
/// errors out, which stays fail-closed.
pub fn audit(text: &str) -> Result<Audit, String> {
    // Phase 1: lex the document into a structural skeleton. String contents
    // collapse to nothing (the quotes remain), comments vanish; everything
    // else — newlines, brackets, braces, keys, punctuation — is preserved so
    // the line pass sees the true document structure.
    let mut skeleton = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        let c = chars[i];
        if c == '#' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Multiline basic string.
        if c == '"' && chars.get(i + 1) == Some(&'"') && chars.get(i + 2) == Some(&'"') {
            skeleton.push_str("\"\"\"");
            i += 3;
            let mut closed = false;
            while i < n {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' && chars.get(i + 1) == Some(&'"') && chars.get(i + 2) == Some(&'"') {
                    i += 3;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated multiline string".into());
            }
            skeleton.push_str("\"\"\"");
            continue;
        }
        // Multiline literal string.
        if c == '\'' && chars.get(i + 1) == Some(&'\'') && chars.get(i + 2) == Some(&'\'') {
            skeleton.push_str("'''");
            i += 3;
            let mut closed = false;
            while i < n {
                if chars[i] == '\'' && chars.get(i + 1) == Some(&'\'') && chars.get(i + 2) == Some(&'\'') {
                    i += 3;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated multiline string".into());
            }
            skeleton.push_str("'''");
            continue;
        }
        // Single-line basic string.
        if c == '"' {
            skeleton.push('"');
            i += 1;
            let mut closed = false;
            while i < n {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    closed = true;
                    i += 1;
                    break;
                }
                if chars[i] == '\n' {
                    return Err("unterminated string".into());
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated string".into());
            }
            skeleton.push('"');
            continue;
        }
        // Single-line literal string.
        if c == '\'' {
            skeleton.push('\'');
            i += 1;
            let mut closed = false;
            while i < n {
                if chars[i] == '\'' {
                    closed = true;
                    i += 1;
                    break;
                }
                if chars[i] == '\n' {
                    return Err("unterminated string".into());
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated string".into());
            }
            skeleton.push('\'');
            continue;
        }
        skeleton.push(c);
        i += 1;
    }

    // Phase 2: line analysis over the skeleton with value-nesting tracking.
    // Inside valid TOML a line whose first non-whitespace character is '[' at
    // zero nesting is a table header; lines inside open brackets/braces are
    // value continuations and carry no auditable structure.
    let mut top_keys = Vec::new();
    let mut tables: Vec<String> = Vec::new();
    let mut array_tables: Vec<String> = Vec::new();
    let mut depth = String::new();
    let mut nest: i64 = 0;

    for raw in skeleton.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let first = line.chars().next().unwrap();
        if first == '[' && nest == 0 {
            // Table header; nothing but whitespace/comment may follow the
            // closing bracket(s) — comments are already stripped, so the
            // header must end with the bracket.
            let (inner, repeated) = if let Some(rest) = line.strip_prefix("[[") {
                match rest.strip_suffix("]]") {
                    Some(name) => (name, true),
                    None => return Err("complex table headers require manual review".into()),
                }
            } else if line.ends_with(']') && !line.starts_with("[[") {
                (&line[1..line.len() - 1], false)
            } else {
                return Err("complex table headers require manual review".into());
            };
            let name = inner.trim();
            let valid = !name.is_empty()
                && name.split('.').all(|part| {
                    let part = part.trim();
                    if part.is_empty() {
                        return false;
                    }
                    if (part.starts_with('"') && part.ends_with('"') && part.len() > 1)
                        || (part.starts_with('\'') && part.ends_with('\'') && part.len() > 1)
                    {
                        return true;
                    }
                    part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                });
            if !valid {
                return Err("complex table headers require manual review".into());
            }
            if repeated {
                array_tables.push(name.to_string());
            } else {
                if tables.iter().any(|seen| seen == name) || array_tables.iter().any(|seen| seen == name) {
                    return Err("duplicate table".into());
                }
                tables.push(name.to_string());
            }
            depth = name.to_string();
            continue;
        }
        // Track nesting for every other line before classifying it.
        let opens: i64 = line.chars().filter(|c| *c == '[' || *c == '{').count() as i64;
        let closes: i64 = line.chars().filter(|c| *c == ']' || *c == '}').count() as i64;
        if nest > 0 {
            // Inside a multiline value: continuation material only.
            nest += opens - closes;
            if nest < 0 {
                return Err("unbalanced brackets".into());
            }
            continue;
        }
        nest += opens - closes;
        if nest < 0 {
            return Err("unbalanced brackets".into());
        }
        let Some((key, _value)) = line.split_once('=') else {
            return Err("unrecognized content requires manual review".into());
        };
        let key = key.trim().trim_matches('"').trim_matches('\'');
        if key.is_empty() {
            return Err("unrecognized content requires manual review".into());
        }
        if depth.is_empty() && !top_keys.iter().any(|seen| seen == key) {
            top_keys.push(key.to_string());
        }
    }
    if nest != 0 {
        return Err("unterminated array or inline table".into());
    }
    Ok(Audit { top_keys, tables })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_registration() {
        let text = render_table(&[
            ("command", Scalar::Text("/usr/local/bin/sky-rs")),
            ("args", Scalar::List(&["serve".into(), "--base".into()])),
            ("startup_timeout_sec", Scalar::Integer(20)),
        ])
        .unwrap();
        assert!(text.contains("[mcp_servers.sky]"));
        assert!(text.contains("command = \"/usr/local/bin/sky-rs\""));
        assert!(text.contains("args = [\"serve\", \"--base\"]"));
        assert!(text.contains("startup_timeout_sec = 20"));
    }

    #[test]
    fn escapes_strings() {
        let text = render_table(&[("command", Scalar::Text("a\"b\\c\nd"))]).unwrap();
        assert!(text.contains("\"a\\\"b\\\\c\\nd\""));
    }

    #[test]
    fn audits_tables_and_keys() {
        let result = audit("[features]\nmulti_agent = false\n\n[mcp_servers.sky]\ncommand = \"x\"\n").unwrap();
        assert_eq!(result.tables, vec!["features", "mcp_servers.sky"]);
        assert!(result.top_keys.is_empty());
        let plain = audit("sandbox_mode = \"workspace-write\"\n").unwrap();
        assert_eq!(plain.top_keys, vec!["sandbox_mode"]);
    }

    #[test]
    fn audits_realistic_codex_config() {
        let text = r#"# Codex config with realistic shapes
model = "gpt-5-codex"
sandbox_mode = "workspace-write" # trailing comment

[features]
multi_agent = false

[mcp_servers.other]
command = "echo"
args = ["--flag=value", "[not-a-table]"] # = and brackets inside strings

[mcp_servers.sky]
command = "/usr/local/bin/sky-rs"
args = [
  "serve",
  "--base",
  "/home/user/.sky",
]
startup_timeout_sec = 20

[profiles.fast]
model = "o4-mini"

[[plugins]]
name = "a"

[[plugins]]
name = "b" # repeated array-of-tables is legal TOML

[settings]
inline = { a = 1, b = 2 }
matrix = [
  [1, 2],
  [3, 4],
]
"#;
        let result = audit(text).unwrap();
        assert_eq!(
            result.tables,
            vec!["features", "mcp_servers.other", "mcp_servers.sky", "profiles.fast", "settings"]
        );
        assert_eq!(result.top_keys, vec!["model", "sandbox_mode"]);
    }

    #[test]
    fn strings_do_not_leak_structure() {
        // '#' inside strings is not a comment; quotes/brackets inside strings
        // produce no phantom tables or keys; escapes do not end strings early.
        let text = "key = \"a#b\"\nother = \"x\\\"y]\"\n[mcp_servers.sky]\ncommand = \"c\"\n";
        let result = audit(text).unwrap();
        assert_eq!(result.top_keys, vec!["key", "other"]);
        assert_eq!(result.tables, vec!["mcp_servers.sky"]);
    }

    #[test]
    fn multiline_arrays_cannot_hide_tables() {
        // A table header inside a multiline array is string/value material,
        // never structure; but a header after the array closes is real.
        let text = "arr = [\n  \"x\",\n  \"y\",\n]\n[real]\nk = 1\n";
        let result = audit(text).unwrap();
        assert_eq!(result.tables, vec!["real"]);
    }

    #[test]
    fn rejects_unterminated_and_unbalanced() {
        assert!(audit("args = [\n  \"serve\",\n").is_err());
        assert!(audit("key = \"unterminated\n").is_err());
        assert!(audit("x = { a = 1\n").is_err());
        assert!(audit("[a]\nx = 1\n[a]\ny = 2\n").is_err());
    }

    #[test]
    fn rejects_duplicates_and_garbage() {
        assert!(audit("[a]\nx=1\n[a]\ny=2\n").is_err());
        assert!(audit("this is not toml\n").is_err());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedScalar {
    Text(String),
    Integer(i64),
    List(Vec<String>),
}

fn unescape(text: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&hex, 16).map_err(|_| "invalid unicode escape")?;
                out.push(char::from_u32(code).ok_or("invalid unicode escape")?);
            }
            _ => return Err("invalid escape".into()),
        }
    }
    Ok(out)
}

fn parse_scalar(value: &str) -> Result<OwnedScalar, String> {
    let value = value.trim();
    if let Some(quoted) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return Ok(OwnedScalar::Text(unescape(quoted)?));
    }
    if value.starts_with('[') && value.ends_with(']') {
        let inner = &value[1..value.len() - 1];
        let mut items = Vec::new();
        for part in inner.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let quoted = part
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .ok_or("unsupported array item")?;
            items.push(unescape(quoted)?);
        }
        return Ok(OwnedScalar::List(items));
    }
    if let Ok(n) = value.parse::<i64>() {
        return Ok(OwnedScalar::Integer(n));
    }
    Err("unsupported value shape".into())
}

/// Parses the scalar assignments of one table, e.g. "mcp_servers.sky", using
/// only the shapes render_table can emit. Any other shape is an error, which
/// callers conservatively surface as "merge manually".
pub fn parse_table(text: &str, table: &str) -> Result<Option<Vec<(String, OwnedScalar)>>, String> {
    let header = format!("[{table}]");
    let mut inside = false;
    let mut found = false;
    let mut rows = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            if inside {
                break;
            }
            inside = line == header;
            found = found || inside;
            continue;
        }
        if !inside || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or("unsupported table content")?;
        rows.push((
            key.trim().trim_matches('"').to_string(),
            parse_scalar(value)?,
        ));
    }
    Ok(found.then_some(rows))
}

#[cfg(test)]
mod table_tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let rendered = render_table(&[
            ("command", Scalar::Text("/usr/local/bin/sky-rs")),
            ("args", Scalar::List(&["serve".into(), "--base".into()])),
            ("startup_timeout_sec", Scalar::Integer(20)),
        ])
        .unwrap();
        let parsed = parse_table(&rendered, "mcp_servers.sky").unwrap().unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(
            parsed[0],
            ("command".into(), OwnedScalar::Text("/usr/local/bin/sky-rs".into()))
        );
        assert_eq!(parsed[2], ("startup_timeout_sec".into(), OwnedScalar::Integer(20)));
    }

    #[test]
    fn missing_table_is_none() {
        assert_eq!(parse_table("[other]
x = 1
", "mcp_servers.sky").unwrap(), None);
    }
}
