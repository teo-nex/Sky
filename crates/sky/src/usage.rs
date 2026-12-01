// SPDX-License-Identifier: MPL-2.0
//! Common interpretation of provider usage for per-attempt events and receipts.
use crate::json::JsonValue;

#[derive(Default)]
pub struct Counts {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub uncached: Option<u64>,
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
        .or_else(|| count("prompt_cache_hit_tokens"));
        Self {
            input,
            cached,
            output: count("completion_tokens").or_else(|| count("output_tokens")),
            uncached: count("prompt_cache_miss_tokens")
                .or_else(|| input.zip(cached).and_then(|(i, c)| i.checked_sub(c))),
            reasoning: detail(
                "completion_tokens_details",
                "output_tokens_details",
                "reasoning_tokens",
            ),
            origin: if raw.get("estimated").and_then(JsonValue::as_bool) == Some(true) {
                "estimated"
            } else {
                raw.get("usage_evidence").map(origin_label).unwrap_or("reported")
            },
        }
    }

    pub fn evidence(&self) -> &'static str {
        if [
            self.input,
            self.output,
            self.cached,
            self.uncached,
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
