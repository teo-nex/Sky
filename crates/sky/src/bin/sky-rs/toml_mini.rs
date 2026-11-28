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

/// Line-oriented scan validating the shapes a Sky merge cares about. Returns
/// an error for content we cannot classify safely; callers treat that as
/// "merge manually", which is the conservative outcome.
pub fn audit(text: &str) -> Result<Audit, String> {
    let mut top_keys = Vec::new();
    let mut tables = Vec::new();
    let mut depth = String::new();
    let mut in_multiline = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("\"\"\"") || line.starts_with("'''") {
            // Multiline strings can contain anything; bail out conservatively
            // unless they open and close on the same line.
            let marker = &line[..3];
            let rest = &line[3..];
            if !rest.contains(marker) {
                in_multiline = !in_multiline;
            } else if rest[rest.find(marker).unwrap() + 3..].contains(marker) {
                return Err("nested multiline strings require manual review".into());
            }
            continue;
        }
        if in_multiline {
            if line.contains("\"\"\"") || line.contains("'''") {
                in_multiline = false;
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') || line.starts_with("[[") {
                return Err("complex table headers require manual review".into());
            }
            let name = line[1..line.len() - 1].trim();
            if name.is_empty()
                || !name
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || b"_-\"".contains(&b)
                    }))
            {
                return Err("complex table headers require manual review".into());
            }
            depth = name.to_string();
            if tables.iter().any(|seen| seen == &depth) {
                return Err("duplicate table".into());
            }
            tables.push(depth.clone());
            continue;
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
    if in_multiline {
        return Err("unterminated multiline string".into());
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
