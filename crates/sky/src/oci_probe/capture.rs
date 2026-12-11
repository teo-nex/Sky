// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{
    Capture, CaptureStatus, GateCapture, PipeState, ReadEvent, pending_capture, set_nonblocking,
};

const PROBE_LIMIT: std::time::Duration = std::time::Duration::from_secs(55);
const TASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(3600);

pub(crate) fn collect_child(
    child: std::process::Child,
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Capture {
    collect_child_with_max_timeout(child, timeout, cancel, PROBE_LIMIT)
}

/// Extended-budget entry point; same mechanics with the 3600s cap.
pub(crate) fn collect_child_with_budget(
    child: std::process::Child,
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Capture {
    collect_child_with_max_timeout(child, timeout, cancel, TASK_LIMIT)
}

/// Shared child collector behind both entry points.
///
/// `max_timeout` is the largest accepted timeout for the caller's budget class;
/// a zero or oversized timeout falls back to `pending_capture` exactly as before.
fn collect_child_with_max_timeout(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
    max_timeout: std::time::Duration,
) -> Capture {
    let start = std::time::Instant::now();

    if timeout.is_zero() || timeout > max_timeout {
        return pending_capture(child, start);
    }
    if child.stdin.is_some() || child.stdout.is_none() || child.stderr.is_none() {
        return pending_capture(child, start);
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        return pending_capture(child, start);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        let stdout_fd = match child.stdout.as_ref() {
            Some(out) => out.as_raw_fd(),
            None => return pending_capture(child, start),
        };
        let stderr_fd = match child.stderr.as_ref() {
            Some(err) => err.as_raw_fd(),
            None => return pending_capture(child, start),
        };

        if set_nonblocking(stdout_fd).is_err() || set_nonblocking(stderr_fd).is_err() {
            return pending_capture(child, start);
        }

        let stdout_handle = match child.stdout.take() {
            Some(h) => h,
            None => return pending_capture(child, start),
        };
        let stderr_handle = match child.stderr.take() {
            Some(h) => h,
            None => return pending_capture(child, start),
        };

        let mut stdout_pipe = PipeState::new(stdout_handle);
        let mut stderr_pipe = PipeState::new(stderr_handle);

        let normal_deadline = start + timeout;
        let mut held_child: Option<std::process::Child> = Some(child);
        let mut child_reaped = false;
        let mut exit_code: Option<i32> = None;
        let mut signals_before_reap: u32 = 0;
        let mut first_cause: Option<CaptureStatus> = None;
        let mut cleanup_deadline: Option<std::time::Instant> = None;
        let mut uncertain_ownership = false;

        let mut poll_exit = |hc: &mut Option<std::process::Child>,
                             cr: &mut bool,
                             ec: &mut Option<i32>,
                             uo: &mut bool,
                             cd: &mut Option<std::time::Instant>| {
            if *uo || *cr {
                return;
            }
            if let Some(c) = hc.as_mut() {
                match c.try_wait() {
                    Ok(Some(status)) => {
                        *cr = true;
                        *ec = status.code();
                        *hc = None;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        *uo = true;
                        if cd.is_none() {
                            *cd = Some(
                                std::time::Instant::now() + std::time::Duration::from_millis(250),
                            );
                        }
                    }
                }
            }
        };

        let mut kill_if_needed = |hc: &mut Option<std::process::Child>,
                                  cr: &mut bool,
                                  ec: &mut Option<i32>,
                                  uo: &mut bool,
                                  cd: &mut Option<std::time::Instant>,
                                  sbr: &mut u32| {
            if *uo || *cr || *sbr >= 1 {
                return;
            }
            if let Some(c) = hc.as_mut() {
                match c.try_wait() {
                    Ok(Some(status)) => {
                        *cr = true;
                        *ec = status.code();
                        *hc = None;
                    }
                    Ok(None) => {
                        *sbr += 1;
                        let _ = c.kill();
                    }
                    Err(_) => {
                        *uo = true;
                        if cd.is_none() {
                            *cd = Some(
                                std::time::Instant::now() + std::time::Duration::from_millis(250),
                            );
                        }
                    }
                }
            }
        };

        loop {
            let now = std::time::Instant::now();

            if cleanup_deadline.is_none() {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    if first_cause.is_none() {
                        first_cause = Some(CaptureStatus::Cancelled);
                    }
                } else if now >= normal_deadline {
                    if first_cause.is_none() {
                        first_cause = Some(CaptureStatus::TimedOut);
                    }
                }
            }

            if first_cause.is_some() && cleanup_deadline.is_none() {
                cleanup_deadline = Some(now + std::time::Duration::from_millis(250));
                kill_if_needed(
                    &mut held_child,
                    &mut child_reaped,
                    &mut exit_code,
                    &mut uncertain_ownership,
                    &mut cleanup_deadline,
                    &mut signals_before_reap,
                );
            }

            if let Some(dl) = cleanup_deadline {
                if (child_reaped && stdout_pipe.eof && stderr_pipe.eof) || (now >= dl) {
                    break;
                }
            } else if child_reaped && stdout_pipe.eof && stderr_pipe.eof {
                break;
            }

            poll_exit(
                &mut held_child,
                &mut child_reaped,
                &mut exit_code,
                &mut uncertain_ownership,
                &mut cleanup_deadline,
            );

            let mut had_progress = false;

            if !stdout_pipe.eof {
                match stdout_pipe.poll_read() {
                    ReadEvent::Data => {
                        had_progress = true;
                    }
                    ReadEvent::Eof => {
                        had_progress = true;
                    }
                    ReadEvent::Overflow => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::OutputLimit);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline = Some(
                                std::time::Instant::now() + std::time::Duration::from_millis(250),
                            );
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::IoError => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::IoError);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline = Some(
                                std::time::Instant::now() + std::time::Duration::from_millis(250),
                            );
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::Idle | ReadEvent::Interrupted => {}
                }
            }

            if !stderr_pipe.eof {
                match stderr_pipe.poll_read() {
                    ReadEvent::Data => {
                        had_progress = true;
                    }
                    ReadEvent::Eof => {
                        had_progress = true;
                    }
                    ReadEvent::Overflow => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::OutputLimit);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline = Some(
                                std::time::Instant::now() + std::time::Duration::from_millis(250),
                            );
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::IoError => {
                        had_progress = true;
                        if first_cause.is_none() {
                            first_cause = Some(CaptureStatus::IoError);
                        }
                        if cleanup_deadline.is_none() {
                            cleanup_deadline = Some(
                                std::time::Instant::now() + std::time::Duration::from_millis(250),
                            );
                        }
                        kill_if_needed(
                            &mut held_child,
                            &mut child_reaped,
                            &mut exit_code,
                            &mut uncertain_ownership,
                            &mut cleanup_deadline,
                            &mut signals_before_reap,
                        );
                    }
                    ReadEvent::Idle | ReadEvent::Interrupted => {}
                }
            }

            if let Some(dl) = cleanup_deadline {
                if (child_reaped && stdout_pipe.eof && stderr_pipe.eof)
                    || (std::time::Instant::now() >= dl)
                {
                    break;
                }
            } else if child_reaped && stdout_pipe.eof && stderr_pipe.eof {
                break;
            }

            if !had_progress {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        let stdout_closed = stdout_pipe.close();
        let stderr_closed = stderr_pipe.close();
        let pipes_closed = stdout_closed && stderr_closed;

        let status = if uncertain_ownership || !child_reaped {
            CaptureStatus::Uncertain
        } else if let Some(cause) = first_cause {
            cause
        } else if stdout_pipe.eof && stderr_pipe.eof {
            CaptureStatus::Completed
        } else {
            CaptureStatus::Uncertain
        };

        let output_complete = status == CaptureStatus::Completed
            && child_reaped
            && stdout_pipe.eof
            && stderr_pipe.eof
            && first_cause.is_none();

        Capture {
            status,
            stdout: stdout_pipe.buf,
            stderr: stderr_pipe.buf,
            exit_code,
            child_reaped,
            pipes_closed,
            output_complete,
            signals_before_reap,
            signals_after_reap: 0,
            wall_seconds: start.elapsed().as_secs_f64(),
            unreaped_child: held_child,
            scope_cleanup_verified: false,
        }
    }
}
/// Native owned stdin-gate mechanics for gated child execution.
///
/// LIMITATION AND CALLER DUTY:
/// `before_release` is a TRUSTED, independently reviewed, bounded, non-panicking
/// native host barrier callback. This function cannot forcibly time-bound arbitrary
/// Rust callbacks or interrupt them if they block indefinitely. The caller holds
/// strict responsibility to ensure `before_release` completes within bounded time
/// and does not panic or leak execution control.
/// Ordinary-budget gated entry point; 55s cap.
pub(crate) fn collect_gated_child<F>(
    child: std::process::Child,
    timeout: std::time::Duration,
    nonce: &str,
    cancel: &std::sync::atomic::AtomicBool,
    before_release: F,
) -> GateCapture
where
    F: FnOnce() -> Result<(), &'static str>,
{
    collect_gated_child_with_max_timeout(child, timeout, nonce, cancel, before_release, PROBE_LIMIT)
}

/// Extended-budget gated entry point; 3600s cap.
pub(crate) fn collect_gated_child_with_budget<F>(
    child: std::process::Child,
    timeout: std::time::Duration,
    nonce: &str,
    cancel: &std::sync::atomic::AtomicBool,
    before_release: F,
) -> GateCapture
where
    F: FnOnce() -> Result<(), &'static str>,
{
    collect_gated_child_with_max_timeout(child, timeout, nonce, cancel, before_release, TASK_LIMIT)
}

/// Shared gate mechanics behind both gated entry points.
///
/// `max_timeout` bounds the accepted timeout for the caller's budget class and
/// also caps the timeout delegated to the shared collector.
fn collect_gated_child_with_max_timeout<F>(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    nonce: &str,
    cancel: &std::sync::atomic::AtomicBool,
    before_release: F,
    max_timeout: std::time::Duration,
) -> GateCapture
where
    F: FnOnce() -> Result<(), &'static str>,
{
    let gate_start = std::time::Instant::now();
    let mut barrier_calls: u8 = 0;
    let mut gate_write_attempts: u8 = 0;
    let mut gate_released = false;

    macro_rules! gate_return_uncertain {
        ($c:expr) => {
            return GateCapture {
                capture: pending_capture($c, gate_start),
                barrier_calls,
                gate_write_attempts,
                gate_released,
            }
        };
    }

    macro_rules! gate_settle_refusal {
        ($mut_child:expr, $refusal_cause:expr) => {{
            let _ = $mut_child.stdin.take();
            if $mut_child.stdout.is_some() && $mut_child.stderr.is_some() {
                let local_cancel = std::sync::atomic::AtomicBool::new(true);
                let cleanup_timeout = std::time::Duration::from_millis(250);
                let mut settled = collect_child_with_max_timeout(
                    $mut_child,
                    cleanup_timeout,
                    &local_cancel,
                    max_timeout,
                );
                settled.wall_seconds = gate_start.elapsed().as_secs_f64();
                if settled.status != CaptureStatus::Uncertain && settled.unreaped_child.is_none() {
                    settled.status = $refusal_cause;
                }
                return GateCapture {
                    capture: settled,
                    barrier_calls,
                    gate_write_attempts,
                    gate_released,
                };
            } else {
                gate_return_uncertain!($mut_child);
            }
        }};
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = child.stdin.take();
        gate_return_uncertain!(child);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let min_bound = std::time::Duration::ZERO;
        if timeout <= min_bound || timeout > max_timeout {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if nonce.len() != 32 {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        let nonce_bytes = nonce.as_bytes();
        let mut token_buf = [0u8; 33];
        let mut idx = 0;
        while idx < 32 {
            let b = nonce_bytes[idx];
            if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            token_buf[idx] = b;
            idx += 1;
        }
        token_buf[32] = b'\n';

        if child.stdin.is_none() || child.stdout.is_none() || child.stderr.is_none() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            gate_settle_refusal!(child, CaptureStatus::Cancelled);
        }

        match child.try_wait() {
            Err(_) => {
                let _ = child.stdin.take();
                gate_return_uncertain!(child);
            }
            Ok(Some(_)) => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            Ok(None) => {}
        }

        let stdin_pipe = match child.stdin.as_mut() {
            Some(s) => s,
            None => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
        };

        let fd = {
            use std::os::fd::AsRawFd;
            stdin_pipe.as_raw_fd()
        };

        if set_nonblocking(fd).is_err() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if gate_start.elapsed() >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        barrier_calls = 1;
        let barrier_res = before_release();
        if barrier_res.is_err() {
            gate_settle_refusal!(child, CaptureStatus::IoError);
        }

        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            gate_settle_refusal!(child, CaptureStatus::Cancelled);
        }

        if gate_start.elapsed() >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        match child.try_wait() {
            Err(_) => {
                let _ = child.stdin.take();
                gate_return_uncertain!(child);
            }
            Ok(Some(_)) => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
            Ok(None) => {}
        }

        let write_res = {
            use std::io::Write;
            match child.stdin.as_mut() {
                Some(s) => {
                    gate_write_attempts = 1;
                    s.write(&token_buf)
                }
                None => {
                    gate_settle_refusal!(child, CaptureStatus::IoError);
                }
            }
        };

        let _ = child.stdin.take();

        match write_res {
            Ok(33) => {
                gate_released = true;
            }
            _ => {
                gate_settle_refusal!(child, CaptureStatus::IoError);
            }
        }

        let elapsed = gate_start.elapsed();
        if elapsed >= timeout {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        }

        let remaining = timeout - elapsed;
        let delegated_timeout = if remaining > max_timeout {
            max_timeout
        } else if remaining.is_zero() {
            gate_settle_refusal!(child, CaptureStatus::TimedOut);
        } else {
            remaining
        };

        let mut collected =
            collect_child_with_max_timeout(child, delegated_timeout, cancel, max_timeout);
        collected.wall_seconds = gate_start.elapsed().as_secs_f64();

        GateCapture {
            capture: collected,
            barrier_calls,
            gate_write_attempts,
            gate_released,
        }
    }
}
