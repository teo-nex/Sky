use crate::json::JsonValue as J;

pub(crate) fn verify_arguments(args: &J) -> Result<bool, &'static str> {
    let fields = args.as_object().ok_or("INVALID_ARGUMENTS")?;
    if fields.len() > 2 {
        return Err("INVALID_ARGUMENTS");
    }
    let mut complete = None;
    let mut reason_seen = false;
    for (key, value) in fields {
        match key.as_str() {
            "reason" if !reason_seen => {
                reason_seen = true;
                let text = value.as_str().ok_or("INVALID_ARGUMENTS")?;
                if text.len() > 2048 || text.chars().count() > 512 {
                    return Err("INVALID_ARGUMENTS");
                }
            }
            "complete" if complete.is_none() => {
                complete = Some(match value {
                    J::Bool(value) => *value,
                    _ => return Err("INVALID_ARGUMENTS"),
                });
            }
            _ => return Err("INVALID_ARGUMENTS"),
        }
    }
    Ok(complete.unwrap_or(false))
}

// Only the model's last explicit verification may complete the loop. A normal
// successful check never does. Runtime result validation precedes this test.
pub(crate) fn verified(turn: &crate::one_turn::Outcome, selected: &[String]) -> bool {
    if turn.error.is_some()
        || turn.tool_calls.len() != turn.tool_results.len()
        || selected.is_empty()
    {
        return false;
    }
    if !turn
        .tool_results
        .iter()
        .all(|result| result.get("ok") == Some(&J::Bool(true)))
    {
        return false;
    }
    let (Some(call), Some(result)) = (turn.tool_calls.last(), turn.tool_results.last()) else {
        return false;
    };
    if call.name != "code_verify"
        || verify_arguments(&call.arguments) != Ok(true)
        || result.get("id").and_then(J::as_str) != Some(call.id.as_str())
    {
        return false;
    }
    let Some(checks) = result.get("checks").and_then(J::as_array) else {
        return false;
    };
    checks.len() == selected.len()
        && checks.iter().zip(selected).all(|(check, id)| {
            check.get("id").and_then(J::as_str) == Some(id.as_str())
                && check.get("passed") == Some(&J::Bool(true))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{json, one_turn::Outcome, stream_turn::ToolCall};

    #[test]
    fn completion_arguments_are_strict_and_backwards_compatible() {
        for (text, expected) in [
            ("{}", false),
            (r#"{"reason":"test"}"#, false),
            (r#"{"complete":false}"#, false),
            (r#"{"complete":true,"reason":"done"}"#, true),
        ] {
            assert_eq!(verify_arguments(&json::parse(text).unwrap()), Ok(expected));
        }
        for text in [
            r#"{"complete":1}"#,
            r#"{"complete":"true"}"#,
            r#"{"id":"test"}"#,
            r#"{"complete":true,"all":true}"#,
            r#"{"reason":null}"#,
        ] {
            assert!(verify_arguments(&json::parse(text).unwrap()).is_err());
        }
        let duplicate = J::Object(vec![
            ("complete".into(), J::Bool(true)),
            ("complete".into(), J::Bool(true)),
        ]);
        assert!(verify_arguments(&duplicate).is_err());
    }

    fn fixture() -> Outcome {
        Outcome {
            rejected_tool_turn: None,
            reasoning_content: None,
            content: None,
            finish_reason: Some("tool_calls".into()),
            usage: None,
            error: None,
            tool_calls: vec![ToolCall {
                index: 0,
                id: "v".into(),
                name: "code_verify".into(),
                arguments: json::parse(r#"{"complete":true}"#).unwrap(),
            }],
            tool_results: vec![
                json::parse(r#"{"id":"v","ok":true,"checks":[{"id":"test","passed":true}]}"#)
                    .unwrap(),
            ],
        }
    }

    #[test]
    fn only_explicit_last_success_of_all_selected_checks_completes() {
        let selected = vec!["test".into()];
        assert!(verified(&fixture(), &selected));
        assert!(!verified(&fixture(), &[]));
        assert!(!verified(&fixture(), &["test".into(), "other".into()]));
        assert!(!verified(&fixture(), &["policy_only".into()]));
        let mut turn = fixture();
        turn.tool_calls[0].arguments = json::parse("{}").unwrap();
        assert!(!verified(&turn, &selected));
        let mut turn = fixture();
        turn.tool_results[0] =
            json::parse(r#"{"id":"v","ok":true,"checks":[{"id":"test","passed":false}]}"#).unwrap();
        assert!(!verified(&turn, &selected));
        let mut turn = fixture();
        turn.tool_results[0] =
            json::parse(r#"{"id":"v","ok":false,"code":"CANCELLED","message":"x"}"#).unwrap();
        assert!(!verified(&turn, &selected));
        let mut turn = fixture();
        turn.tool_calls[0].name = "code_write".into();
        assert!(!verified(&turn, &selected));
        let mut turn = fixture();
        turn.error = Some("PROTOCOL_ERROR".into());
        assert!(!verified(&turn, &selected));
        let mut turn = fixture();
        turn.tool_calls.push(ToolCall {
            index: 1,
            id: "w".into(),
            name: "code_write".into(),
            arguments: json::parse("{}").unwrap(),
        });
        turn.tool_results
            .push(json::parse(r#"{"id":"w","ok":true}"#).unwrap());
        assert!(!verified(&turn, &selected));
    }
}
