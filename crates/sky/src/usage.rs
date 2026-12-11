// SPDX-License-Identifier: MPL-2.0
//! Common interpretation of provider usage for per-attempt events and receipts.
use crate::json::JsonValue;

#[derive(Default)]
pub struct Counts {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub uncached: Option<u64>,
    pub writes: Option<u64>,
    pub writes_30m: Option<u64>,
    pub writes_12h: Option<u64>,
    pub reasoning: Option<u64>,
    origin: &'static str,
}

// A counter set containing any estimates cannot support an exact comparison.
pub(crate) fn origin_label(label: &JsonValue) -> &'static str {
    match label.as_str() {
        Some("provider" | "reported") => "reported",
        Some("mixed" | "estimated") => "estimated",
        _ => "unknown",
    }
}

impl Counts {
    pub fn from_provider(raw: &JsonValue) -> Self {
        let count = |key| raw.get(key).and_then(JsonValue::as_u64);
        let detail = |primary, alternate, key| {
            [primary, alternate]
                .into_iter()
                .find_map(|name| raw.get(name)?.get(key)?.as_u64())
        };
        let input = count("prompt_tokens").or_else(|| count("input_tokens"));
        let cached = detail(
            "prompt_tokens_details",
            "input_tokens_details",
            "cached_tokens",
        )
        .or_else(|| count("prompt_cache_hit_tokens"))
        .or_else(|| count("cached_input_tokens"))
        .or_else(|| count("cached_tokens"));
        let writes_by_ttl = |key| {
            ["input_tokens_details", "prompt_tokens_details"]
                .iter()
                .find_map(|name| {
                    raw.get(name)?
                        .get("cache_write_tokens_details")?
                        .get(key)?
                        .as_u64()
                })
        };
        Self {
            input,
            writes: detail(
                "input_tokens_details",
                "prompt_tokens_details",
                "cache_write_tokens",
            )
            .or_else(|| count("cache_write_tokens")),
            writes_30m: writes_by_ttl("ttl_30m_tokens").or_else(|| count("cache_write_30m_tokens")),
            writes_12h: writes_by_ttl("ttl_12h_tokens").or_else(|| count("cache_write_12h_tokens")),
            cached,
            output: count("completion_tokens").or_else(|| count("output_tokens")),
            uncached: count("prompt_cache_miss_tokens")
                .or_else(|| input.zip(cached).and_then(|(i, c)| i.checked_sub(c))),
            reasoning: detail(
                "completion_tokens_details",
                "output_tokens_details",
                "reasoning_tokens",
            )
            .or_else(|| count("reasoning_tokens")),
            origin: if raw.get("estimated").and_then(JsonValue::as_bool) == Some(true) {
                "estimated"
            } else {
                raw.get("usage_evidence")
                    .map(origin_label)
                    .unwrap_or("reported")
            },
        }
    }

    pub fn evidence(&self) -> &'static str {
        if [
            self.input,
            self.output,
            self.cached,
            self.uncached,
            self.writes,
            self.writes_30m,
            self.writes_12h,
            self.reasoning,
        ]
        .iter()
        .all(Option::is_none)
        {
            "unknown"
        } else {
            self.origin
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_top_level_counts_and_prefers_nested_reasoning() {
        for (text, expected) in [
            (r#"{"reasoning_tokens":11}"#, Some(11)),
            (
                r#"{"completion_tokens_details":{"reasoning_tokens":0},"reasoning_tokens":11}"#,
                Some(0),
            ),
            (
                r#"{"output_tokens_details":{"reasoning_tokens":7},"reasoning_tokens":11}"#,
                Some(7),
            ),
            (r#"{"reasoning_tokens":-1}"#, None),
        ] {
            let value = crate::json::parse(text).unwrap();
            assert_eq!(Counts::from_provider(&value).reasoning, expected);
        }
        for (text, expected) in [
            (r#"{"cached_tokens":256}"#, Some(256)),
            (
                r#"{"cached_tokens":256,"prompt_tokens_details":{"cached_tokens":0}}"#,
                Some(0),
            ),
            (r#"{"prompt_tokens":256}"#, None),
        ] {
            let raw = crate::json::parse(text).unwrap();
            assert_eq!(Counts::from_provider(&raw).cached, expected);
        }
        let cache_only = crate::json::parse(r#"{"cached_input_tokens":0}"#).unwrap();
        let counts = Counts::from_provider(&cache_only);
        assert_eq!(counts.cached, Some(0));
        assert_eq!(counts.evidence(), "reported");
    }
}
