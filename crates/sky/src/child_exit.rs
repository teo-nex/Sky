// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::io;
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};

/// Observe exit without releasing the PID. The supervisor can still signal
/// the child or clean up its process group before allowing the thread to reap.
pub struct ChildExit {
    pid: Pid,
    ready: Receiver<rustix::io::Result<()>>,
    allow_reap: Option<Sender<()>>,
    reaped: Receiver<io::Result<ExitStatus>>,
    status: Option<ExitStatus>,
}

impl ChildExit {
    pub fn start(mut child: Child) -> Self {
        let pid = Pid::from_child(&child);
        let (ready_tx, ready) = mpsc::channel();
        let (allow_reap, permission) = mpsc::channel();
        let (status_tx, reaped) = mpsc::channel();
        std::thread::spawn(move || {
            let exited = loop {
                match waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
                ) {
                    Err(Errno::INTR) => continue,
                    result => break result.map(|_| ()),
                }
            };
            let _ = ready_tx.send(exited);
            // Closing the permission channel is the supervisor's last action
            // with this PID. Even an early observer error cannot release it.
            let _ = permission.recv();
            let _ = status_tx.send(child.wait());
        });
        Self {
            pid,
            ready,
            allow_reap: Some(allow_reap),
            reaped,
            status: None,
        }
    }

    pub fn id(&self) -> u32 {
        self.pid.as_raw_pid() as u32
    }

    pub fn wait_within(
        &mut self,
        duration: Duration,
        before_reap: impl FnOnce(),
    ) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        match self.ready.recv_timeout(duration) {
            Ok(Ok(())) => {
                before_reap();
                self.reap().map(Some)
            }
            Ok(Err(error)) => Err(error.into()),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("child exit observer lost"))
            }
        }
    }

    pub fn reap(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        drop(self.allow_reap.take());
        let status = self
            .reaped
            .recv()
            .map_err(|_| io::Error::other("child reaper lost"))??;
        self.status = Some(status);
        Ok(status)
    }

    pub fn signal(&self, signal: Signal) {
        if self.allow_reap.is_some() {
            let _ = kill_process(self.pid, signal);
        }
    }
}

impl Drop for ChildExit {
    fn drop(&mut self) {
        self.signal(Signal::KILL);
        // Dropping allow_reap lets the thread collect an abandoned child.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn exit_is_observable_before_the_pid_is_released() {
        let child = Command::new("/bin/sh")
            .args(["-c", "exit 7"])
            .spawn()
            .unwrap();
        let pid = Pid::from_child(&child);
        let mut waiter = ChildExit::start(child);
        let status = waiter
            .wait_within(Duration::from_secs(3), || {
                let result = waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG,
                )
                .unwrap();
                assert!(result.is_some());
            })
            .unwrap()
            .unwrap();
        assert_eq!(status.code(), Some(7));
        assert!(waiter.allow_reap.is_none());
        assert_eq!(waiter.reap().unwrap(), status);
    }
}
