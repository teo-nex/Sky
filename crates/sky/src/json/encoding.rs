// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Canonical evidence uses sorted keys. Provider requests retain insertion order.
use super::JsonValue;

// Only ASCII bytes need escaping. A match always falls on a UTF-8 boundary.
#[inline]
fn escape(byte: u8) -> Option<&'static str> {
    match byte {
        b'"' => Some("\\\""),
        b'\\' => Some("\\\\"),
        8 => Some("\\b"),
        9 => Some("\\t"),
        10 => Some("\\n"),
        12 => Some("\\f"),
        13 => Some("\\r"),
        0..=31 => Some(""), // Unicode escape with a dynamic hex suffix
        _ => None,
    }
}

/// Exact wire bytes, including both quotes. Stop as soon as the budget is exceeded.
pub fn escaped_len(text: &str, budget: usize) -> Option<usize> {
    let mut left = budget.checked_sub(2)?.checked_sub(text.len())?;
    for &byte in text.as_bytes() {
        if let Some(code) = escape(byte) {
            left = left.checked_sub(if code.is_empty() { 5 } else { 1 })?;
        }
    }
    Some(budget - left)
}

/// Count emitted bytes without allocating a serialization or sorting keys.
/// This measures an existing tree. Callers validating external input still
/// check number grammar, allowed fields and other domain constraints.
pub fn encoded_len(value: &JsonValue, budget: usize, depth_left: usize) -> Option<usize> {
    let mut left = budget;
    match value {
        JsonValue::Null | JsonValue::Bool(true) => left = left.checked_sub(4)?,
        JsonValue::Bool(false) => left = left.checked_sub(5)?,
        JsonValue::Number(n) => left = left.checked_sub(n.len())?,
        JsonValue::String(text) => return escaped_len(text, budget),
        JsonValue::Array(items) => {
            left = left
                .checked_sub(2)?
                .checked_sub(items.len().saturating_sub(1))?;
            for item in items {
                left -= encoded_len(item, left, depth_left.checked_sub(1)?)?;
            }
        }
        JsonValue::Object(fields) => {
            left = left
                .checked_sub(2)?
                .checked_sub(fields.len().saturating_sub(1))?
                .checked_sub(fields.len())?;
            for (key, item) in fields {
                left -= escaped_len(key, left)?;
                left -= encoded_len(item, left, depth_left.checked_sub(1)?)?;
            }
        }
    }
    Some(budget - left)
}

pub(crate) fn escape_str_into(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    let mut start = 0;
    for (i, &byte) in text.as_bytes().iter().enumerate() {
        let Some(code) = escape(byte) else {
            continue;
        };
        out.push_str(&text[start..i]);
        if code.is_empty() {
            out.push_str("\\u00");
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 15) as usize] as char);
        } else {
            out.push_str(code);
        }
        start = i + 1;
    }
    out.push_str(&text[start..]);
    out.push('"');
}

fn write_fields<'a, const SORT: bool>(
    entries: impl Iterator<Item = &'a (String, JsonValue)>,
    out: &mut String,
) {
    for (i, (key, value)) in entries.enumerate() {
        if i > 0 {
            out.push(',');
        }
        escape_str_into(key, out);
        out.push(':');
        write_value::<SORT>(value, out);
    }
}

fn write_value<const SORT: bool>(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonValue::Number(n) => out.push_str(n),
        JsonValue::String(text) => escape_str_into(text, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value::<SORT>(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(fields) => {
            out.push('{');
            if SORT && !fields.is_sorted_by(|a, b| a.0 <= b.0) {
                let mut ordered: Vec<_> = fields.iter().collect();
                ordered.sort_by(|a, b| a.0.cmp(&b.0));
                write_fields::<SORT>(ordered.into_iter(), out);
            } else {
                write_fields::<SORT>(fields.iter(), out);
            }
            out.push('}');
        }
    }
}

pub(crate) fn write_request(value: &JsonValue, out: &mut String) {
    write_value::<false>(value, out)
}

pub fn stringify(value: &JsonValue) -> String {
    let mut out = String::new();
    write_value::<true>(value, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_keys_preserve_provider_order_and_canonical_sort_is_stable() {
        let tree = JsonValue::Object(vec![
            (
                "z".into(),
                JsonValue::Object(vec![
                    ("b".into(), JsonValue::Null),
                    ("a".into(), JsonValue::Bool(true)),
                ]),
            ),
            ("a".into(), JsonValue::Bool(false)),
            ("a".into(), JsonValue::Null),
        ]);
        let mut wire = String::new();
        write_request(&tree, &mut wire);
        assert_eq!(wire, r#"{"z":{"b":null,"a":true},"a":false,"a":null}"#);
        assert_eq!(
            stringify(&tree),
            r#"{"a":false,"a":null,"z":{"a":true,"b":null}}"#
        );
        assert_eq!(encoded_len(&tree, wire.len(), 2), Some(wire.len()));
        assert_eq!(encoded_len(&tree, wire.len(), 1), None);
    }
    #[test]
    fn every_ascii_byte_next_to_unicode_round_trips_at_exact_budget() {
        for ch in 0u8..=127 {
            let text = format!("я{}🦀", ch as char);
            let tree = JsonValue::String(text.clone());
            let encoded = stringify(&tree);
            let n = encoded.len();
            assert_eq!(crate::json::parse(&encoded).unwrap(), tree);
            assert_eq!(escaped_len(&text, n), Some(n));
            assert_eq!(escaped_len(&text, n - 1), None);
            assert_eq!(encoded_len(&tree, n, 0), Some(n));
        }
    }
    #[test]
    fn containers_account_for_all_delimiters_and_keys() {
        for raw in [r#"[]"#, r#"{}"#, r#"[null,false,123,{"\"\n":["é",true]}]"#] {
            let tree = crate::json::parse(raw).unwrap();
            for budget in 0..=raw.len() + 1 {
                assert_eq!(
                    encoded_len(&tree, budget, 64),
                    (budget >= raw.len()).then_some(raw.len())
                );
            }
        }
    }
}
