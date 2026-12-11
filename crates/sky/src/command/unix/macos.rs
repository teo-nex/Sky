// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{
    COMMAND_FAILED, COUNTER, ChildExit, Command, CommandPaths, CommandReceipt, DisposableCheckTree,
    Duration, Instant, MAX_TOTAL_OUTPUT_BYTES, MAX_UNICODE_CHARS, OUTPUT_LIMIT, Ordering, Path,
    PolicyRow, ProcessGroupGuard, Stdio, check_execution, copy_check_tree,
    create_exclusive_output_file, fchdir, fs, probe_sandbox_backend, read_bounded_output,
    remove_exclusive_output_file, stop_watched_child, truncate_unicode_lossy,
};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
pub(in crate::command) fn execute_until_macos_native(
    row: &PolicyRow,
    paths: &CommandPaths,
    cancel: &std::sync::atomic::AtomicBool,
    deadline: crate::model_client::Deadline,
) -> Result<CommandReceipt, String> {
    check_execution(cancel, deadline)?;
    let mut plan = crate::command_spec::prepare(row, paths)?;

    if plan.profile.matches("(allow process-fork)").count() != 1 {
        return Err(crate::command_spec::INVALID_COMMAND.to_string());
    }
    plan.profile = plan
        .profile
        .replacen("(allow process-fork)", "(deny process-fork)", 1);

    // Roots verified before probe
    plan.verify_roots()?;

    // Sandbox backend availability probe BEFORE TARGET
    probe_sandbox_backend(&plan, cancel, deadline)?;
    check_execution(cancel, deadline)?;

    // Roots verified after probe and before real spawn
    plan.verify_roots()?;

    use std::os::unix::fs::DirBuilderExt;
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let copy_path = plan
        .scratch
        .join(format!(".check-{}-{sequence}", std::process::id()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&copy_path)
        .map_err(|_| COMMAND_FAILED)?;
    let copy = DisposableCheckTree(copy_path);
    let (mut bytes, mut entries) = (0, 0);
    copy_check_tree(
        &plan.workspace_root,
        Path::new(""),
        &copy.0,
        &mut bytes,
        &mut entries,
        cancel,
        deadline,
    )?;
    let cwd = crate::native_fs::Root::open(
        &copy
            .0
            .join(&row.cwd)
            .canonicalize()
            .map_err(|_| COMMAND_FAILED)?,
    )?;

    // Create exclusive scratch output files
    let (stdout_path, mut stdout_file) = create_exclusive_output_file(&plan.scratch, "stdout")?;
    let (stderr_path, mut stderr_file) = match create_exclusive_output_file(&plan.scratch, "stderr")
    {
        Ok(pair) => pair,
        Err(e) => {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            return Err(e);
        }
    };

    let stdout_write_handle = match stdout_file.try_clone() {
        Ok(h) => h,
        Err(e) => {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(format!("{}: {}", COMMAND_FAILED, e));
        }
    };

    let stderr_write_handle = match stderr_file.try_clone() {
        Ok(h) => h,
        Err(e) => {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(format!("{}: {}", COMMAND_FAILED, e));
        }
    };

    // Spawn target command
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.arg("-p")
        .arg(&plan.profile)
        .arg(&plan.executable)
        .args(&plan.arguments);
    cmd.env_clear();
    for (k, v) in &plan.environment {
        cmd.env(
            k,
            if k == "PYTHONPATH" {
                copy.0.as_os_str()
            } else {
                v.as_ref()
            },
        );
    }
    cmd.env("SKY_SEALED_WORKSPACE", &paths.workspace);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::from(stdout_write_handle));
    cmd.stderr(Stdio::from(stderr_write_handle));
    cmd.process_group(0);

    // Output is bounded by the capture files' combined-size monitoring
    // below, never by a process-wide file-size limit: legitimate check
    // artifacts (cargo build outputs, dependency archives) may exceed the
    // output cap, exactly like the Python runtime, which never applies
    // RLIMIT_FSIZE and bounds only captured output and snapshot sizes.
    let cwd_fd = cwd.fd.as_raw_fd();
    unsafe {
        cmd.pre_exec(move || {
            if fchdir(cwd_fd) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    // Roots verified before spawn
    if let Err(e) = plan
        .verify_roots()
        .and_then(|_| cwd.verify_visible_root())
        .and_then(|_| check_execution(cancel, deadline))
    {
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
        return Err(e);
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(format!("{}: {}", COMMAND_FAILED, e));
        }
    };

    let mut waiter = ChildExit::start(child);
    let mut guard = ProcessGroupGuard::new(waiter.id());
    let start_time = Instant::now();
    let timeout_duration = Duration::from_secs(plan.timeout);

    let mut timed_out = false;
    let mut interrupted = None;
    let mut exit_status = None;

    while start_time.elapsed() < timeout_duration {
        if let Err(error) = check_execution(cancel, deadline) {
            interrupted = Some(error);
            break;
        }
        // Match the Python bootstrap: stop check descendants even
        // when the group leader exited normally, before releasing its PID.
        match waiter.wait_within(Duration::ZERO, || guard.kill_group()) {
            Ok(Some(status)) => {
                exit_status = Some(status);
                break;
            }
            Ok(None) => {
                // Periodic poll under deadline: verify output metadata
                use std::os::unix::fs::MetadataExt;
                let meta_out = match stdout_file.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = stop_watched_child(&mut guard, &mut waiter);
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stdout_path,
                            &stdout_file,
                        );
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stderr_path,
                            &stderr_file,
                        );
                        return Err(format!("{}: {}", COMMAND_FAILED, e));
                    }
                };
                let meta_err = match stderr_file.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = stop_watched_child(&mut guard, &mut waiter);
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stdout_path,
                            &stdout_file,
                        );
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stderr_path,
                            &stderr_file,
                        );
                        return Err(format!("{}: {}", COMMAND_FAILED, e));
                    }
                };
                if !meta_out.file_type().is_file()
                    || meta_out.nlink() != 1
                    || !meta_err.file_type().is_file()
                    || meta_err.nlink() != 1
                {
                    let _ = stop_watched_child(&mut guard, &mut waiter);
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stdout_path,
                        &stdout_file,
                    );
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stderr_path,
                        &stderr_file,
                    );
                    return Err(format!("{}: invalid output metadata", COMMAND_FAILED));
                }
                let total_bytes = match meta_out.len().checked_add(meta_err.len()) {
                    Some(sum) => sum,
                    None => {
                        let _ = stop_watched_child(&mut guard, &mut waiter);
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stdout_path,
                            &stdout_file,
                        );
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stderr_path,
                            &stderr_file,
                        );
                        return Err(OUTPUT_LIMIT.to_string());
                    }
                };
                if total_bytes > MAX_TOTAL_OUTPUT_BYTES {
                    let _ = stop_watched_child(&mut guard, &mut waiter);
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stdout_path,
                        &stdout_file,
                    );
                    let _ = remove_exclusive_output_file(
                        &plan.scratch_root,
                        &stderr_path,
                        &stderr_file,
                    );
                    return Err(OUTPUT_LIMIT.to_string());
                }
                // Exit-aware wait replacing the 20 ms poll sleep: same
                // monitoring cadence, immediate wake on child exit.
                match waiter.wait_within(Duration::from_millis(20), || guard.kill_group()) {
                    Ok(Some(status)) => {
                        exit_status = Some(status);
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = stop_watched_child(&mut guard, &mut waiter);
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stdout_path,
                            &stdout_file,
                        );
                        let _ = remove_exclusive_output_file(
                            &plan.scratch_root,
                            &stderr_path,
                            &stderr_file,
                        );
                        return Err(format!("{}: {}", COMMAND_FAILED, e));
                    }
                }
            }
            Err(e) => {
                let _ = stop_watched_child(&mut guard, &mut waiter);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(format!("{}: {}", COMMAND_FAILED, e));
            }
        }
    }

    if exit_status.is_none() {
        // Timeout row timeout -> kill only -OWN childpid SIGKILL 9, wait/reap
        timed_out = interrupted.is_none();
        match stop_watched_child(&mut guard, &mut waiter) {
            Ok(s) => exit_status = Some(s),
            Err(e) => {
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(format!("{}: {}", COMMAND_FAILED, e));
            }
        }
    }

    let wall_seconds = start_time.elapsed().as_secs_f64();

    // Verify Plan roots at end
    if let Err(e) = plan.verify_roots() {
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
        return Err(e);
    }

    // Verify output metadata: ordinary, nlink 1, combined <= 16MiB
    use std::os::unix::fs::MetadataExt;
    let meta_out = match stdout_file.metadata() {
        Ok(m) => m,
        Err(e) => {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(format!("{}: {}", COMMAND_FAILED, e));
        }
    };
    let meta_err = match stderr_file.metadata() {
        Ok(m) => m,
        Err(e) => {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(format!("{}: {}", COMMAND_FAILED, e));
        }
    };

    if !meta_out.file_type().is_file()
        || meta_out.nlink() != 1
        || !meta_err.file_type().is_file()
        || meta_err.nlink() != 1
    {
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
        return Err(format!("{}: invalid output metadata", COMMAND_FAILED));
    }

    if meta_out.len() + meta_err.len() > MAX_TOTAL_OUTPUT_BYTES {
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
        let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
        return Err(OUTPUT_LIMIT.to_string());
    }

    // Read bounded bytes
    let (raw_stdout, trunc_out_bytes) =
        match read_bounded_output(&mut stdout_file, MAX_TOTAL_OUTPUT_BYTES as usize) {
            Ok(res) => res,
            Err(e) => {
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
                let _ =
                    remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
                return Err(e);
            }
        };

    let remaining_limit = (MAX_TOTAL_OUTPUT_BYTES as usize).saturating_sub(raw_stdout.len());
    let (raw_stderr, trunc_err_bytes) = match read_bounded_output(&mut stderr_file, remaining_limit)
    {
        Ok(res) => res,
        Err(e) => {
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
            let _ = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
            return Err(e);
        }
    };

    // Cleanup output files after child group stopped, root identity checks; failclosed static error
    let rm_out = remove_exclusive_output_file(&plan.scratch_root, &stdout_path, &stdout_file);
    let rm_err = remove_exclusive_output_file(&plan.scratch_root, &stderr_path, &stderr_file);
    if let Err(e) = rm_out {
        let _ = rm_err;
        return Err(e);
    }
    if let Err(e) = rm_err {
        return Err(e);
    }

    if let Some(error) = interrupted {
        return Err(error);
    }
    check_execution(cancel, deadline)?;

    let (stdout_str, _) = truncate_unicode_lossy(&raw_stdout, MAX_UNICODE_CHARS);
    let (stderr_str, _) = truncate_unicode_lossy(&raw_stderr, MAX_UNICODE_CHARS);

    let output_truncated = trunc_out_bytes || trunc_err_bytes;

    let exit_code = exit_status.and_then(|s| s.code());

    Ok(CommandReceipt {
        exit_code,
        timed_out,
        wall_seconds,
        stdout: stdout_str,
        stderr: stderr_str,
        output_truncated,
    })
}
