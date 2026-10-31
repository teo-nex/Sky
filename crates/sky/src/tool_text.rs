// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

const MAX_INPUT_BYTES: usize = 4_194_304;
const MAX_CHAR_CAP: usize = 12_000;
const MAX_SEARCH_MATCHES: usize = 128;
const MAX_QUERY_CHARS: usize = 4_000;
const MAX_PATH_BYTES: usize = 240;

pub const ENCODING_ERROR: &str = "ENCODING_ERROR";
pub const INPUT_TOO_LARGE: &str = "INPUT_TOO_LARGE";
pub const INVALID_RANGE: &str = "INVALID_RANGE";
pub const INVALID_QUERY: &str = "INVALID_QUERY";
pub const INVALID_PATH: &str = "INVALID_PATH";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadView {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchView {
    pub text: String,
    pub truncated: bool,
}

fn split_lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let has_trailing_newline = s.ends_with('\n');
    let mut lines: Vec<&str> = s.split('\n').collect();
    if has_trailing_newline {
        lines.pop();
    }
    for line in lines.iter_mut() {
        if let Some(stripped) = line.strip_suffix('\r') {
            *line = stripped;
        }
    }
    lines
}

pub fn read_view(
    bytes: &[u8],
    start: Option<u64>,
    end: Option<u64>,
) -> Result<ReadView, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(INPUT_TOO_LARGE.to_string());
    }

    let s = std::str::from_utf8(bytes).map_err(|_| ENCODING_ERROR.to_string())?;

    if let Some(st) = start {
        if st < 1 {
            return Err(INVALID_RANGE.to_string());
        }
    }
    if let Some(en) = end {
        if en < 1 {
            return Err(INVALID_RANGE.to_string());
        }
    }
    if let (Some(st), Some(en)) = (start, end) {
        if st > en {
            return Err(INVALID_RANGE.to_string());
        }
    }

    let lines = split_lines(s);
    let total_lines = lines.len() as u64;

    if total_lines == 0 {
        let st = start.unwrap_or(1);
        if st != 1 {
            return Err(INVALID_RANGE.to_string());
        }
        return Ok(ReadView {
            text: String::new(),
            truncated: false,
        });
    }

    let st = start.unwrap_or(1);
    if st > total_lines {
        return Err(INVALID_RANGE.to_string());
    }

    let en = match end {
        Some(e) => e.min(total_lines),
        None => total_lines,
    };

    let mut out = String::new();
    let mut current_chars = 0;
    let mut truncated = false;

    let start_idx = (st - 1) as usize;
    let end_idx = en as usize;

    for (i, line) in lines[start_idx..end_idx].iter().enumerate() {
        let line_num = st + (i as u64);
        let prefix = format!("{}: ", line_num);
        let prefix_chars = prefix.chars().count();

        if current_chars + prefix_chars > MAX_CHAR_CAP {
            let remain = MAX_CHAR_CAP.saturating_sub(current_chars);
            if remain > 0 {
                let clipped: String = prefix.chars().take(remain).collect();
                out.push_str(&clipped);
            }
            truncated = true;
            break;
        }

        out.push_str(&prefix);
        current_chars += prefix_chars;

        let line_chars = line.chars().count();
        if current_chars + line_chars > MAX_CHAR_CAP {
            let remain = MAX_CHAR_CAP.saturating_sub(current_chars);
            let clipped: String = line.chars().take(remain).collect();
            out.push_str(&clipped);
            truncated = true;
            break;
        }

        out.push_str(line);
        current_chars += line_chars;

        if current_chars + 1 > MAX_CHAR_CAP {
            truncated = true;
            break;
        }

        out.push('\n');
        current_chars += 1;
    }

    Ok(ReadView {
        text: out,
        truncated,
    })
}

pub struct SearchBuilder {
    query: String,
    acc_text: String,
    char_count: usize,
    matches_count: usize,
    truncated: bool,
}

impl SearchBuilder {
    pub fn new(query: &str) -> Result<Self, String> {
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
            return Err(INVALID_QUERY.to_string());
        }
        Ok(Self {
            query: query.to_string(),
            acc_text: String::new(),
            char_count: 0,
            matches_count: 0,
            truncated: false,
        })
    }

    pub fn push(&mut self, path: &str, bytes: &[u8]) -> Result<bool, String> {
        if self.truncated {
            return Ok(true);
        }

        if path.is_empty()
            || path.len() > MAX_PATH_BYTES
            || path.contains('\n')
            || path.contains('\r')
            || path.contains('\0')
        {
            return Err(INVALID_PATH.to_string());
        }

        if bytes.len() > MAX_INPUT_BYTES {
            return Err(INPUT_TOO_LARGE.to_string());
        }

        let s = std::str::from_utf8(bytes).map_err(|_| ENCODING_ERROR.to_string())?;
        let lines = split_lines(s);

        for (idx, line) in lines.iter().enumerate() {
            if line.contains(&self.query) {
                if self.matches_count >= MAX_SEARCH_MATCHES {
                    self.truncated = true;
                    return Ok(true);
                }

                let line_num = idx + 1;
                let formatted_line = format!("{}:{}:{}\n", path, line_num, line);
                let line_char_count = formatted_line.chars().count();

                if self.char_count + line_char_count > MAX_CHAR_CAP {
                    let remain = MAX_CHAR_CAP.saturating_sub(self.char_count);
                    let clipped: String = formatted_line.chars().take(remain).collect();
                    self.acc_text.push_str(&clipped);
                    self.char_count += clipped.chars().count();
                    self.matches_count += 1;
                    self.truncated = true;
                    return Ok(true);
                } else {
                    self.acc_text.push_str(&formatted_line);
                    self.char_count += line_char_count;
                    self.matches_count += 1;
                }
            }
        }

        Ok(self.truncated)
    }

    pub fn finish(self) -> SearchView {
        SearchView {
            text: self.acc_text,
            truncated: self.truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_read_view_basic() {
        let text = b"hello\nworld\n";
        let view = read_view(text, None, None).unwrap();
        assert_eq!(view.text, "1: hello\n2: world\n");
        assert!(!view.truncated);
    }

    #[test]
    fn test_read_view_crlf_and_empty() {
        let text = b"foo\r\nbar\r\nbaz";
        let view = read_view(text, Some(2), Some(3)).unwrap();
        assert_eq!(view.text, "2: bar\n3: baz\n");
        assert!(!view.truncated);

        let empty = b"";
        let v_empty = read_view(empty, None, None).unwrap();
        assert_eq!(v_empty.text, "");
        assert!(!v_empty.truncated);

        assert!(read_view(empty, Some(2), None).is_err());
    }

    #[test]
    fn test_read_view_ranges_and_errors() {
        let text = b"line1\nline2";
        assert!(read_view(text, Some(0), Some(1)).is_err());
        assert!(read_view(text, Some(2), Some(1)).is_err());
        assert!(read_view(text, Some(3), None).is_err());
        assert!(read_view(text, Some(u64::MAX), None).is_err());

        let bad_utf8 = b"\xff\xfe";
        assert_eq!(read_view(bad_utf8, None, None).unwrap_err(), ENCODING_ERROR);
    }

    #[test]
    fn test_read_view_truncation() {
        let long_line = "a".repeat(12500);
        let view = read_view(long_line.as_bytes(), None, None).unwrap();
        assert!(view.truncated);
        assert_eq!(view.text.chars().count(), 12000);
    }

    #[test]
    fn test_search_builder_basic_and_limits() {
        let mut builder = SearchBuilder::new("match").unwrap();
        let content = b"first match\nno\nsecond match\n";
        let res = builder.push("test.txt", content).unwrap();
        assert!(!res);
        let view = builder.finish();
        assert_eq!(view.text, "test.txt:1:first match\ntest.txt:3:second match\n");
        assert!(!view.truncated);
    }

    #[test]
    fn test_search_builder_128_limit() {
        let mut builder = SearchBuilder::new("foo").unwrap();
        let mut content = String::new();
        for _ in 0..128 {
            content.push_str("foo\n");
        }
        let stop = builder.push("f1.txt", content.as_bytes()).unwrap();
        assert!(!stop);
        let view = builder.finish();
        assert_eq!(view.truncated, false);

        let mut builder2 = SearchBuilder::new("foo").unwrap();
        content.push_str("foo\n"); // 129 lines
        let stop2 = builder2.push("f2.txt", content.as_bytes()).unwrap();
        assert!(stop2);
        let view2 = builder2.finish();
        assert!(view2.truncated);
    }

    #[test]
    fn test_search_builder_atomic_failure() {
        let mut builder = SearchBuilder::new("foo").unwrap();
        builder.push("valid.txt", b"foo\n").unwrap();
        assert!(builder.push("bad.txt", b"\xff\xfe").is_err());
        let view = builder.finish();
        assert_eq!(view.text, "valid.txt:1:foo\n");
    }

    #[test]
    fn test_search_builder_validation() {
        assert!(SearchBuilder::new("").is_err());
        assert!(SearchBuilder::new(&"a".repeat(4001)).is_err());

        let mut builder = SearchBuilder::new("a").unwrap();
        assert!(builder.push("", b"a").is_err());
        assert!(builder.push("a\nb", b"a").is_err());
        assert!(builder.push("a\rb", b"a").is_err());
        assert!(builder.push("a\0b", b"a").is_err());
        assert!(builder.push(&"x".repeat(241), b"a").is_err());
    }
}
