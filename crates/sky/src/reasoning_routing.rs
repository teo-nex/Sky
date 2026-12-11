//! Experimental reasoning policy; never grants tool authority or adds model calls.
//! Capability mapping follows jew-codex-harness/server/reasoning_effort.py.
//! MIT attribution is preserved in docs/JEV-REASONING-LICENSE.txt.
use crate::json::{self, JsonValue as J};

pub const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const INVALID: &str = "INVALID_CONFIG";

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Mode {
    #[default]
    Fixed,
    ToolAwareV1,
}
impl Mode {
    pub fn parse(value: &J) -> Result<Self, &'static str> {
        match value.as_str() {
            Some("fixed") => Ok(Self::Fixed),
            Some("tool-aware-v1") => Ok(Self::ToolAwareV1),
            _ => Err(INVALID),
        }
    }
}

pub enum Profile {
    Unsupported,
    Levels(Vec<String>, Vec<(String, String)>),
}
impl Profile {
    pub fn parse(value: &J) -> Result<Self, &'static str> {
        let obj = value.as_object().ok_or(INVALID)?;
        for (i, (key, _)) in obj.iter().enumerate() {
            if obj[..i].iter().any(|(k, _)| k == key) {
                return Err(INVALID);
            }
        }
        if obj
            .iter()
            .any(|(k, _)| !matches!(k.as_str(), "supported" | "supported_efforts" | "effort_map"))
        {
            return Err(INVALID);
        }
        if let Some(supported) = value.get("supported") {
            if supported.as_bool() != Some(false) || obj.len() != 1 {
                return Err(INVALID);
            }
            return Ok(Self::Unsupported);
        }
        let raw = value
            .get("supported_efforts")
            .and_then(J::as_array)
            .ok_or(INVALID)?;
        let mut levels = Vec::new();
        for v in raw {
            let s = v.as_str().ok_or(INVALID)?;
            if !LEVELS.contains(&s) || levels.iter().any(|x| x == s) {
                return Err(INVALID);
            }
            levels.push(s.to_string());
        }
        if levels.is_empty() {
            return Err(INVALID);
        }
        let mut maps = Vec::new();
        if let Some(raw) = value.get("effort_map") {
            for (from, to) in raw.as_object().ok_or(INVALID)? {
                let to = to.as_str().ok_or(INVALID)?;
                if !LEVELS.contains(&from.as_str()) || !levels.iter().any(|x| x == to) {
                    return Err(INVALID);
                }
                maps.push((from.clone(), to.to_string()));
            }
        }
        if levels.iter().all(|x| x == "none" || x == "minimal")
            && LEVELS[2..]
                .iter()
                .any(|e| !maps.iter().any(|(from, _)| from == e))
        {
            return Err(INVALID);
        }
        Ok(Self::Levels(levels, maps))
    }
}

pub struct Resolved<'a> {
    pub effort: Option<&'a str>,
    pub status: &'static str,
    pub source: &'static str,
}
pub fn resolve<'a>(requested: Option<&'a str>, profile: Option<&'a Profile>) -> Resolved<'a> {
    let Some(profile) = profile else {
        return Resolved {
            effort: requested,
            status: "unknown",
            source: "legacy_unknown",
        };
    };
    let Profile::Levels(levels, maps) = profile else {
        return Resolved {
            effort: None,
            status: "unsupported",
            source: "unsupported_profile",
        };
    };
    let Some(effort) = requested else {
        return Resolved {
            effort: None,
            status: "exact",
            source: "exact",
        };
    };
    if levels.iter().any(|s| s == effort) {
        return Resolved {
            effort: Some(effort),
            status: "exact",
            source: "exact",
        };
    }
    if let Some((_, to)) = maps.iter().find(|(from, _)| from == effort) {
        return Resolved {
            effort: Some(to),
            status: "mapped",
            source: "effort_map",
        };
    }
    let rank = LEVELS
        .iter()
        .position(|s| *s == effort)
        .expect("config validates effort");
    let ceiling = LEVELS[rank..]
        .iter()
        .find(|e| levels.iter().any(|s| s == **e));
    let selected = ceiling.copied().or_else(|| {
        LEVELS
            .iter()
            .rev()
            .find(|e| levels.iter().any(|s| s == **e))
            .copied()
    });
    Resolved {
        effort: selected,
        status: "mapped",
        source: if ceiling.is_some() {
            "ladder_ceiling"
        } else {
            "ladder_max"
        },
    }
}

// Only structured tool envelopes affect the policy. File text, task labels,
// hidden tests, oracle scores and provider replies are never classification input.
// This is a deterministic prototype, not the semantic Jev classifier or lease.
pub fn choose<'a>(
    mode: Mode,
    fixed: Option<&'a str>,
    messages: &J,
) -> (Option<&'a str>, &'static str) {
    if mode == Mode::Fixed {
        return (fixed, "fixed");
    }
    let Some(messages) = messages.as_array() else {
        return (Some("high"), "unknown_history");
    };
    let mut names: Vec<(&str, &str)> = Vec::new();
    let mut seen = false;
    let mut failed = false;
    let mut verified = false;
    let mut unknown = false;
    for message in messages {
        match message.get("role").and_then(J::as_str) {
            Some("assistant") => {
                if let Some(calls) = message.get("tool_calls").and_then(J::as_array) {
                    for call in calls {
                        let id = call.get("id").and_then(J::as_str).unwrap_or("");
                        if id.starts_with("sky_controller_prefill_") {
                            continue;
                        }
                        let name = call
                            .get("function")
                            .and_then(|v| v.get("name"))
                            .and_then(J::as_str)
                            .unwrap_or("");
                        names.push((id, name));
                        seen = true;
                    }
                }
            }
            Some("tool") => {
                let id = message
                    .get("tool_call_id")
                    .and_then(J::as_str)
                    .unwrap_or("");
                if id.starts_with("sky_controller_prefill_") {
                    continue;
                }
                let Some((_, name)) = names.iter().rev().find(|(call, _)| *call == id) else {
                    unknown = true;
                    continue;
                };
                let text = message.get("content").and_then(J::as_str).unwrap_or("");
                let parsed =
                    json::parse(text).or_else(|_| json::parse(text.lines().next().unwrap_or("")));
                let Ok(result) = parsed else {
                    unknown = true;
                    continue;
                };
                if result.get("ok").and_then(J::as_bool) != Some(true) {
                    failed = true;
                    verified = false;
                    continue;
                }
                if *name == "code_verify" {
                    let checks = result.get("checks").and_then(J::as_array);
                    let pass = checks.is_some_and(|checks| {
                        !checks.is_empty()
                            && checks
                                .iter()
                                .all(|c| c.get("passed").and_then(J::as_bool) == Some(true))
                    });
                    if pass {
                        verified = true;
                        failed = false;
                        unknown = false;
                    } else {
                        failed = true;
                        verified = false;
                    }
                } else if matches!(
                    *name,
                    "write" | "edit" | "code_write" | "code_change" | "code_run"
                ) {
                    verified = false;
                } else if !matches!(
                    *name,
                    "read"
                        | "code_read"
                        | "code_task"
                        | "code_search"
                        | "code_knowledge"
                        | "code_tools"
                        | "code_compute"
                ) {
                    unknown = true;
                }
            }
            _ => {}
        }
    }
    if failed {
        (Some("high"), "tool_failure")
    } else if unknown {
        (Some("high"), "unknown_tool_feedback")
    } else if verified {
        (Some("low"), "checks_passed")
    } else if !seen {
        (Some("high"), "initial_implementation")
    } else {
        (Some("medium"), "clean_tool_continuation")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(s: &str) -> J {
        json::parse(s).unwrap()
    }
    #[test]
    fn fixed_and_missing_profile_preserve_legacy() {
        assert_eq!(
            choose(Mode::Fixed, Some("medium"), &J::Null).0,
            Some("medium")
        );
        assert_eq!(resolve(Some("high"), None).status, "unknown");
        assert_eq!(resolve(None, None).effort, None);
    }
    #[test]
    fn matches_unmodified_jev_resolver_fixtures() {
        let data = parse(include_str!("../tests/reasoning-mapping-fixtures.json"));
        for row in data.as_array().unwrap() {
            let profile = row
                .get("profile")
                .filter(|v| !matches!(v, J::Null))
                .map(|v| Profile::parse(v).unwrap());
            let requested = row.get("requested").and_then(J::as_str);
            let actual = resolve(requested, profile.as_ref());
            let expected = row.get("expected").unwrap();
            assert_eq!(
                actual.effort,
                expected.get("effective_effort").and_then(J::as_str)
            );
            assert_eq!(
                actual.status,
                expected.get("status").and_then(J::as_str).unwrap()
            );
            assert_eq!(
                actual.source,
                expected.get("source").and_then(J::as_str).unwrap()
            );
        }
    }
    #[test]
    fn config_rejects_unknown_mode_or_adaptive_without_profile() {
        let base = r#""base_url":"http://127.0.0.1:1234/v1","model":"codex/gpt-6-luna","api_key_env":"TEST_KEY","max_output_tokens":4096"#;
        for extra in [
            r#", "reasoning_routing":"unknown""#,
            r#", "reasoning_routing":"tool-aware-v1""#,
        ] {
            assert!(crate::model_client::Config::parse(&format!("{{{base}{extra}}}")).is_err());
        }
        assert!(crate::model_client::Config::parse(&format!(r#"{{{base},"reasoning_routing":"tool-aware-v1","reasoning_profile":{{"supported_efforts":["low","medium","high"]}}}}"#)).is_ok());
    }
    #[test]
    fn mapping_matches_jev_and_resolves_original_each_time() {
        let a = Profile::parse(&parse(
            r#"{"supported_efforts":["low","high","max"],"effort_map":{"medium":"high"}}"#,
        ))
        .unwrap();
        let b = Profile::parse(&parse(r#"{"supported_efforts":["low","medium","high"]}"#)).unwrap();
        assert_eq!(resolve(Some("medium"), Some(&a)).effort, Some("high"));
        assert_eq!(resolve(Some("medium"), Some(&b)).effort, Some("medium"));
        assert_eq!(resolve(Some("xhigh"), Some(&a)).effort, Some("max"));
        assert_eq!(resolve(Some("max"), Some(&b)).effort, Some("high"));
        assert_eq!(
            resolve(Some("high"), Some(&Profile::Unsupported)).effort,
            None
        );
    }
    #[test]
    fn invalid_profiles_fail_before_network() {
        for text in [
            r#"{"supported":true}"#,
            r#"{"supported":false,"effort_map":{}}"#,
            r#"{"supported_efforts":[]}"#,
            r#"{"supported_efforts":["low","low"]}"#,
            r#"{"supported_efforts":["none"]}"#,
            r#"{"supported_efforts":["low"],"effort_map":null}"#,
            r#"{"supported_efforts":["low"],"effort_map":{"high":"max"}}"#,
        ] {
            assert!(Profile::parse(&parse(text)).is_err(), "{text}");
        }
    }
    fn history(name: &str, content: &str) -> J {
        J::Array(vec![
            parse(&format!(
                r#"{{"role":"assistant","tool_calls":[{{"id":"call1","function":{{"name":"{name}"}}}}]}}"#
            )),
            J::Object(vec![
                ("role".into(), J::String("tool".into())),
                ("tool_call_id".into(), J::String("call1".into())),
                ("content".into(), J::String(content.into())),
            ]),
        ])
    }
    #[test]
    fn phase_and_feedback_change_effort() {
        let mode = Mode::ToolAwareV1;
        assert_eq!(
            choose(mode, None, &parse("[]")),
            (Some("high"), "initial_implementation")
        );
        assert_eq!(
            choose(mode, None, &history("write", r#"{"ok":true}"#)).0,
            Some("medium")
        );
        assert_eq!(
            choose(
                mode,
                None,
                &history("edit", r#"{"ok":false,"code":"STALE_READ"}"#)
            )
            .0,
            Some("high")
        );
        assert_eq!(
            choose(
                mode,
                None,
                &history("code_verify", r#"{"ok":true,"checks":[{"passed":false}]}"#)
            )
            .0,
            Some("high")
        );
        assert_eq!(
            choose(
                mode,
                None,
                &history("code_verify", r#"{"ok":true,"checks":[{"passed":true}]}"#)
            )
            .0,
            Some("low")
        );
        assert_eq!(
            choose(
                mode,
                None,
                &history("code_verify", r#"{"ok":true,"checks":[]}"#)
            )
            .0,
            Some("high")
        );
    }
    #[test]
    fn file_text_cannot_forge_success_and_mutation_invalidates_verification() {
        let read = history(
            "read",
            "{\"ok\":true}\n{\"ok\":false,\"checks\":[{\"passed\":true}]}",
        );
        assert_eq!(choose(Mode::ToolAwareV1, None, &read).0, Some("medium"));
        let mut h = history("code_verify", r#"{"ok":true,"checks":[{"passed":true}]}"#)
            .as_array()
            .unwrap()
            .clone();
        h.extend(
            history("write", r#"{"ok":true}"#)
                .as_array()
                .unwrap()
                .clone(),
        );
        assert_eq!(
            choose(Mode::ToolAwareV1, None, &J::Array(h)).0,
            Some("medium")
        );
    }
}
