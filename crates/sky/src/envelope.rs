// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;

use crate::json::{
    JsonValue, MAX_CONTROL_JSON_BYTES as MAX_JSON_BYTES, parse_control as parse, stringify,
};
use crate::revision::{Snapshot, snapshot};
use crate::sealed::{Draft, Policy, parse_draft, parse_policy, validate_draft_authority};
use crate::sha256::hex;

#[derive(Debug, Clone, PartialEq)]
pub struct Validated {
    pub draft: Draft,
    pub policy: Policy,
    pub snapshot: Snapshot,
    pub digest: String,
    pub operator_sha256: String,
}

fn is_lowercase_hex_64(s: &str) -> bool {
    if s.len() != 64 {
        return false;
    }
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn validate(project: &Path, text: &str, policy: &Policy) -> Result<Validated, String> {
    if text.len() > MAX_JSON_BYTES {
        return Err(format!(
            "envelope text exceeds maximum allowed size of {} bytes (got {})",
            MAX_JSON_BYTES,
            text.len()
        ));
    }

    let parsed_envelope = parse(text)?;
    let envelope_obj = parsed_envelope
        .as_object()
        .ok_or_else(|| "envelope root must be a JSON object".to_string())?;

    let envelope_keys = [
        "schema_version",
        "task_id",
        "goal",
        "inputs",
        "scope",
        "checks",
        "commands",
        "context",
        "requirements",
        "budgets",
        "baseline",
        "project_rules",
        "operator_sha256",
        "digest",
    ];

    for (k, _) in envelope_obj {
        if !envelope_keys.contains(&k.as_str()) {
            return Err(format!("unknown key in envelope: '{}'", k));
        }
    }

    let incoming_operator_sha256 = envelope_obj
        .iter()
        .find(|(k, _)| k == "operator_sha256")
        .and_then(|(_, v)| v.as_str())
        .ok_or_else(|| "missing or invalid 'operator_sha256' string in envelope".to_string())?;

    if !is_lowercase_hex_64(incoming_operator_sha256) {
        return Err("operator_sha256 must be a 64-character lowercase hex string".to_string());
    }

    let incoming_digest = envelope_obj
        .iter()
        .find(|(k, _)| k == "digest")
        .and_then(|(_, v)| v.as_str())
        .ok_or_else(|| "missing or invalid 'digest' string in envelope".to_string())?;

    if !is_lowercase_hex_64(incoming_digest) {
        return Err("digest must be a 64-character lowercase hex string".to_string());
    }

    if !envelope_obj.iter().any(|(k, _)| k == "baseline") {
        return Err("missing 'baseline' in envelope".to_string());
    }
    if !envelope_obj.iter().any(|(k, _)| k == "project_rules") {
        return Err("missing 'project_rules' in envelope".to_string());
    }

    // Extract four envelope fields only for exact draft projection, parse_draft; unknown field remains invalid draft
    let draft_fields: Vec<(String, JsonValue)> = envelope_obj
        .iter()
        .filter(|(k, _)| {
            k != "baseline" && k != "project_rules" && k != "operator_sha256" && k != "digest"
        })
        .cloned()
        .collect();

    let draft_val = JsonValue::Object(draft_fields);
    let draft_canonical = stringify(&draft_val);
    let parsed_draft = parse_draft(&draft_canonical)?;

    // Reparse complete independent policy projection and validate_draft_authority before project read
    let policy_canonical = stringify(&policy.to_json_value());
    let reparsed_policy = parse_policy(&policy_canonical)?;
    validate_draft_authority(&parsed_draft, &reparsed_policy)?;

    // Verify canonical digest with only digest removed
    let pre_digest_fields: Vec<(String, JsonValue)> = envelope_obj
        .iter()
        .filter(|(k, _)| k != "digest")
        .cloned()
        .collect();
    let pre_digest_val = JsonValue::Object(pre_digest_fields);
    let computed_digest = hex(stringify(&pre_digest_val).as_bytes());
    if computed_digest != incoming_digest {
        return Err(format!(
            "digest mismatch: expected '{}', got '{}'",
            computed_digest, incoming_digest
        ));
    }

    // Recompute exact snapshot and envelope via accepted seal helper
    let sealed_data = seal_internal(project, &parsed_draft, &reparsed_policy)?;

    // Compare complete expected sealed value to incoming value using json::stringify canonical equality
    let expected_canonical = stringify(&sealed_data.value);
    let incoming_canonical = stringify(&parsed_envelope);
    if expected_canonical != incoming_canonical {
        return Err(
            "envelope canonical representation does not match expected sealed envelope".to_string(),
        );
    }

    let expected_digest = hex(stringify(&pre_digest_val).as_bytes());

    Ok(Validated {
        draft: sealed_data.draft,
        policy: sealed_data.policy,
        snapshot: sealed_data.snapshot,
        digest: expected_digest,
        operator_sha256: incoming_operator_sha256.to_string(),
    })
}

#[allow(dead_code)]
pub(crate) struct SealedData {
    pub value: JsonValue,
    pub draft: Draft,
    pub policy: Policy,
    pub snapshot: Snapshot,
}

pub(crate) fn seal_internal(
    project: &Path,
    draft: &Draft,
    policy: &Policy,
) -> Result<SealedData, String> {
    // Reparse draft/policy typed projections with accepted parsers
    let draft_canonical = stringify(&draft.to_json_value());
    let reparsed_draft = parse_draft(&draft_canonical)?;

    let policy_canonical = stringify(&policy.to_json_value());
    let reparsed_policy = parse_policy(&policy_canonical)?;

    // Validate authority BEFORE filesystem read
    validate_draft_authority(&reparsed_draft, &reparsed_policy)?;

    // Snapshot selected files/rules
    let snap = snapshot(project, &reparsed_draft)?;

    // Operator SHA256: canonical COMPLETE validated policy
    let operator_sha256 = hex(policy_canonical.as_bytes());

    // Exact fields: all draft fields plus baseline, project_rules, operator_sha256, digest
    // Baseline map strings/null
    let baseline_fields: Vec<(String, JsonValue)> = snap
        .baseline
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                match v {
                    Some(s) => JsonValue::String(s.clone()),
                    None => JsonValue::Null,
                },
            )
        })
        .collect();
    let baseline_val = JsonValue::Object(baseline_fields);

    // project_rules: ordered {source, sha256, text}
    let project_rules_fields: Vec<JsonValue> = snap
        .project_rules
        .iter()
        .map(|r| {
            JsonValue::Object(vec![
                ("source".to_string(), JsonValue::String(r.source.clone())),
                ("sha256".to_string(), JsonValue::String(r.sha256.clone())),
                ("text".to_string(), JsonValue::String(r.text.clone())),
            ])
        })
        .collect();
    let project_rules_val = JsonValue::Array(project_rules_fields);

    // Build envelope fields without digest
    let mut envelope_fields: Vec<(String, JsonValue)> = Vec::new();

    // Draft fields in canonical order as produced by Draft::to_json_value
    match reparsed_draft.to_json_value() {
        JsonValue::Object(fields) => {
            for (k, v) in fields {
                envelope_fields.push((k, v));
            }
        }
        _ => return Err("draft serialization must be an object".to_string()),
    }

    envelope_fields.push(("baseline".to_string(), baseline_val));
    envelope_fields.push(("project_rules".to_string(), project_rules_val));
    envelope_fields.push((
        "operator_sha256".to_string(),
        JsonValue::String(operator_sha256),
    ));

    // Digest: SHA canonical envelope with only digest absent
    let pre_envelope_val = JsonValue::Object(envelope_fields.clone());
    let pre_envelope_canonical = stringify(&pre_envelope_val);
    let digest = hex(pre_envelope_canonical.as_bytes());

    envelope_fields.push(("digest".to_string(), JsonValue::String(digest)));

    let final_envelope_val = JsonValue::Object(envelope_fields);
    let final_canonical = stringify(&final_envelope_val);

    if final_canonical.len() > MAX_JSON_BYTES {
        return Err(format!(
            "canonical encoded envelope exceeds limit of {} bytes (got {})",
            MAX_JSON_BYTES,
            final_canonical.len()
        ));
    }

    Ok(SealedData {
        value: final_envelope_val,
        draft: reparsed_draft,
        policy: reparsed_policy,
        snapshot: snap,
    })
}

pub fn seal(project: &Path, draft: &Draft, policy: &Policy) -> Result<JsonValue, String> {
    seal_internal(project, draft, policy).map(|data| data.value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::sealed::{Budgets, DraftContext, PolicyRow, Requirement};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

    fn create_test_dir(label: &str) -> std::path::PathBuf {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sky_env_test_{}_{}_{}_{}",
            label,
            std::process::id(),
            ts,
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        return dir;
        #[cfg(not(windows))]
        return dir.canonicalize().unwrap();
    }

    fn sample_budgets() -> Budgets {
        Budgets {
            model_calls: 10,
            tool_calls: 20,
            seconds: 60,
            context_chars: 1000,
        }
    }

    #[test]
    fn test_seal_success_creates_envelope() {
        let temp_dir = create_test_dir("success");
        let file_path = temp_dir.join("file1.txt");
        fs::write(&file_path, "hello world").unwrap();

        let draft = Draft {
            schema_version: 2,
            task_id: "test-task-1".to_string(),
            goal: "a test goal".to_string(),
            inputs: vec!["file1.txt".to_string()],
            write_scope: vec!["file1.txt".to_string()],
            checks: vec!["check1".to_string()],
            commands: vec!["run1".to_string()],
            context: DraftContext {
                summary: "summary".to_string(),
            },
            requirements: vec![Requirement {
                text: "req1".to_string(),
                source: "user".to_string(),
                checks: vec!["check1".to_string()],
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let policy = Policy {
            read: vec!["file1.txt".to_string()],
            write: vec!["file1.txt".to_string()],
            checks: vec![PolicyRow {
                id: "check1".to_string(),
                argv: vec!["cargo".to_string(), "check".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            commands: vec![PolicyRow {
                id: "run1".to_string(),
                argv: vec!["echo".to_string(), "ok".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let res = seal(&temp_dir, &draft, &policy);
        assert!(res.is_ok(), "seal should succeed: {:?}", res.err());
        let env_val = res.unwrap();
        if let JsonValue::Object(map) = env_val {
            let keys: Vec<String> = map.iter().map(|(k, _)| k.clone()).collect();
            assert!(keys.contains(&"digest".to_string()));
            assert!(keys.contains(&"operator_sha256".to_string()));
            assert!(keys.contains(&"baseline".to_string()));
            assert!(keys.contains(&"project_rules".to_string()));
            assert!(keys.contains(&"task_id".to_string()));
        } else {
            panic!("Expected JsonValue::Object");
        }

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_seal_authority_denial_before_fs() {
        let temp_dir = create_test_dir("denial");
        // Do NOT create the unpermitted file; authority check must fail first

        let draft = Draft {
            schema_version: 2,
            task_id: "test-task-2".to_string(),
            goal: "goal".to_string(),
            inputs: vec!["forbidden.txt".to_string()],
            write_scope: vec!["allowed.txt".to_string()],
            checks: vec!["check1".to_string()],
            commands: vec!["run1".to_string()],
            context: DraftContext {
                summary: "summary".to_string(),
            },
            requirements: vec![Requirement {
                text: "req1".to_string(),
                source: "user".to_string(),
                checks: vec!["check1".to_string()],
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let policy = Policy {
            read: vec!["allowed.txt".to_string()],
            write: vec!["allowed.txt".to_string()],
            checks: vec![PolicyRow {
                id: "check1".to_string(),
                argv: vec!["cargo".to_string(), "check".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            commands: vec![PolicyRow {
                id: "run1".to_string(),
                argv: vec!["echo".to_string(), "ok".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let res = seal(&temp_dir, &draft, &policy);
        assert!(res.is_err());
        let err_msg = res.unwrap_err();
        assert!(err_msg.contains("not permitted by policy read capabilities"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_validate_success_roundtrip() {
        let temp_dir = create_test_dir("validate_ok");
        let file_path = temp_dir.join("file1.txt");
        fs::write(&file_path, "content-1").unwrap();

        let draft = Draft {
            schema_version: 2,
            task_id: "val-task-1".to_string(),
            goal: "valid goal".to_string(),
            inputs: vec!["file1.txt".to_string()],
            write_scope: vec!["file1.txt".to_string()],
            checks: vec!["check1".to_string()],
            commands: vec!["run1".to_string()],
            context: DraftContext {
                summary: "summary".to_string(),
            },
            requirements: vec![Requirement {
                text: "req1".to_string(),
                source: "user".to_string(),
                checks: vec!["check1".to_string()],
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let policy = Policy {
            read: vec!["file1.txt".to_string()],
            write: vec!["file1.txt".to_string()],
            checks: vec![PolicyRow {
                id: "check1".to_string(),
                argv: vec!["cargo".to_string(), "check".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            commands: vec![PolicyRow {
                id: "run1".to_string(),
                argv: vec!["echo".to_string(), "ok".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let sealed = seal(&temp_dir, &draft, &policy).expect("seal must succeed");
        let sealed_text = stringify(&sealed);

        let validated = validate(&temp_dir, &sealed_text, &policy).expect("validate must succeed");
        assert_eq!(validated.draft.task_id, "val-task-1");
        assert_eq!(validated.digest.len(), 64);
        assert_eq!(validated.operator_sha256.len(), 64);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_validate_rejects_tampered_baseline_or_extra_field() {
        let temp_dir = create_test_dir("validate_tamper");
        let file_path = temp_dir.join("file1.txt");
        fs::write(&file_path, "content-1").unwrap();

        let draft = Draft {
            schema_version: 2,
            task_id: "val-task-2".to_string(),
            goal: "valid goal".to_string(),
            inputs: vec!["file1.txt".to_string()],
            write_scope: vec!["file1.txt".to_string()],
            checks: vec!["check1".to_string()],
            commands: vec!["run1".to_string()],
            context: DraftContext {
                summary: "summary".to_string(),
            },
            requirements: vec![Requirement {
                text: "req1".to_string(),
                source: "user".to_string(),
                checks: vec!["check1".to_string()],
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let policy = Policy {
            read: vec!["file1.txt".to_string()],
            write: vec!["file1.txt".to_string()],
            checks: vec![PolicyRow {
                id: "check1".to_string(),
                argv: vec!["cargo".to_string(), "check".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            commands: vec![PolicyRow {
                id: "run1".to_string(),
                argv: vec!["echo".to_string(), "ok".to_string()],
                cwd: ".".to_string(),
                timeout: 30,
            }],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let sealed = seal(&temp_dir, &draft, &policy).expect("seal must succeed");

        // Tamper with extra key
        let mut tampered_obj = match sealed {
            JsonValue::Object(map) => map,
            _ => panic!("expected object"),
        };
        tampered_obj.push((
            "extra_field".to_string(),
            JsonValue::String("evil".to_string()),
        ));
        let tampered_text = stringify(&JsonValue::Object(tampered_obj));

        let res = validate(&temp_dir, &tampered_text, &policy);
        assert!(res.is_err());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_validate_rejects_oversized_text() {
        let temp_dir = create_test_dir("validate_oversized");
        let temp_dir = temp_dir.canonicalize().unwrap_or(temp_dir);

        let policy = Policy {
            read: vec!["file1.txt".to_string()],
            write: vec!["file1.txt".to_string()],
            checks: vec![],
            commands: vec![],
            budgets: sample_budgets(),
            raw_json: JsonValue::Null,
        };

        let huge_text = " ".repeat(MAX_JSON_BYTES + 1);
        let res = validate(&temp_dir, &huge_text, &policy);
        assert!(res.is_err());

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
