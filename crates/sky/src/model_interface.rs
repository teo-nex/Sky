use crate::sealed::{Draft, Policy};

// Presentation only: dispatch still enforces the original sealed grants.
pub(crate) fn duplicate_run(draft: &Draft, policy: &Policy) -> bool {
    if draft.commands.len() != 1 {
        return false;
    }
    let Some(command) = policy
        .commands
        .iter()
        .find(|row| row.id == draft.commands[0])
    else {
        return false;
    };
    policy.checks.iter().any(|check| {
        draft.checks.contains(&check.id)
            && command.argv == check.argv
            && command.cwd == check.cwd
            && command.timeout == check.timeout
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_selected_aliases_are_hidden() {
        let mut draft = crate::sealed::parse_draft(
            r#"{
            "schema_version":2,"task_id":"interface","goal":"Fix x",
            "inputs":["x"],"scope":{"write":["x"]},"checks":["test"],
            "commands":["build"],"context":{"summary":"x"},
            "requirements":[{"text":"Fix x","source":"x","checks":["test"]}],
            "budgets":{"model_calls":20,"tool_calls":64,"seconds":300,"context_chars":128000}
        }"#,
        )
        .unwrap();
        let mut policy = crate::sealed::parse_policy(
            r#"{
            "read":["x"],"write":["x"],
            "checks":[{"id":"test","argv":["python3","test.py"],"cwd":".","timeout":40}],
            "commands":[{"id":"build","argv":["python3","test.py"],"cwd":".","timeout":40}],
            "budgets":{"model_calls":20,"tool_calls":64,"seconds":300,"context_chars":128000}
        }"#,
        )
        .unwrap();
        let original = policy.clone();
        assert!(duplicate_run(&draft, &policy));
        policy.commands[0].argv.push("--other".into());
        assert!(!duplicate_run(&draft, &policy));
        policy = original.clone();
        policy.commands[0].cwd = "src".into();
        assert!(!duplicate_run(&draft, &policy));
        policy = original.clone();
        policy.commands[0].timeout = 39;
        assert!(!duplicate_run(&draft, &policy));
        policy = original.clone();
        policy.checks[0].id = "unselected".into();
        assert!(!duplicate_run(&draft, &policy));
        policy = original;
        draft.commands.push("other".into());
        assert!(!duplicate_run(&draft, &policy));
        draft.commands.clear();
        assert!(!duplicate_run(&draft, &policy));
        draft.commands.push("missing".into());
        assert!(!duplicate_run(&draft, &policy));
    }
}
