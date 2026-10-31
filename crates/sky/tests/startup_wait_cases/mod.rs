// Sky by NEXCORE. Created by Teo. SPDX-License-Identifier: MPL-2.0
// Scripted state admission tests exercise the production polling core and capture
// checks. They do not replace the OCI validators or require a VM/model transport.
use super::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const INITIALIZED: &[u8] = b"same-container:initialized";
const RUNNING: &[u8] = b"same-container:running";

fn capture(stdout: &[u8]) -> Capture {
    Capture {
        status: CaptureStatus::Completed,
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
        exit_code: Some(0),
        child_reaped: true,
        pipes_closed: true,
        output_complete: true,
        signals_before_reap: 0,
        signals_after_reap: 0,
        wall_seconds: 0.001,
        unreaped_child: None,
        scope_cleanup_verified: false,
    }
}

fn script(initialized: usize) -> VecDeque<Capture> {
    (0..initialized)
        .map(|_| capture(INITIALIZED))
        .chain(std::iter::once(capture(RUNNING)))
        .collect()
}

fn poll(
    script: &mut VecDeque<Capture>,
    retained: &mut [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS],
    cancel: &AtomicBool,
    deadline: Instant,
    calls: &Cell<usize>,
) -> Result<(usize, ()), &'static str> {
    poll_attach_inspections(
        retained,
        cancel,
        deadline,
        || {
            calls.set(calls.get() + 1);
            script.pop_front().ok_or("UNEXPECTED_INSPECT")
        },
        |observed| {
            if observed.stdout == RUNNING {
                Ok(())
            } else {
                Err("INVALID_OCI_RUNNING")
            }
        },
        |observed| observed.stdout == INITIALIZED,
    )
}

#[test]
fn startup_wait_accepts_repeated_initialized_and_retains_each_capture() {
    for count in [0, 1, 3, 15] {
        let cancel = AtomicBool::new(false);
        let calls = Cell::new(0);
        let mut retained = std::array::from_fn(|_| None);
        let result = poll(
            &mut script(count),
            &mut retained,
            &cancel,
            Instant::now() + Duration::from_secs(35),
            &calls,
        );
        assert_eq!(result, Ok((count, ())));
        assert_eq!(calls.get(), count + 1);
        for capture in &retained[..count] {
            assert_eq!(capture.as_ref().unwrap().stdout, INITIALIZED);
        }
        assert_eq!(retained[count].as_ref().unwrap().stdout, RUNNING);
        assert!(retained[count + 1..].iter().all(Option::is_none));
    }
}

#[test]
fn startup_wait_rejects_changed_identity_and_unknown_state_without_retry() {
    for invalid in [
        b"different-container:initialized".as_slice(),
        b"different-container:running".as_slice(),
        b"same-container:created".as_slice(),
        b"same-container:exited".as_slice(),
    ] {
        for prefix in [0, 2] {
            let cancel = AtomicBool::new(false);
            let calls = Cell::new(0);
            let mut retained = std::array::from_fn(|_| None);
            let mut observations: VecDeque<_> = (0..prefix)
                .map(|_| capture(INITIALIZED))
                .chain([capture(invalid), capture(RUNNING)])
                .collect();
            assert_eq!(
                poll(
                    &mut observations,
                    &mut retained,
                    &cancel,
                    Instant::now() + Duration::from_secs(35),
                    &calls
                ),
                Err("INVALID_OCI_RUNNING")
            );
            assert_eq!(calls.get(), prefix + 1);
            assert_eq!(retained[prefix].as_ref().unwrap().stdout, invalid);
            assert_eq!(observations.len(), 1);
        }
    }
}

#[test]
fn startup_wait_rejects_invalid_capture_before_state_admission() {
    for case in 0..4 {
        let cancel = AtomicBool::new(false);
        let calls = Cell::new(0);
        let mut retained = std::array::from_fn(|_| None);
        let mut invalid = capture(INITIALIZED);
        match case {
            0 => invalid.stdout = vec![b'x'; 65537],
            1 => invalid.output_complete = false,
            2 => invalid.status = CaptureStatus::TimedOut,
            _ => invalid.stderr = b"uncertain observation".to_vec(),
        }
        let mut observations = VecDeque::from([invalid, capture(RUNNING)]);
        assert!(
            poll(
                &mut observations,
                &mut retained,
                &cancel,
                Instant::now() + Duration::from_secs(35),
                &calls
            )
            .is_err()
        );
        assert_eq!(calls.get(), 1);
        assert!(retained[0].is_some());
        assert_eq!(observations.len(), 1);
    }
}

#[test]
fn startup_wait_exhaustion_is_bounded_and_retains_all_observations() {
    let cancel = AtomicBool::new(false);
    let calls = Cell::new(0);
    let mut retained = std::array::from_fn(|_| None);
    let mut observations = script(NATIVE_ATTACH_INSPECTION_SLOTS);
    assert_eq!(
        poll(
            &mut observations,
            &mut retained,
            &cancel,
            Instant::now() + Duration::from_secs(35),
            &calls
        ),
        Err("INVALID_OCI_RUNNING")
    );
    assert_eq!(calls.get(), NATIVE_ATTACH_INSPECTION_SLOTS);
    assert!(retained.iter().all(Option::is_some));
    assert_eq!(observations.len(), 1);
}

#[test]
fn startup_wait_precancel_and_budget_reserve_admit_no_inspection() {
    for cancelled in [false, true] {
        let cancel = AtomicBool::new(cancelled);
        let calls = Cell::new(0);
        let mut retained = std::array::from_fn(|_| None);
        let mut observations = script(0);
        let seconds = if cancelled { 35 } else { 33 };
        assert_eq!(
            poll(
                &mut observations,
                &mut retained,
                &cancel,
                Instant::now() + Duration::from_secs(seconds),
                &calls
            ),
            Err(CANCELLED)
        );
        assert_eq!(calls.get(), 0);
        assert!(retained.iter().all(Option::is_none));
    }
}

#[test]
fn startup_wait_delay_honors_deadline_and_cancellation() {
    let cancel = AtomicBool::new(false);
    assert_eq!(
        cancellable_poll_delay(&cancel, Instant::now(), Duration::from_millis(25)),
        Err(CANCELLED)
    );
    let began = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(10));
            cancel.store(true, Ordering::SeqCst);
        });
        assert_eq!(
            cancellable_poll_delay(
                &cancel,
                Instant::now() + Duration::from_secs(1),
                Duration::from_secs(1)
            ),
            Err(CANCELLED)
        );
    });
    assert!(began.elapsed() < Duration::from_millis(500));
}

#[cfg(unix)]
#[test]
fn startup_wait_real_gate_executes_once_or_never_on_refusal() {
    for variant in ["success", "unknown", "deadline", "cancel"] {
        let cancel = AtomicBool::new(false);
        let calls = Cell::new(0);
        let mut retained = std::array::from_fn(|_| None);
        let mut observations = if variant == "unknown" {
            VecDeque::from([
                capture(INITIALIZED),
                capture(b"same-container:unknown"),
                capture(RUNNING),
            ])
        } else {
            script(3)
        };
        let child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("IFS= read -r token || exit 125; test \"$token\" = 0123456789abcdef0123456789abcdef || exit 125; printf 'EXECUTED\\n'")
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn().unwrap();
        let deadline =
            Instant::now() + Duration::from_secs(if variant == "deadline" { 1 } else { 35 });
        let gate = collect_gated_child_with_budget(
            child,
            Duration::from_secs(35),
            "0123456789abcdef0123456789abcdef",
            &cancel,
            || {
                if variant == "cancel" {
                    poll_attach_inspections(
                        &mut retained,
                        &cancel,
                        deadline,
                        || {
                            calls.set(calls.get() + 1);
                            cancel.store(true, Ordering::SeqCst);
                            Ok(observations.pop_front().unwrap())
                        },
                        |_| Ok(()),
                        |_| true,
                    )
                    .map(|_| ())
                } else {
                    poll(&mut observations, &mut retained, &cancel, deadline, &calls).map(|_| ())
                }
            },
        );
        assert_eq!(gate.barrier_calls, 1, "{variant}");
        assert!(gate.capture.child_reaped, "{variant}");
        assert!(gate.capture.unreaped_child.is_none(), "{variant}");
        if variant == "success" {
            assert_eq!(gate.gate_write_attempts, 1);
            assert!(gate.gate_released);
            assert_eq!(gate.capture.stdout, b"EXECUTED\n");
            assert_eq!(gate.capture.exit_code, Some(0));
            assert_eq!(calls.get(), 4);
        } else {
            assert_eq!(gate.gate_write_attempts, 0, "{variant}");
            assert!(!gate.gate_released, "{variant}");
            assert!(gate.capture.stdout.is_empty(), "{variant}");
            assert_eq!(
                calls.get(),
                match variant {
                    "unknown" => 2,
                    "deadline" => 0,
                    _ => 1,
                }
            );
        }
    }
}

#[test]
fn startup_wait_last_inspection_and_cleanup_slots_are_validated() {
    for index in [
        9 + NATIVE_ATTACH_INSPECTION_SLOTS - 1,
        NATIVE_OBSERVATION_SETTLEMENT_SLOTS - 1,
    ] {
        let mut invalid = capture(INITIALIZED);
        invalid.stdout = vec![b'x'; 65537];
        let mut slots: [Option<&mut Capture>; NATIVE_OBSERVATION_SETTLEMENT_SLOTS] =
            std::array::from_fn(|_| None);
        slots[index] = Some(&mut invalid);
        assert_eq!(validate_capture_slots(&slots), Err(NATIVE_ATTACH_BOUNDS));

        let mut command = NativeCommandObservation {
            slots: std::array::from_fn(|_| None),
            deferred: [false; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
            errors: [None; NATIVE_OBSERVATION_SETTLEMENT_SLOTS],
        };
        command.deferred[index] = true;
        command.errors[index] = Some(CHILD_SETTLEMENT_PENDING);
        let report = NativeSupervisorObservation {
            entries: vec![NativeEntryObservation {
                index: 0,
                nonce: "0123456789abcdef0123456789abcdef".to_owned(),
                command: Some(command),
                deferred: false,
                error: None,
            }],
        };
        assert_eq!(
            validate_observation_report(&report),
            Err(INVALID_NATIVE_SCOPE)
        );
    }
}
