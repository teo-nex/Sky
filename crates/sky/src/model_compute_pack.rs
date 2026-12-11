// Sky by NEXCORE · Created by Teo
// SPDX-License-Identifier: MPL-2.0

//! A short binary payload built from explicit numbers, without file or host access.
use super::{J, MAX_RESULT_ITEMS, R, json};
use base64::{Engine, engine::general_purpose::STANDARD};

pub(super) const FORM: &str =
    "Use pack_f32le([numbers]) with 1 to 128 finite JSON numbers and no path.";

pub(super) fn requested(expr: &str) -> bool {
    expr.trim_start().starts_with("pack_f32le(")
}

pub(super) fn pack(expr: &str) -> R<J> {
    let literal = expr
        .trim()
        .strip_prefix("pack_f32le(")
        .and_then(|s| s.strip_suffix(')'))
        .ok_or(FORM)?;
    let parsed = json::parse(literal).map_err(|_| FORM)?;
    let values = parsed.as_array().ok_or(FORM)?;
    if values.is_empty() || values.len() > MAX_RESULT_ITEMS {
        return Err(FORM);
    }
    let mut bytes = Vec::with_capacity(4 * values.len());
    for cell in values {
        let J::Number(value) = cell else {
            return Err(FORM);
        };
        let number = value.parse::<f32>().map_err(|_| FORM)?;
        if !number.is_finite() {
            return Err(FORM);
        }
        bytes.extend_from_slice(&number.to_le_bytes());
    }
    Ok(J::Object(vec![
        ("byte_length".into(), J::Number(bytes.len().to_string())),
        ("base64".into(), J::String(STANDARD.encode(bytes))),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encodes_little_endian_float_bytes_and_rejects_nonfinite_or_excess_input() {
        let result = pack("pack_f32le([1,-2.5,0])").unwrap();
        assert_eq!(
            result.get("base64").and_then(J::as_str),
            Some("AACAPwAAIMAAAAAA")
        );
        assert_eq!(result.get("byte_length").and_then(J::as_u64), Some(12));
        for expr in [
            "pack_f32le([])",
            "pack_f32le([1e99])",
            "pack_f32le([\"5\"])",
            "pack_f32le([[0]])",
        ] {
            assert!(pack(expr).is_err());
        }
        assert!(
            pack(&format!(
                "pack_f32le([{}])",
                vec!["0"; MAX_RESULT_ITEMS + 1].join(",")
            ))
            .is_err()
        );
    }
}
