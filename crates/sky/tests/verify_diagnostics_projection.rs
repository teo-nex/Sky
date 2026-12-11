// Sky by NEXCORE · Created by Teo
// SPDX-License-Identifier: MPL-2.0
use sky::json::{self, JsonValue as J};
use sky::model_tool_result::{self as results, PROTOCOL_ERROR};
use sky::stream_turn::ToolCall;

const MAX: usize = 192_000;

fn object(fields: Vec<(&str, J)>) -> J {
    J::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

fn call() -> ToolCall {
    ToolCall {
        index: 0,
        id: "verify_1".into(),
        name: "code_verify".into(),
        arguments: object(vec![]),
    }
}

fn receipt(id: &str, passed: bool, stdout: &str, stderr: &str) -> J {
    let hash = "a".repeat(64);
    object(vec![
        ("contract_digest", J::String(hash.clone())),
        ("operator_sha256", J::String(hash.clone())),
        ("revision", J::String(hash)),
        ("id", J::String(id.into())),
        (
            "capability",
            J::String(sky::checks::LOCAL_CHECK_CAPABILITY.into()),
        ),
        ("passed", J::Bool(passed)),
        ("effective_argv", J::Array(vec![J::String("check".into())])),
        (
            "command",
            object(vec![
                (
                    "exit_code",
                    J::Number(if passed { "0" } else { "1" }.into()),
                ),
                ("timed_out", J::Bool(false)),
                ("wall_seconds", J::Number("0.01".into())),
                ("stdout", J::String(stdout.into())),
                ("stderr", J::String(stderr.into())),
                ("output_truncated", J::Bool(false)),
            ]),
        ),
    ])
}

fn raw(receipts: Vec<J>) -> J {
    object(vec![
        ("id", J::String("verify_1".into())),
        ("ok", J::Bool(true)),
        ("checks", J::Array(receipts)),
        ("revision", J::String("a".repeat(64))),
        (
            "capability",
            J::String(sky::checks::LOCAL_CHECK_CAPABILITY.into()),
        ),
    ])
}

fn project(value: &J, ids: &[&str]) -> J {
    results::project(
        &call(),
        value,
        &ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
        MAX,
    )
    .unwrap()
}

fn check(value: &J, index: usize) -> &J {
    &value.get("checks").unwrap().as_array().unwrap()[index]
}

fn diagnostic(value: &J, index: usize) -> &J {
    check(value, index).get("diagnostic").unwrap()
}

fn set(value: &mut J, key: &str, replacement: J) {
    let J::Object(fields) = value else {
        panic!("object required")
    };
    fields.iter_mut().find(|(k, _)| k == key).unwrap().1 = replacement;
}

fn mutate_check(value: &mut J, f: impl FnOnce(&mut J)) {
    let J::Object(fields) = value else { panic!() };
    let J::Array(checks) = &mut fields.iter_mut().find(|(k, _)| k == "checks").unwrap().1 else {
        panic!()
    };
    f(&mut checks[0]);
}

fn mutate_diag(value: &mut J, f: impl FnOnce(&mut J)) {
    mutate_check(value, |check| {
        let J::Object(fields) = check else { panic!() };
        f(&mut fields
            .iter_mut()
            .find(|(k, _)| k == "diagnostic")
            .unwrap()
            .1);
    });
}

fn history(result: &J) -> J {
    J::Array(vec![
        object(vec![
            ("role", J::String("user".into())),
            ("content", J::String("Run qa.".into())),
        ]),
        object(vec![
            ("role", J::String("assistant".into())),
            ("content", J::Null),
            (
                "tool_calls",
                J::Array(vec![object(vec![
                    ("id", J::String("verify_1".into())),
                    ("type", J::String("function".into())),
                    (
                        "function",
                        object(vec![
                            ("name", J::String("code_verify".into())),
                            ("arguments", J::String("{}".into())),
                        ]),
                    ),
                ])]),
            ),
        ]),
        object(vec![
            ("role", J::String("tool".into())),
            ("tool_call_id", J::String("verify_1".into())),
            ("content", J::String(json::stringify(result))),
        ]),
    ])
}

fn assert_public(value: &J) {
    results::ph_public_result(&call(), value, &["qa".into()], MAX).unwrap();
    results::validate_public_history(&history(value), &["qa".into()], MAX).unwrap();
}

#[test]
fn failed_diagnostics_survive_projection_and_history() {
    let input = raw(vec![receipt(
        "qa",
        false,
        "expected 42, got 7",
        "assertion at line 9",
    )]);
    results::validate(&call(), &input, &["qa".into()], MAX).unwrap();
    let out = project(&input, &["qa"]);
    assert_eq!(
        diagnostic(&out, 0).get("stdout").unwrap().as_str(),
        Some("expected 42, got 7")
    );
    assert_eq!(
        diagnostic(&out, 0).get("stderr").unwrap().as_str(),
        Some("assertion at line 9")
    );
    assert_eq!(
        diagnostic(&out, 0).get("untrusted").unwrap().as_bool(),
        Some(true)
    );
    assert_eq!(
        diagnostic(&out, 0).get("truncated").unwrap().as_bool(),
        Some(false)
    );
    assert_public(&out);
}

#[test]
fn successful_checks_never_project_output() {
    let out = project(
        &raw(vec![receipt(
            "qa",
            true,
            "PRIVATE_SUCCESS_CANARY",
            "PRIVATE_SUCCESS_ERROR",
        )]),
        &["qa"],
    );
    assert!(check(&out, 0).get("diagnostic").is_none());
    assert!(!json::stringify(&out).contains("PRIVATE_SUCCESS"));
    assert_public(&out);
}

#[test]
fn utf8_tails_respect_stream_and_aggregate_limits() {
    let text = format!("{}\nlast assertion", "\u{1f680}".repeat(1000));
    let out = project(
        &raw(vec![
            receipt("qa", false, &text, &text),
            receipt("qb", false, &text, &text),
        ]),
        &["qa", "qb"],
    );
    let mut total = 0;
    for index in 0..2 {
        let d = diagnostic(&out, index);
        for key in ["stdout", "stderr"] {
            let text = d.get(key).unwrap().as_str().unwrap();
            assert!(text.len() <= 2048);
            total += text.len();
        }
        assert_eq!(d.get("truncated").unwrap().as_bool(), Some(true));
    }
    assert!(total <= 4096);
    assert!(
        diagnostic(&out, 0)
            .get("stdout")
            .unwrap()
            .as_str()
            .unwrap()
            .ends_with("last assertion")
    );
    results::ph_public_result(&call(), &out, &["qa".into(), "qb".into()], MAX).unwrap();
    results::validate_public_history(&history(&out), &["qa".into(), "qb".into()], MAX).unwrap();
}

#[test]
fn sensitive_lines_removed_before_suffix_truncation() {
    let secret = format!(
        "Authorization: Bearer {}\nassertion: expected 42",
        "CREDENTIAL_CANARY".repeat(250)
    );
    let out = project(
        &raw(vec![receipt(
            "qa",
            false,
            &secret,
            "File \"/Users/private-user/private/project.py\"\npath=/custom/private/location\nC:\\private\\file\napi_key=CANARY_B\nsk-CANARY_C\nvalue\u{1b}[31mCANARY_D\nordinary failure",
        )]),
        &["qa"],
    );
    let encoded = json::stringify(&out);
    for sensitive in [
        "CREDENTIAL_CANARY",
        "/Users/",
        "/custom/",
        "C:\\",
        "CANARY_B",
        "CANARY_C",
        "CANARY_D",
    ] {
        assert!(!encoded.contains(sensitive), "{sensitive}");
    }
    assert!(encoded.contains("expected 42"));
    assert!(encoded.contains("ordinary failure"));
    assert_eq!(
        diagnostic(&out, 0).get("redacted").unwrap().as_bool(),
        Some(true)
    );
    assert_public(&out);
}

#[test]
fn public_diagnostics_reject_unknown_duplicate_and_malformed_fields() {
    let valid = project(&raw(vec![receipt("qa", false, "failure", "")]), &["qa"]);
    let mutations: Vec<Box<dyn Fn(&mut J)>> = vec![
        Box::new(|d| set(d, "untrusted", J::Bool(false))),
        Box::new(|d| set(d, "truncated", J::String("false".into()))),
        Box::new(|d| set(d, "redacted", J::Null)),
        Box::new(|d| set(d, "stdout", J::String("x".repeat(2049)))),
        Box::new(|d| set(d, "stderr", J::String("path=/private/CANARY".into()))),
        Box::new(|d| {
            set(
                d,
                "stdout",
                J::String("Authorization: Bearer CANARY".into()),
            )
        }),
        Box::new(|d| set(d, "stdout", J::String("text\u{0}CANARY".into()))),
        Box::new(|d| {
            let J::Object(f) = d else { panic!() };
            f.push(("extra".into(), J::Null));
        }),
        Box::new(|d| {
            let J::Object(f) = d else { panic!() };
            f.push(("stdout".into(), J::String("duplicate".into())));
        }),
    ];
    for mutate in mutations {
        let mut out = valid.clone();
        mutate_diag(&mut out, |d| mutate(d));
        assert!(results::ph_public_result(&call(), &out, &["qa".into()], MAX).is_err());
        assert!(results::validate_public_history(&history(&out), &["qa".into()], MAX).is_err());
    }
    let mut out = valid.clone();
    mutate_check(&mut out, |c| {
        let J::Object(f) = c else { panic!() };
        f.push(("diagnostic".into(), object(vec![])));
    });
    assert!(results::ph_public_result(&call(), &out, &["qa".into()], MAX).is_err());
}

#[test]
fn successful_diagnostic_and_invalid_exit_semantics_rejected() {
    let valid = project(&raw(vec![receipt("qa", false, "failure", "")]), &["qa"]);
    let mut out = valid.clone();
    mutate_check(&mut out, |c| set(c, "passed", J::Bool(true)));
    assert_eq!(
        results::ph_public_result(&call(), &out, &["qa".into()], MAX),
        Err(PROTOCOL_ERROR)
    );
    for exit in [
        J::String("1".into()),
        J::Number("1.5".into()),
        J::Number("2147483648".into()),
    ] {
        let mut out = valid.clone();
        mutate_check(&mut out, |c| set(c, "exit_code", exit));
        assert!(results::ph_public_result(&call(), &out, &["qa".into()], MAX).is_err());
    }
    let mut successful = project(&raw(vec![receipt("qa", true, "", "")]), &["qa"]);
    mutate_check(&mut successful, |c| {
        set(c, "exit_code", J::Number("1".into()))
    });
    assert!(results::ph_public_result(&call(), &successful, &["qa".into()], MAX).is_err());
}

#[test]
fn aggregate_limit_and_old_history_compatibility() {
    let out = project(&raw(vec![receipt("qa", false, "failure", "")]), &["qa"]);
    let mut legacy = out.clone();
    mutate_check(&mut legacy, |c| {
        let J::Object(fields) = c else { panic!() };
        fields.retain(|(key, _)| key != "diagnostic");
    });
    assert_public(&legacy);
    let mut too_large = out;
    mutate_diag(&mut too_large, |d| {
        set(d, "stdout", J::String("x".repeat(2048)));
        set(d, "stderr", J::String("y".repeat(2048)));
    });
    let mut second = check(&too_large, 0).clone();
    set(&mut second, "id", J::String("qb".into()));
    let first = check(&too_large, 0).clone();
    set(&mut too_large, "checks", J::Array(vec![first, second]));
    assert_eq!(
        results::ph_public_result(&call(), &too_large, &["qa".into(), "qb".into()], MAX),
        Err(PROTOCOL_ERROR)
    );
}

#[test]
fn native_truncation_and_context_budget_remain_enforced() {
    let mut input = raw(vec![receipt("qa", false, "partial error", "")]);
    mutate_check(&mut input, |c| {
        let J::Object(fields) = c else { panic!() };
        let command = &mut fields
            .iter_mut()
            .find(|(key, _)| key == "command")
            .unwrap()
            .1;
        set(command, "output_truncated", J::Bool(true));
    });
    let out = project(&input, &["qa"]);
    assert_eq!(
        diagnostic(&out, 0).get("truncated").unwrap().as_bool(),
        Some(true)
    );
    assert_public(&out);
    assert!(results::project(&call(), &input, &["qa".into()], 64).is_err());
    assert!(results::validate_public_history(&history(&out), &["qa".into()], 64).is_err());
}

#[test]
fn a_zero_exit_with_a_real_capture_limit_is_an_authentic_failed_check() {
    let ids = ["qa".into()];
    let revision = "a".repeat(64);
    let mut check = receipt("qa", true, "partial output", "");
    let mut command = check.get("command").unwrap().clone();
    set(&mut command, "output_truncated", J::Bool(true));
    set(&mut check, "command", command);
    assert_eq!(
        results::pr_receipts(&J::Array(vec![check.clone()]), &ids, &revision, MAX),
        Err(PROTOCOL_ERROR)
    );
    set(&mut check, "passed", J::Bool(false));
    assert!(results::pr_receipts(&J::Array(vec![check]), &ids, &revision, MAX).is_ok());
}
