//! Rendering and semantic access to the Codex MCP table.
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
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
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
}
