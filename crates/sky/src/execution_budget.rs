// Sky by NEXCORE · Created by Teo
// SPDX-License-Identifier: MPL-2.0

use crate::model_client::Deadline;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Sealed command timeouts remain ceilings. A local deadline only shortens them.
pub(crate) fn before_cleanup(deadline: Deadline, margin: Duration) -> Option<Deadline> {
    match deadline {
        Deadline::Unlimited => Some(Deadline::Unlimited),
        Deadline::At(at) => at
            .checked_sub(margin)
            .filter(|work| *work > Instant::now())
            .map(Deadline::At),
    }
}

/// All existing native cancellation/cleanup paths see this additional bound.
/// Never change the caller's cancellation token, contract or command metadata.
pub(crate) fn run<T>(
    cancel: &AtomicBool,
    deadline: Deadline,
    operation: impl FnOnce(&AtomicBool) -> T,
) -> T {
    let at = match deadline {
        Deadline::Unlimited => return operation(cancel),
        Deadline::At(at) => at,
    };
    let local = AtomicBool::new(cancel.load(Ordering::Relaxed) || Instant::now() >= at);
    let done = (Mutex::new(false), Condvar::new());
    struct WakeOnDrop<'a>(&'a (Mutex<bool>, Condvar));
    impl Drop for WakeOnDrop<'_> {
        fn drop(&mut self) {
            *self.0.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            self.0.1.notify_one();
        }
    }
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut finished = done.0.lock().unwrap_or_else(|e| e.into_inner());
            while !*finished {
                if cancel.load(Ordering::Relaxed) || Instant::now() >= at {
                    local.store(true, Ordering::Relaxed);
                    break;
                }
                let pause =
                    Duration::from_millis(5).min(at.saturating_duration_since(Instant::now()));
                finished = done
                    .1
                    .wait_timeout(finished, pause)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        });
        let _wake = WakeOnDrop(&done);
        operation(&local)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_deadline_cancels_work_without_cancelling_the_session() {
        let caller = AtomicBool::new(false);
        let start = Instant::now();
        run(
            &caller,
            Deadline::At(start + Duration::from_millis(30)),
            |local| {
                while !local.load(Ordering::Relaxed) {
                    assert!(start.elapsed() < Duration::from_secs(2));
                    std::thread::sleep(Duration::from_millis(1));
                }
            },
        );
        assert!(!caller.load(Ordering::Relaxed));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn external_cancellation_reaches_the_running_operation() {
        let caller = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                caller.store(true, Ordering::Relaxed);
            });
            let start = Instant::now();
            run(
                &caller,
                Deadline::At(start + Duration::from_secs(5)),
                |local| {
                    while !local.load(Ordering::Relaxed) {
                        assert!(start.elapsed() < Duration::from_secs(2));
                        std::thread::sleep(Duration::from_millis(1));
                    }
                },
            );
        });
    }

    #[test]
    fn successful_work_does_not_wait_for_the_timer_and_cleanup_is_reserved() {
        let start = Instant::now();
        let caller = AtomicBool::new(false);
        assert_eq!(
            run(
                &caller,
                Deadline::At(start + Duration::from_secs(30)),
                |_| 7
            ),
            7
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(before_cleanup(Deadline::At(start), Duration::from_secs(2)).is_none());
        assert_eq!(
            before_cleanup(Deadline::Unlimited, Duration::from_secs(2)),
            Some(Deadline::Unlimited)
        );
        assert_eq!(
            before_cleanup(
                Deadline::At(start + Duration::from_secs(10)),
                Duration::from_secs(2)
            ),
            Some(Deadline::At(start + Duration::from_secs(8)))
        );
    }

    #[test]
    fn timer_is_stopped_when_the_operation_unwinds() {
        let start = Instant::now();
        let caller = AtomicBool::new(false);
        let panic = std::panic::catch_unwind(|| {
            run(
                &caller,
                Deadline::At(start + Duration::from_secs(30)),
                |_| panic!("fixture"),
            )
        });
        assert!(panic.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
