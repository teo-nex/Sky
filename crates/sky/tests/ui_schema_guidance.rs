// Sky by NEXCORE; Created by Teo; SPDX-License-Identifier: MPL-2.0
use sky::one_turn::tool_schema_with_ui;

#[test]
fn ui_schema_separates_current_reference_from_expected_destination() {
    let schema = tool_schema_with_ui(true, true);
    let tools = schema.as_array().unwrap();
    for name in ["code_browser", "code_computer"] {
        let function = tools
            .iter()
            .filter_map(|tool| tool.get("function"))
            .find(|function| function.get("name").and_then(|v| v.as_str()) == Some(name))
            .unwrap();
        let description = function.get("description").unwrap().as_str().unwrap();
        assert!(description.contains("revision and ref from the fresh observed snapshot"));
        assert!(description.contains("expected destination AFTER the action"));
        assert!(description.contains("approved target URL stated in the task"));
        assert!(!description.contains("destination matching fresh observed snapshot"));
        let parameters = function.get("parameters").unwrap();
        assert_eq!(
            parameters
                .get("required")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert!(
            parameters
                .get("properties")
                .unwrap()
                .get("destination")
                .is_some()
        );
    }
    let disabled = tool_schema_with_ui(false, false);
    assert!(!disabled.as_array().unwrap().iter().any(|tool| {
        matches!(
            tool.get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str()),
            Some("code_browser") | Some("code_computer")
        )
    }));
}
