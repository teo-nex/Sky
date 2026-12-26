// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;

pub(super) fn cancellable_preflight<T>(
    run: &Path,
    external: Option<&Path>,
    deadline: Instant,
    probe: impl FnOnce(&std::sync::atomic::AtomicBool) -> Result<T, String>,
) -> Result<T, String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let marker = run.join("cancel");
    let requested = || marker.exists() || external.is_some_and(Path::exists);
    if requested() {
        return Err("CANCELLED".into());
    }
    if Instant::now() >= deadline {
        return Err("DEADLINE_EXCEEDED".into());
    }
    let cancel = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        let (finished, wait) = channel::<()>();
        let flag = &cancel;
        scope.spawn(move || {
            while matches!(
                wait.recv_timeout(Duration::from_millis(25)),
                Err(RecvTimeoutError::Timeout)
            ) {
                if requested() {
                    flag.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let result = probe(&cancel);
        drop(finished);
        result
    });
    if cancel.load(Ordering::Acquire) || requested() {
        Err("CANCELLED".into())
    } else if Instant::now() >= deadline {
        Err("DEADLINE_EXCEEDED".into())
    } else {
        result
    }
}

pub(super) fn missing_tool_hint(executable: Option<&str>) -> String {
    let toolchain = match executable {
        Some("node" | "nodejs" | "npm" | "npx") => {
            Some("Node.js (including the requested executable)")
        }
        Some("cargo" | "rustc") => Some("Rust toolchain"),
        Some("go") => Some("Go toolchain"),
        Some("python" | "python3") => Some("Python"),
        _ => None,
    };
    match toolchain {
        Some(toolchain) => format!(
            "Provision the {toolchain} in the check environment, then rerun the original checks unchanged. For Docker/Podman, verify-image with --check only validates the image; it never installs tools."
        ),
        None => "Put prose acceptance criteria in task. Each checks item must start with an executable available in the check environment. If the command is correct, configure an image containing that tool.".into(),
    }
}

impl Run<'_> {
    pub(super) fn preflight(&self, docs: &contract::Documents) -> Result<Option<Outcome>, String> {
        let Self {
            run,
            trace,
            public,
            cancel_path,
            ..
        } = self;
        let Plan {
            base,
            config,
            oci_profile,
            check_image,
            ..
        } = &self.plan;
        let engine = self.plan.engine;
        let (started, check_backend, run_deadline) =
            (self.started, self.check_backend, self.deadline());
        if matches!(
            engine,
            Engine::Podman | Engine::Docker | Engine::NativeMacos
        ) && docs
            .policy
            .checks
            .iter()
            .any(|row| !sky::builtin_check::supported(&row.argv))
        {
            let paths = sky::command::CommandPaths {
                workspace: public.clone(),
                scratch: run.clone(),
                extra_read: Vec::new(),
            };
            let observed = Instant::now();
            let preflight =
                cancellable_preflight(run, cancel_path.as_deref(), run_deadline, |cancel| {
                    if engine == Engine::NativeMacos {
                        return config::check_isolation(
                            base,
                            "native_macos",
                            oci_profile,
                            cancel,
                            sky::model_client::Deadline::At(run_deadline),
                        )
                        .map(|()| None);
                    }
                    sky::container_engine::missing_check_executable(
                        &docs.policy.checks,
                        &paths,
                        cancel,
                        sky::model_client::Deadline::At(run_deadline),
                        oci_profile,
                    )
                });
            phase_done(
                trace,
                "check_preflight",
                observed,
                matches!(preflight, Ok(None)),
            );
            let failure = match preflight {
                Ok(None) => None,
                Ok(Some(row)) => {
                    let code = sky::checks::CHECK_EXECUTABLE_MISSING;
                    let mut result = terminal_failure_result(
                        run,
                        config,
                        check_backend,
                        check_image.as_deref(),
                        started,
                        code,
                    );
                    util::set_field(&mut result, "check_id", s(&row.id));
                    util::set_field(&mut result, "executable", s(&row.argv[0]));
                    util::set_field(
                        &mut result,
                        "next_step",
                        s(missing_tool_hint(row.argv.first().map(String::as_str))),
                    );
                    run_event(
                        trace,
                        "check_executable_missing",
                        vec![
                            ("check_id", s(&row.id)),
                            ("executable", s(&row.argv[0])),
                            ("stage", s("preflight")),
                        ],
                    );
                    Some((result, 1))
                }
                Err(reason) => {
                    let (code, status, exit) = match reason.as_str() {
                        "CANCELLED" => ("CANCELLED", "CANCELLED", 2),
                        "DEADLINE_EXCEEDED" | "BUDGET_EXHAUSTED" => {
                            ("DEADLINE_EXCEEDED", "TIMEOUT", 2)
                        }
                        "CHECK_TIMEOUT" => ("CHECK_TIMEOUT", "TIMEOUT", 1),
                        _ => ("CHECK_BACKEND_FAILED", "FAILED", 1),
                    };
                    let mut result = terminal_failure_result(
                        run,
                        config,
                        check_backend,
                        check_image.as_deref(),
                        started,
                        code,
                    );
                    util::set_field(&mut result, "status", s(status));
                    if code == "CHECK_BACKEND_FAILED" {
                        util::set_field(&mut result, "error", s(reason));
                        util::set_field(
                            &mut result,
                            "next_step",
                            s(if engine == Engine::NativeMacos {
                                "Run sky-rs doctor from the MCP launch environment. Start Sky outside a nested macOS sandbox or use an isolated container engine."
                            } else {
                                "Run sky-rs doctor and verify the configured OCI engine and image."
                            }),
                        );
                    }
                    Some((result, exit))
                }
            };
            if let Some((mut result, exit)) = failure {
                util::set_field(&mut result, "usage", before_worker_usage());
                if config.provider_name == "antigravity" {
                    util::set_field(
                        &mut result,
                        "external_agent",
                        crate::antigravity::Report::default().json(),
                    );
                }
                record_cancel_source(&mut result, cancel_path.as_deref());
                persist_terminal_failure(run, trace, &result)?;
                return Ok(Some((result, exit)));
            }
        }

        Ok(None)
    }
}

#[cfg(test)]
mod missing_tool_hint_tests {
    use super::missing_tool_hint;

    #[test]
    fn known_toolchains_have_actionable_guidance() {
        for (executable, toolchain) in [
            ("node", "Node.js"),
            ("nodejs", "Node.js"),
            ("npm", "Node.js"),
            ("npx", "Node.js"),
            ("cargo", "Rust toolchain"),
            ("rustc", "Rust toolchain"),
            ("go", "Go toolchain"),
            ("python", "Python"),
            ("python3", "Python"),
        ] {
            let hint = missing_tool_hint(Some(executable));
            assert!(hint.contains(toolchain));
            assert!(hint.contains("original checks unchanged"));
            assert!(hint.contains("verify-image with --check only validates the image"));
            assert!(hint.contains("never installs tools"));
        }
    }

    #[test]
    fn unknown_or_missing_executable_uses_generic_hint() {
        let generic = missing_tool_hint(None);
        assert_eq!(
            missing_tool_hint(Some("untrusted arbitrary input")),
            generic
        );
        assert!(generic.contains("prose acceptance criteria"));
        assert!(!generic.contains("untrusted arbitrary input"));
    }
}
