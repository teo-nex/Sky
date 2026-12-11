// SPDX-License-Identifier: MPL-2.0
use crate::json::JsonValue as J;

pub(crate) const OPTIONAL: &[&str] = &["code_search", "code_compute", "code_run", "code_browser", "code_computer"];

pub(crate) fn name(tool: &J) -> &str {
    tool.get("function").and_then(|f| f.get("name")).and_then(J::as_str).unwrap_or("")
}

// In eager mode the edit schema and the available commands depend on the task.
// Keep them behind invariant schemas. UI tools are already authorization-specific.
pub(crate) fn eager(schema: &mut J) {
    if let J::Array(tools) = schema {
        tools.sort_by_key(|tool| matches!(name(tool), "code_change" | "code_run" | "code_browser" | "code_computer"));
    }
}

pub(crate) fn append_loaded(selected: &mut Vec<J>, catalog: &[J], active: &[String]) {
    for name_loaded in active {
        if let Some(tool) = catalog.iter().find(|t| name(t) == name_loaded) {
            selected.push(tool.clone());
        }
    }
}
