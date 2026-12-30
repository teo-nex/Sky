// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

// Maximum resulting size of one selected project file. This deliberately
// matches the Python beta snapshot boundary (4 MiB/file, 32 MiB total). It is
// not a per-tool-call transport budget: model tool arguments are separately
// bounded well below this, so large files can only be built incrementally.
pub const MAX_BYTES: usize = 4_194_304;

pub const ERR_SIZE_LIMIT: &str = "SIZE_LIMIT";
pub const ERR_INVALID_UTF8: &str = "INVALID_UTF8";
pub const ERR_PATCH_NOT_UNIQUE: &str = "PATCH_NOT_UNIQUE";
pub const ERR_INVALID_ARGUMENTS: &str = "INVALID_ARGUMENTS";

pub(crate) const REPLACE_EMPTY: &str =
    "Replace rejected: old is empty. Use a nonempty exact source substring.";
pub(crate) const REPLACE_NOT_FOUND: &str = "Replace rejected: old was not found (zero matches). No bytes changed; the read is still fresh. Copy old exactly, including whitespace and quotes, or use the whole-file write tool.";
pub(crate) const REPLACE_AMBIGUOUS: &str = "Replace rejected: old matched more than once, including overlapping matches. No bytes changed; the read is still fresh. Include enough surrounding source to identify exactly one occurrence.";

/// Adapt LF snippets only in uniformly CRLF files. A leading LF can
/// match the second byte of CRLF, so even an exact hit can split a line ending.
fn crlf_needle(text: &str, old: &str) -> Option<String> {
    if !old.contains('\n') || old.contains('\r') || old.len() > text.len() {
        return None;
    }
    let bytes = text.as_bytes();
    if !text.contains("\r\n")
        || bytes.iter().enumerate().any(|(i, b)| match *b {
            b'\n' => i == 0 || bytes[i - 1] != b'\r',
            b'\r' => bytes.get(i + 1) != Some(&b'\n'),
            _ => false,
        })
    {
        return None;
    }
    Some(old.replace('\n', "\r\n"))
}

pub(crate) fn replace_failure_message(bytes: &[u8], old: &str) -> &'static str {
    if old.is_empty() {
        REPLACE_EMPTY
    } else if std::str::from_utf8(bytes).ok().is_some_and(|text| {
        !text.contains(old) && crlf_needle(text, old).is_none_or(|needle| !text.contains(&needle))
    }) {
        REPLACE_NOT_FOUND
    } else {
        REPLACE_AMBIGUOUS
    }
}

pub fn create_bytes(new: &str) -> Result<Vec<u8>, String> {
    if new.len() > MAX_BYTES {
        return Err(ERR_SIZE_LIMIT.to_string());
    }
    Ok(new.as_bytes().to_vec())
}

pub fn replace(bytes: &[u8], old: &str, new: &str) -> Result<Vec<u8>, String> {
    if bytes.len() > MAX_BYTES || new.len() > MAX_BYTES {
        return Err(ERR_SIZE_LIMIT.to_string());
    }

    let text = std::str::from_utf8(bytes).map_err(|_| ERR_INVALID_UTF8.to_string())?;

    if old.is_empty() {
        return Err(ERR_PATCH_NOT_UNIQUE.to_string());
    }

    let first = text.find(old);
    let needle;
    let replacement;
    let (old, new, first) = if (first.is_none() || old.starts_with('\n'))
        && let Some(adapted) = crlf_needle(text, old)
    {
        needle = adapted;
        replacement = new.replace("\r\n", "\n").replace('\n', "\r\n");
        (needle.as_str(), replacement.as_str(), text.find(&needle))
    } else {
        (old, new, first)
    };
    let last = text.rfind(old);

    match (first, last) {
        (Some(f), Some(l)) if f == l => {
            let prefix = &bytes[..f];
            let suffix = &bytes[f + old.len()..];

            let new_len = prefix
                .len()
                .checked_add(new.len())
                .and_then(|sum| sum.checked_add(suffix.len()))
                .ok_or_else(|| ERR_SIZE_LIMIT.to_string())?;

            if new_len > MAX_BYTES {
                return Err(ERR_SIZE_LIMIT.to_string());
            }

            let mut out = Vec::with_capacity(new_len);
            out.extend_from_slice(prefix);
            out.extend_from_slice(new.as_bytes());
            out.extend_from_slice(suffix);
            Ok(out)
        }
        _ => Err(ERR_PATCH_NOT_UNIQUE.to_string()),
    }
}

pub fn delete_new(new: &str) -> Result<(), String> {
    if !new.is_empty() {
        return Err(ERR_INVALID_ARGUMENTS.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_bytes_empty_and_valid() {
        assert_eq!(create_bytes("").unwrap(), Vec::<u8>::new());
        assert_eq!(create_bytes("hello world").unwrap(), b"hello world");
        assert_eq!(create_bytes("привет 🌍").unwrap(), "привет 🌍".as_bytes());
    }

    #[test]
    fn test_create_bytes_size_limit() {
        let max_str = "a".repeat(MAX_BYTES);
        assert_eq!(create_bytes(&max_str).unwrap().len(), MAX_BYTES);

        let over_str = "a".repeat(MAX_BYTES + 1);
        assert_eq!(create_bytes(&over_str).unwrap_err(), ERR_SIZE_LIMIT);
    }

    #[test]
    fn test_delete_new() {
        assert!(delete_new("").is_ok());
        assert_eq!(delete_new("something").unwrap_err(), ERR_INVALID_ARGUMENTS);
        assert_eq!(delete_new(" ").unwrap_err(), ERR_INVALID_ARGUMENTS);
    }

    #[test]
    fn test_replace_basic() {
        let original = b"hello world\r\nline2\n";
        let res = replace(original, "world", "rust").unwrap();
        assert_eq!(res, b"hello rust\r\nline2\n");
    }

    #[test]
    fn lf_snippet_in_crlf_json_preserves_bytes_outside_the_edit() {
        let input = b"{\r\n  \"enabled\": true,\r\n  \"other\": 3\r\n}\r\n";
        let old = "{\n  \"enabled\": true,";
        for new in ["{\n  \"enabled\": false,", "{\r\n  \"enabled\": false,"] {
            assert_eq!(
                replace(input, old, new).unwrap(),
                b"{\r\n  \"enabled\": false,\r\n  \"other\": 3\r\n}\r\n"
            );
        }
        assert!(replace(input, r#"{\n  "enabled": true,"#, "x").is_err());
    }

    #[test]
    fn crlf_fallback_rejects_ambiguous_mixed_and_oversized_edits() {
        let twice = b"a\r\nb\r\na\r\nb";
        assert_eq!(
            replace(twice, "a\nb", "x").unwrap_err(),
            ERR_PATCH_NOT_UNIQUE
        );
        assert_eq!(replace_failure_message(twice, "a\nb"), REPLACE_AMBIGUOUS);
        assert!(replace(b"a\r\nb\nc", "a\nb", "x").is_err());
        assert_eq!(
            replace(b"a\r\nb", "a\nb", &"\n".repeat(MAX_BYTES / 2 + 1)).unwrap_err(),
            ERR_SIZE_LIMIT
        );
    }

    #[test]
    fn leading_lf_in_a_crlf_file_matches_the_whole_separator() {
        let input = "α\r\nβ\r\n".as_bytes();
        assert_eq!(replace(input, "\nβ", "").unwrap(), "α\r\n".as_bytes());
        for new in ["\na\nb", "\r\na\r\nb"] {
            assert_eq!(
                replace(input, "\nβ", new).unwrap(),
                "α\r\na\r\nb\r\n".as_bytes()
            );
        }
        assert_eq!(replace(b"a\r\nb", "\n", " + ").unwrap(), b"a + b");
        assert_eq!(replace(b"a\r\nb\nc", "\nc", "\nd").unwrap(), b"a\r\nb\nd");
        assert_eq!(replace(b"a\r\nb", "\r\nb", "\nc").unwrap(), b"a\nc");
    }

    #[test]
    fn leading_lf_normalization_still_checks_uniqueness_and_final_size() {
        assert_eq!(
            replace(b"a\r\nb\r\nb", "\nb", "").unwrap_err(),
            ERR_PATCH_NOT_UNIQUE
        );
        assert_eq!(
            replace(b"a\r\nb", "\nb", &"\n".repeat(MAX_BYTES / 2)).unwrap_err(),
            ERR_SIZE_LIMIT
        );
    }

    #[test]
    fn test_replace_empty_old() {
        let original = b"hello";
        assert_eq!(
            replace(original, "", "world").unwrap_err(),
            ERR_PATCH_NOT_UNIQUE
        );
    }

    #[test]
    fn test_replace_not_found() {
        let original = b"hello";
        assert_eq!(
            replace(original, "world", "there").unwrap_err(),
            ERR_PATCH_NOT_UNIQUE
        );
        assert!(replace_failure_message(original, "world").contains("zero matches"));
        assert!(replace_failure_message(original, "").contains("empty"));
        assert!(replace_failure_message(b"aaa", "aa").contains("more than once"));
    }

    #[test]
    fn test_replace_overlapping_or_multiple() {
        let original = b"aaa";
        assert_eq!(
            replace(original, "aa", "b").unwrap_err(),
            ERR_PATCH_NOT_UNIQUE
        );

        let original_mult = b"hello world hello";
        assert_eq!(
            replace(original_mult, "hello", "hi").unwrap_err(),
            ERR_PATCH_NOT_UNIQUE
        );
    }

    #[test]
    fn test_replace_unicode_overlap_and_unique() {
        let original = "😀😀".as_bytes();
        assert_eq!(
            replace(original, "😀", "😎").unwrap_err(),
            ERR_PATCH_NOT_UNIQUE
        );

        let original_single = "Привет, мир!".as_bytes();
        let res = replace(original_single, "мир", "вселенная").unwrap();
        assert_eq!(res, "Привет, вселенная!".as_bytes());
    }

    #[test]
    fn test_replace_invalid_utf8() {
        let invalid = vec![0xff, 0xfe, 0xfd];
        assert_eq!(
            replace(&invalid, "old", "new").unwrap_err(),
            ERR_INVALID_UTF8
        );
    }

    #[test]
    fn test_replace_size_limits() {
        let over_bytes = vec![b'a'; MAX_BYTES + 1];
        assert_eq!(replace(&over_bytes, "a", "b").unwrap_err(), ERR_SIZE_LIMIT);

        let over_new = "b".repeat(MAX_BYTES + 1);
        assert_eq!(replace(b"a", "a", &over_new).unwrap_err(), ERR_SIZE_LIMIT);

        let exact_bytes = vec![b'a'; MAX_BYTES];
        let res = replace(&exact_bytes, "a", "a");
        // "a".repeat(4MiB) has multiple "a", so ERR_PATCH_NOT_UNIQUE
        assert_eq!(res.unwrap_err(), ERR_PATCH_NOT_UNIQUE);

        // Result growth over limit
        let mut base = "x".repeat(MAX_BYTES - 1);
        base.push('y');
        let res_grow = replace(base.as_bytes(), "y", "yy");
        assert_eq!(res_grow.unwrap_err(), ERR_SIZE_LIMIT);

        // Result exact limit
        let res_exact = replace(base.as_bytes(), "y", "z");
        assert!(res_exact.is_ok());
        assert_eq!(res_exact.unwrap().len(), MAX_BYTES);
    }

    #[test]
    fn test_replace_empty_replacement() {
        let original = b"start remove_me end";
        let res = replace(original, " remove_me", "").unwrap();
        assert_eq!(res, b"start end");
    }
}
