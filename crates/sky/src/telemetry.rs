// SPDX-License-Identifier: MPL-2.0

use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::json::{self, JsonValue as J};

pub(crate) fn enabled() -> bool {
    std::env::var_os("SKY_RUN_EVENTS").is_some()
}

pub(crate) fn number(value: impl ToString) -> J {
    J::Number(value.to_string())
}

pub(crate) fn elapsed(duration: Duration) -> J {
    number(duration.as_millis())
}

pub(crate) fn emit(event: &str, fields: &[(&str, J)]) {
    let Some(path) = std::env::var_os("SKY_RUN_EVENTS") else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path) else {
        return;
    };
    let mut row = vec![
        ("schema".into(), number(1)),
        ("event".into(), J::String(event.into())),
        (
            "ts_ms".into(),
            elapsed(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default(),
            ),
        ),
    ];
    row.extend(
        fields
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone())),
    );
    let line = json::stringify(&J::Object(row)) + "\n";
    let _ = file.write_all(line.as_bytes());
}

pub(crate) fn value(input: Option<u64>) -> J {
    input.map(number).unwrap_or(J::Null)
}

pub(crate) fn usage(raw: Option<&J>) -> J {
    let counts = raw
        .map(crate::usage::Counts::from_provider)
        .unwrap_or_default();
    J::Object(vec![
        ("input_tokens".into(), value(counts.input)),
        ("cached_input_tokens".into(), value(counts.cached)),
        (
            "inconsistent_cache".into(),
            J::Bool(counts.inconsistent_cache),
        ),
        ("cache_write_tokens".into(), value(counts.writes)),
        ("cache_write_30m_tokens".into(), value(counts.writes_30m)),
        ("cache_write_12h_tokens".into(), value(counts.writes_12h)),
        ("uncached_input_tokens".into(), value(counts.uncached)),
        ("output_tokens".into(), value(counts.output)),
        ("reasoning_tokens".into(), value(counts.reasoning)),
        ("usage_evidence".into(), J::String(counts.evidence().into())),
    ])
}

pub(crate) fn tool(call: &crate::stream_turn::ToolCall, result: &J) {
    if !enabled() {
        return;
    }
    let mut fields = vec![
        ("tool", J::String(call.name.clone())),
        (
            "ok",
            result
                .get("ok")
                .and_then(J::as_bool)
                .map(J::Bool)
                .unwrap_or(J::Null),
        ),
        ("result_bytes", number(json::stringify(result).len())),
    ];
    if result.get("ok").and_then(J::as_bool) == Some(false)
        && let Some(code) = result
            .get("code")
            .and_then(J::as_str)
            .filter(|code| crate::model_tool_result::rv_code(code))
    {
        fields.push(("error_code", J::String(code.into())));
    }
    if call.name == "code_read" {
        if let Some(path) = result.get("path").and_then(J::as_str) {
            // Correlate reads within the run without retaining project names.
            let salt = std::env::var("SKY_RUN_EVENTS").unwrap_or_default();
            fields.push((
                "path_id",
                J::String(crate::sha256::hex(format!("{salt}\0{path}").as_bytes())),
            ));
            if let Some(text) = result.get("text").and_then(J::as_str) {
                fields.push((
                    "page_id",
                    J::String(crate::sha256::hex(
                        format!("{salt}\0{path}\0{text}").as_bytes(),
                    )),
                ));
                fields.push(("text_bytes", number(text.len())));
            }
        }
        if let Some(truncated) = result.get("truncated").and_then(J::as_bool) {
            fields.push(("truncated", J::Bool(truncated)));
        }
    }
    emit("tool_done", &fields);
}
