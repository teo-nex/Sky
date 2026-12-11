// Sky by NEXCORE - Created by Teo
// SPDX-License-Identifier: MPL-2.0

use crate::native_fs::{FileSnapshot, IdentityExpected, IdentitySnapshot, Root};
use crate::oci_probe::{CaptureStatus, collect_child};
use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::marker::PhantomData;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const FAILED: &str = "GUEST_TRANSPORT_FAILED";
pub(crate) const CLEANUP_FAILED: &str = "GUEST_TRANSPORT_CLEANUP_UNCERTAIN";
const SSH: &str = "/usr/bin/ssh";
const PODMAN: &str = "/opt/homebrew/bin/podman";

struct Active {
    home: PathBuf,
    uid: u32,
    gid: u32,
    session: Option<Session>,
    poisoned: bool,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
    static HELD_CHILDREN: RefCell<Vec<Child>> = const { RefCell::new(Vec::new()) };
}

// The guard cannot move to a different thread. Activation performs no I/O;
// the first admitted guest command initializes the owned connection lazily.
pub(crate) struct Scope {
    active: bool,
    _same_thread: PhantomData<Rc<()>>,
}

impl Scope {
    pub(crate) fn activate(home: &Path, uid: u32, gid: u32) -> Result<Self, &'static str> {
        if !crate::oci_probe::valid_home(home) {
            return Err(FAILED);
        }
        if HELD_CHILDREN.with(|children| !children.borrow().is_empty()) {
            return Err(CLEANUP_FAILED);
        }
        ACTIVE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_some() {
                return Err(FAILED);
            }
            *slot = Some(Active {
                home: home.to_path_buf(),
                uid,
                gid,
                session: None,
                poisoned: false,
            });
            Ok(Scope {
                active: true,
                _same_thread: PhantomData,
            })
        })
    }

    pub(crate) fn finish(mut self) -> Result<(), &'static str> {
        self.close()
    }

    fn close(&mut self) -> Result<(), &'static str> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        let session_result = ACTIVE.with(|slot| {
            let active = slot.borrow_mut().take().ok_or(CLEANUP_FAILED)?;
            match active.session {
                Some(mut session) => session.close(),
                None => Ok(()),
            }
        });
        let children_result = HELD_CHILDREN.with(|children| {
            let mut children = children.borrow_mut();
            children.retain_mut(|child| reap(child).is_err());
            if children.is_empty() {
                Ok(())
            } else {
                Err(CLEANUP_FAILED)
            }
        });
        session_result.and(children_result)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub(crate) fn command(
    home: &Path,
    args: &[&str],
    cancel: &AtomicBool,
) -> Result<Command, &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED");
    }
    ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(active) = slot.as_mut() else {
            let mut command = Command::new(PODMAN);
            command.args(["machine", "ssh", "sky-m3b"]).args(args);
            return Ok(command);
        };
        if active.poisoned || active.home != home {
            return Err(FAILED);
        }
        if active.session.is_none() {
            match Session::start(home, active.uid, active.gid, cancel) {
                Ok(session) => active.session = Some(session),
                Err(error) => {
                    active.poisoned = true;
                    return Err(error);
                }
            }
        }
        let result = active.session.as_mut().ok_or(FAILED)?.command(args);
        if result.is_err() {
            active.poisoned = true;
        }
        result
    })
}

pub(crate) fn observe(capture: &crate::oci_probe::Capture) {
    if transport_failed(capture) {
        ACTIVE.with(|slot| {
            if let Some(active) = slot.borrow_mut().as_mut() {
                active.poisoned = true;
            }
        });
    }
}

fn transport_failed(capture: &crate::oci_probe::Capture) -> bool {
    // A cancelled read-only passenger is not a failed master. Its capture is
    // still rejected; only fresh, independently validated cleanup may continue.
    let cancelled_cleanly = capture.status == CaptureStatus::Cancelled
        && capture.child_reaped
        && capture.pipes_closed
        && capture.unreaped_child.is_none()
        && capture.signals_after_reap == 0
        && capture.signals_before_reap <= 1;
    (capture.status != CaptureStatus::Completed && !cancelled_cleanly)
        || capture.exit_code == Some(255)
}

// Reuse the owned SSH connection, but retain the exact validated Podman
// operation. The private Unix forward has no TCP listener or reconnect fallback.
pub(crate) fn podman_command(
    home: &Path,
    args: &[&str],
    cancel: &AtomicBool,
) -> Result<Command, &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED");
    }
    if args.len() < 4
        || args[..3] != ["--remote", "--connection", "sky-m3b"]
        || !matches!(
            args[3],
            "create" | "init" | "image" | "container" | "rm" | "start" | "info" | "ps"
        )
    {
        return Err(FAILED);
    }
    ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(active) = slot.as_mut() else {
            let mut command = Command::new(PODMAN);
            command.args(args);
            return Ok(command);
        };
        if active.poisoned || active.home != home {
            return Err(FAILED);
        }
        if active.session.is_none() {
            match Session::start(home, active.uid, active.gid, cancel) {
                Ok(session) => active.session = Some(session),
                Err(error) => {
                    active.poisoned = true;
                    return Err(error);
                }
            }
        }
        let result = active
            .session
            .as_mut()
            .ok_or(FAILED)?
            .podman_command(&args[3..]);
        if result.is_err() {
            active.poisoned = true;
        }
        result
    })
}

fn configure(command: &mut Command, home: &Path) {
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}

fn captured(
    mut command: Command,
    home: &Path,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED");
    }
    configure(&mut command, home);
    let mut capture = collect_child(
        command.spawn().map_err(|_| FAILED)?,
        Duration::from_secs(3),
        cancel,
    );
    if let Some(mut child) = capture.unreaped_child.take() {
        if reap(&mut child).is_err() {
            HELD_CHILDREN.with(|children| children.borrow_mut().push(child));
            return Err(CLEANUP_FAILED);
        }
    }
    if capture.status == CaptureStatus::Cancelled {
        return Err("CANCELLED");
    }
    if capture.status != CaptureStatus::Completed
        || capture.exit_code != Some(0)
        || !capture.child_reaped
        || !capture.pipes_closed
        || !capture.output_complete
    {
        return Err(FAILED);
    }
    Ok(capture.stdout)
}

fn reap(child: &mut Child) -> Result<(), &'static str> {
    if child.try_wait().map_err(|_| CLEANUP_FAILED)?.is_some() {
        return Ok(());
    }
    if child.kill().is_err() && child.try_wait().map_err(|_| CLEANUP_FAILED)?.is_none() {
        return Err(CLEANUP_FAILED);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while child.try_wait().map_err(|_| CLEANUP_FAILED)?.is_none() {
        if Instant::now() >= deadline {
            return Err(CLEANUP_FAILED);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn machine_port(snapshot: &FileSnapshot, home: &Path) -> Result<u16, &'static str> {
    machine_port_bytes(&snapshot.bytes, home)
}

fn machine_port_bytes(bytes: &[u8], home: &Path) -> Result<u16, &'static str> {
    let data =
        crate::json::parse(std::str::from_utf8(bytes).map_err(|_| FAILED)?).map_err(|_| FAILED)?;
    if data.get("Name").and_then(crate::json::JsonValue::as_str) != Some("sky-m3b") {
        return Err(FAILED);
    }
    let ssh = data.get("SSH").ok_or(FAILED)?;
    let expected = home.join(".local/share/containers/podman/machine/machine");
    if ssh
        .get("RemoteUsername")
        .and_then(crate::json::JsonValue::as_str)
        != Some("core")
        || ssh
            .get("IdentityPath")
            .and_then(crate::json::JsonValue::as_str)
            != expected.to_str()
    {
        return Err(FAILED);
    }
    let port: u16 = ssh
        .get("Port")
        .and_then(crate::json::JsonValue::as_integer_lexeme)
        .ok_or(FAILED)?
        .parse()
        .map_err(|_| FAILED)?;
    if port == 0 {
        return Err(FAILED);
    }
    Ok(port)
}

fn public_key(bytes: &[u8]) -> Result<String, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| FAILED)?;
    let fields: Vec<_> = text.split_whitespace().collect();
    if !(2..=3).contains(&fields.len())
        || fields[0] != "ssh-ed25519"
        || !(50..=200).contains(&fields[1].len())
        || !fields[1]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Err(FAILED);
    }
    Ok(format!("{} {}", fields[0], fields[1]))
}

fn remote_command(args: &[&str]) -> Result<String, &'static str> {
    if args.is_empty() || args.len() > 16 {
        return Err(FAILED);
    }
    let mut quoted = Vec::new();
    for arg in args {
        if arg.is_empty() || arg.len() > 4096 || arg.chars().any(char::is_control) {
            return Err(FAILED);
        }
        quoted.push(format!("'{}'", arg.replace('\'', "'\\''")));
    }
    Ok(quoted.join(" "))
}

type SocketPin = (u64, u64, u32, u32, u32, u64);

fn socket_pin(path: &Path, uid: u32) -> Result<SocketPin, &'static str> {
    let info = fs::symlink_metadata(path).map_err(|_| FAILED)?;
    if !info.file_type().is_socket()
        || info.uid() != uid
        || info.mode() & 0o077 != 0
        || info.nlink() != 1
    {
        return Err(FAILED);
    }
    Ok((
        info.dev(),
        info.ino(),
        info.mode(),
        info.uid(),
        info.gid(),
        info.nlink(),
    ))
}

fn startup_socket_pin(
    path: &Path,
    uid: u32,
    seen: &mut Option<SocketPin>,
) -> Result<Option<SocketPin>, &'static str> {
    let info = match fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && seen.is_none() => {
            return Ok(None);
        }
        Err(_) => return Err(FAILED),
    };
    if !info.file_type().is_socket()
        || info.uid() != uid
        || info.mode() & 0o077 != 0
        || !matches!(info.nlink(), 1 | 2)
    {
        return Err(FAILED);
    }
    let ready = (
        info.dev(),
        info.ino(),
        info.mode(),
        info.uid(),
        info.gid(),
        1,
    );
    if seen.is_some_and(|expected| expected != ready) {
        return Err(FAILED);
    }
    *seen = Some(ready);
    // OpenSSH briefly links its temporary listener into place before unlinking it.
    // Observe this inode while pending, but admit it only after the strict nlink=1 check.
    if info.nlink() == 2 {
        Ok(None)
    } else {
        let current = socket_pin(path, uid)?;
        if current != ready {
            return Err(FAILED);
        }
        Ok(Some(current))
    }
}

struct Session {
    home: Root,
    machine: FileSnapshot,
    connection: FileSnapshot,
    identity: IdentitySnapshot,
    private: Root,
    known: Option<FileSnapshot>,
    socket: PathBuf,
    socket_pin: Option<SocketPin>,
    api_socket: PathBuf,
    api_pin: Option<SocketPin>,
    port: u16,
    uid: u32,
    master: Option<Child>,
    removed: bool,
}

impl Session {
    fn start(home: &Path, uid: u32, gid: u32, cancel: &AtomicBool) -> Result<Self, &'static str> {
        let root = Root::open(home).map_err(|_| FAILED)?;
        let identity = crate::native_fs::read_identity_constraints(&IdentityExpected {
            home,
            host_uid: uid,
            host_gid: gid,
        })?;
        let machine = root
            .read_oci_machine_config()
            .map_err(|_| FAILED)?
            .ok_or(FAILED)?;
        if machine.mode & 0o022 != 0 {
            return Err(FAILED);
        }
        let port = machine_port(&machine, home)?;
        let connection = root
            .read_oci_connections()
            .map_err(|_| FAILED)?
            .ok_or(FAILED)?;
        if connection.mode & 0o022 != 0 {
            return Err(FAILED);
        }
        crate::oci_vm::validate_named_connection(
            &connection.bytes,
            &crate::oci_vm::ConnectionExpected {
                ssh_port: port,
                host_uid: uid,
                identity_path: home
                    .join(".local/share/containers/podman/machine/machine")
                    .to_str()
                    .ok_or(FAILED)?,
            },
        )?;
        let mut read_public = Command::new(PODMAN);
        read_public.args([
            "machine",
            "ssh",
            "sky-m3b",
            "cat",
            "/etc/ssh/ssh_host_ed25519_key.pub",
        ]);
        let public = public_key(&captured(read_public, home, cancel)?)?;
        if root.read_oci_machine_config().map_err(|_| FAILED)?.as_ref() != Some(&machine) {
            return Err(FAILED);
        }
        identity.verify_current()?;
        let mut random = [0u8; 16];
        File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut random))
            .map_err(|_| FAILED)?;
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let private_path = PathBuf::from(format!("/private/tmp/sky-mux-{suffix}"));
        let private = crate::private_state::create(&root, &private_path).map_err(|_| FAILED)?;
        let socket = private_path.join("control");
        let api_socket = private_path.join("podman");
        let mut session = Self {
            home: root,
            machine,
            connection,
            identity,
            private,
            known: None,
            socket,
            socket_pin: None,
            api_socket,
            api_pin: None,
            port,
            uid,
            master: None,
            removed: false,
        };
        let initialized = (|| {
            let known_path = private_path.join("known-hosts");
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&known_path)
                .map_err(|_| FAILED)?;
            file.write_all(format!("[127.0.0.1]:{port} {public}\n").as_bytes())
                .map_err(|_| FAILED)?;
            file.sync_all().map_err(|_| FAILED)?;
            drop(file);
            session.known = Some(
                session
                    .private
                    .read("known-hosts", 1024)
                    .map_err(|_| FAILED)?
                    .ok_or(FAILED)?,
            );
            let mut master = session.base(false);
            master.args([
                "-M",
                "-N",
                "-o",
                "ControlPersist=no",
                "-o",
                "ForkAfterAuthentication=no",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "StreamLocalBindMask=0177",
                "-o",
                "StreamLocalBindUnlink=no",
            ]);
            master.arg("-L").arg(format!(
                "{}:/run/user/{uid}/podman/podman.sock",
                session.api_socket.display()
            ));
            master.arg("core@127.0.0.1");
            master
                .env_clear()
                .env("HOME", home)
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("LANG", "C")
                .current_dir(home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            session.master = Some(master.spawn().map_err(|_| FAILED)?);
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut pending_socket = None;
            loop {
                if cancel.load(Ordering::Acquire) {
                    return Err("CANCELLED");
                }
                if Instant::now() >= deadline
                    || session
                        .master
                        .as_mut()
                        .ok_or(FAILED)?
                        .try_wait()
                        .map_err(|_| FAILED)?
                        .is_some()
                {
                    return Err(FAILED);
                }
                match fs::symlink_metadata(&session.api_socket) {
                    Ok(_) => {
                        let pin = socket_pin(&session.api_socket, uid)?;
                        if session.api_pin.is_some() && session.api_pin != Some(pin) {
                            return Err(FAILED);
                        }
                        session.api_pin = Some(pin);
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::NotFound
                            && session.api_pin.is_none() => {}
                    Err(_) => return Err(FAILED),
                }
                if let Some(pin) = startup_socket_pin(&session.socket, uid, &mut pending_socket)? {
                    session.socket_pin = Some(pin);
                    if session.api_pin.is_some() {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut check = session.base(true);
            check.args(["-O", "check", "core@127.0.0.1"]);
            captured(check, home, cancel)?;
            session.verify()
        })();
        if let Err(error) = initialized {
            session.close()?;
            return Err(error);
        }
        Ok(session)
    }

    fn base(&self, client: bool) -> Command {
        ssh_base(
            &self.home.path,
            self.port,
            &self.private.path,
            &self.socket,
            client,
        )
    }

    fn verify(&mut self) -> Result<(), &'static str> {
        self.home.verify_visible_root().map_err(|_| FAILED)?;
        self.private.verify_visible_root().map_err(|_| FAILED)?;
        let meta = File::from(self.private.fd.try_clone().map_err(|_| FAILED)?)
            .metadata()
            .map_err(|_| FAILED)?;
        if meta.uid() != self.uid || meta.mode() & 0o777 != 0o700 {
            return Err(FAILED);
        }
        if self
            .home
            .read_oci_machine_config()
            .map_err(|_| FAILED)?
            .as_ref()
            != Some(&self.machine)
            || self
                .home
                .read_oci_connections()
                .map_err(|_| FAILED)?
                .as_ref()
                != Some(&self.connection)
            || self.known.is_none()
            || self
                .private
                .read("known-hosts", 1024)
                .map_err(|_| FAILED)?
                .as_ref()
                != self.known.as_ref()
            || Some(socket_pin(&self.socket, self.uid)?) != self.socket_pin
            || Some(socket_pin(&self.api_socket, self.uid)?) != self.api_pin
            || self
                .master
                .as_mut()
                .ok_or(FAILED)?
                .try_wait()
                .map_err(|_| FAILED)?
                .is_some()
        {
            return Err(FAILED);
        }
        self.identity.verify_current()?;
        Ok(())
    }

    fn command(&mut self, args: &[&str]) -> Result<Command, &'static str> {
        self.verify()?;
        let remote = remote_command(args)?;
        let mut command = self.base(true);
        command.arg("core@127.0.0.1").arg(remote);
        Ok(command)
    }

    fn podman_command(&mut self, operation: &[&str]) -> Result<Command, &'static str> {
        self.verify()?;
        Ok(api_command(&self.api_socket, operation))
    }

    fn close(&mut self) -> Result<(), &'static str> {
        if self.removed {
            return Ok(());
        }
        if let Some(master) = self.master.as_mut() {
            if reap(master).is_err() {
                if let Some(child) = self.master.take() {
                    HELD_CHILDREN.with(|children| children.borrow_mut().push(child));
                }
                return Err(CLEANUP_FAILED);
            }
        }
        self.master = None;
        self.private
            .verify_visible_root()
            .map_err(|_| CLEANUP_FAILED)?;
        match fs::symlink_metadata(&self.api_socket) {
            Ok(_) => {
                let pin = socket_pin(&self.api_socket, self.uid).map_err(|_| CLEANUP_FAILED)?;
                if Some(pin) != self.api_pin {
                    return Err(CLEANUP_FAILED);
                }
                fs::remove_file(&self.api_socket).map_err(|_| CLEANUP_FAILED)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(CLEANUP_FAILED),
        }
        if self
            .private
            .read("known-hosts", 1024)
            .map_err(|_| CLEANUP_FAILED)?
            .as_ref()
            != self.known.as_ref()
        {
            return Err(CLEANUP_FAILED);
        }
        match fs::symlink_metadata(&self.socket) {
            Ok(_) => {
                let pin = socket_pin(&self.socket, self.uid).map_err(|_| CLEANUP_FAILED)?;
                if Some(pin) != self.socket_pin {
                    return Err(CLEANUP_FAILED);
                }
                fs::remove_file(&self.socket).map_err(|_| CLEANUP_FAILED)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(CLEANUP_FAILED),
        }
        if self.known.is_some() {
            fs::remove_file(self.private.path.join("known-hosts")).map_err(|_| CLEANUP_FAILED)?;
        }
        fs::remove_dir(&self.private.path).map_err(|_| CLEANUP_FAILED)?;
        self.removed = true;
        Ok(())
    }
}

fn api_command(socket: &Path, operation: &[&str]) -> Command {
    let mut command = Command::new(PODMAN);
    command
        .args(["--remote", "--url"])
        .arg(format!("unix://{}", socket.display()))
        .args(operation);
    command
}

fn ssh_base(home: &Path, port: u16, private: &Path, socket: &Path, client: bool) -> Command {
    let mut command = Command::new(SSH);
    command
        .args(["-F", "/dev/null", "-p", &port.to_string(), "-i"])
        .arg(home.join(".local/share/containers/podman/machine/machine"))
        .args(["-S"])
        .arg(socket)
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "IdentityAgent=none",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
        ])
        .arg(format!(
            "UserKnownHostsFile={}",
            private.join("known-hosts").display()
        ))
        .args([
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            if client {
                "ClearAllForwardings=yes"
            } else {
                "ClearAllForwardings=no"
            },
            "-o",
            "ForwardAgent=no",
            "-o",
            "ConnectTimeout=3",
        ]);
    // Do not add ProxyJump=none: OpenSSH's first proxy option wins, even 'none'.
    command.args([
        "-o",
        if client {
            "ProxyCommand=/usr/bin/false"
        } else {
            "ProxyCommand=none"
        },
    ]);
    if client {
        command.args(["-o", "ControlMaster=no"]);
    }
    command
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    fn startup_fixture(label: &str) -> (PathBuf, u32) {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = PathBuf::from(format!(
            "/private/tmp/sky-mux-ready-{label}-{}-{suffix}",
            std::process::id()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let uid = fs::metadata(&directory).unwrap().uid();
        (directory, uid)
    }

    #[test]
    fn startup_waits_for_openssh_link_publication_without_admitting_two_links() {
        let (directory, uid) = startup_fixture("publish");
        let temporary = directory.join("control.random");
        let socket = directory.join("control");
        let listener = std::os::unix::net::UnixListener::bind(&temporary).unwrap();
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600)).unwrap();
        let mut seen = None;
        assert_eq!(startup_socket_pin(&socket, uid, &mut seen).unwrap(), None);
        fs::hard_link(&temporary, &socket).unwrap();
        assert!(socket_pin(&socket, uid).is_err());
        for _ in 0..3 {
            assert_eq!(startup_socket_pin(&socket, uid, &mut seen).unwrap(), None);
        }
        fs::remove_file(&temporary).unwrap();
        let pinned = startup_socket_pin(&socket, uid, &mut seen)
            .unwrap()
            .unwrap();
        assert_eq!(pinned, socket_pin(&socket, uid).unwrap());
        assert_eq!(pinned.5, 1);
        fs::remove_file(socket).unwrap();
        drop(listener);
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn startup_rejects_replacement_of_an_observed_pending_socket() {
        let (directory, uid) = startup_fixture("replace");
        let temporary = directory.join("control.random");
        let socket = directory.join("control");
        let listener = std::os::unix::net::UnixListener::bind(&temporary).unwrap();
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&temporary, &socket).unwrap();
        let mut seen = None;
        assert_eq!(startup_socket_pin(&socket, uid, &mut seen).unwrap(), None);
        fs::remove_file(&socket).unwrap();
        let replacement = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(startup_socket_pin(&socket, uid, &mut seen).is_err());
        fs::remove_file(&socket).unwrap();
        assert!(startup_socket_pin(&socket, uid, &mut seen).is_err());
        fs::remove_file(temporary).unwrap();
        drop((listener, replacement));
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn startup_rejects_unsafe_socket_forms_and_extra_links() {
        let (directory, uid) = startup_fixture("unsafe");
        let socket = directory.join("control");
        fs::write(&socket, b"not a socket").unwrap();
        assert!(startup_socket_pin(&socket, uid, &mut None).is_err());
        fs::remove_file(&socket).unwrap();
        std::os::unix::fs::symlink(directory.join("absent"), &socket).unwrap();
        assert!(startup_socket_pin(&socket, uid, &mut None).is_err());
        fs::remove_file(&socket).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(startup_socket_pin(&socket, uid, &mut None).is_err());
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(startup_socket_pin(&socket, uid + 1, &mut None).is_err());
        let first = directory.join("first");
        let second = directory.join("second");
        fs::hard_link(&socket, &first).unwrap();
        fs::hard_link(&socket, &second).unwrap();
        assert!(startup_socket_pin(&socket, uid, &mut None).is_err());
        for path in [&socket, &first, &second] {
            fs::remove_file(path).unwrap();
        }
        drop(listener);
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    #[ignore = "requires an existing admitted Podman machine; run only outside timed model cohorts"]
    fn live_owned_master_and_no_fallback_controls() {
        assert_eq!(std::env::var("SKY_MUX_LIVE_TEST").as_deref(), Ok("1"));
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let meta = fs::metadata(&home).unwrap();
        let cancel = AtomicBool::new(false);
        let before = Root::open(&home)
            .unwrap()
            .read_oci_machine_config()
            .unwrap();
        let boot = |home: &Path| {
            captured(
                command(home, &["cat", "/proc/sys/kernel/random/boot_id"], &cancel).unwrap(),
                home,
                &cancel,
            )
            .unwrap()
        };

        let scope = Scope::activate(&home, meta.uid(), meta.gid()).unwrap();
        let first = boot(&home);
        assert_eq!(first, boot(&home));
        let directory = ACTIVE.with(|slot| {
            slot.borrow()
                .as_ref()
                .unwrap()
                .session
                .as_ref()
                .unwrap()
                .private
                .path
                .clone()
        });
        scope.finish().unwrap();
        assert!(!directory.exists());

        let scope = Scope::activate(&home, meta.uid(), meta.gid()).unwrap();
        assert_eq!(first, boot(&home));
        let directory = ACTIVE.with(|slot| {
            let mut slot = slot.borrow_mut();
            let session = slot.as_mut().unwrap().session.as_mut().unwrap();
            reap(session.master.as_mut().unwrap()).unwrap();
            session.private.path.clone()
        });
        assert!(command(&home, &["id", "-u"], &cancel).is_err());
        assert!(command(&home, &["id", "-u"], &cancel).is_err());
        assert!(
            podman_command(
                &home,
                &["--remote", "--connection", "sky-m3b", "info"],
                &cancel
            )
            .is_err()
        );
        scope.finish().unwrap();
        assert!(!directory.exists());

        let scope = Scope::activate(&home, meta.uid(), meta.gid()).unwrap();
        assert_eq!(first, boot(&home));
        let directory = ACTIVE.with(|slot| {
            let mut slot = slot.borrow_mut();
            let session = slot.as_mut().unwrap().session.as_mut().unwrap();
            fs::remove_file(&session.socket).unwrap();
            session.private.path.clone()
        });
        assert!(command(&home, &["id", "-u"], &cancel).is_err());
        scope.finish().unwrap();
        assert!(!directory.exists());
        assert_eq!(
            Root::open(&home)
                .unwrap()
                .read_oci_machine_config()
                .unwrap(),
            before
        );
    }

    #[test]
    fn socket_replacement_permissions_and_symlinks_are_rejected() {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = PathBuf::from(format!(
            "/private/tmp/sky-mux-unit-{}-{suffix}",
            std::process::id()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let uid = fs::metadata(&directory).unwrap().uid();
        let socket = directory.join("control");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let original = socket_pin(&socket, uid).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(socket_pin(&socket, uid).is_err());
        fs::remove_file(&socket).unwrap();
        let replacement = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        assert_ne!(socket_pin(&socket, uid).unwrap(), original);
        fs::remove_file(&socket).unwrap();
        std::os::unix::fs::symlink(directory.join("absent"), &socket).unwrap();
        assert!(socket_pin(&socket, uid).is_err());
        fs::remove_file(&socket).unwrap();
        drop((listener, replacement));
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn absent_scope_preserves_the_original_podman_command() {
        let command = command(
            Path::new("/synthetic/home"),
            &["id", "-u"],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(command.get_program(), PODMAN);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["machine", "ssh", "sky-m3b", "id", "-u"]
        );
        let args = [
            "--remote",
            "--connection",
            "sky-m3b",
            "container",
            "inspect",
            "test",
        ];
        let command =
            podman_command(Path::new("/synthetic/home"), &args, &AtomicBool::new(false)).unwrap();
        assert_eq!(command.get_program(), PODMAN);
        assert_eq!(command.get_args().collect::<Vec<_>>(), args);
    }

    #[test]
    fn api_transport_changes_only_the_connection_prefix() {
        let args = [
            "create",
            "--network=none",
            "--read-only",
            "image",
            "--",
            "--url=untrusted-argument",
        ];
        let command = api_command(Path::new("/private/tmp/owned/podman"), &args);
        let actual = command.get_args().collect::<Vec<_>>();
        assert_eq!(command.get_program(), PODMAN);
        assert_eq!(
            actual[..3],
            ["--remote", "--url", "unix:///private/tmp/owned/podman"]
        );
        assert_eq!(actual[3..], args);
    }

    #[test]
    fn api_transport_rejects_redirects_and_cancel_before_activation() {
        let home = Path::new("/synthetic/home");
        let cancel = AtomicBool::new(false);
        for args in [
            vec!["--remote", "--connection", "other", "info"],
            vec!["--remote", "--connection", "sky-m3b"],
            vec!["--remote", "--connection", "sky-m3b", "--url=ssh://other"],
            vec!["--remote", "--connection", "sky-m3b", "system", "reset"],
        ] {
            assert!(podman_command(home, &args, &cancel).is_err());
        }
        assert_eq!(
            podman_command(
                home,
                &["--remote", "--connection", "sky-m3b", "info"],
                &AtomicBool::new(true)
            )
            .err(),
            Some("CANCELLED")
        );
    }

    #[test]
    fn cancellation_reuse_requires_reaped_closed_passenger_and_never_accepts_transport_failure() {
        let mut capture = crate::oci_probe::Capture {
            status: CaptureStatus::Cancelled,
            stdout: vec![],
            stderr: vec![],
            exit_code: None,
            child_reaped: true,
            pipes_closed: true,
            output_complete: false,
            signals_before_reap: 1,
            signals_after_reap: 0,
            wall_seconds: 0.0,
            unreaped_child: None,
            scope_cleanup_verified: false,
        };
        assert!(!transport_failed(&capture));
        capture.child_reaped = false;
        assert!(transport_failed(&capture));
        capture.child_reaped = true;
        capture.pipes_closed = false;
        assert!(transport_failed(&capture));
        capture.pipes_closed = true;
        capture.signals_after_reap = 1;
        assert!(transport_failed(&capture));
        capture.signals_after_reap = 0;
        capture.signals_before_reap = 2;
        assert!(transport_failed(&capture));
        capture.signals_before_reap = 1;
        capture.exit_code = Some(255);
        assert!(transport_failed(&capture));
        capture.exit_code = None;
        for status in [
            CaptureStatus::TimedOut,
            CaptureStatus::IoError,
            CaptureStatus::OutputLimit,
            CaptureStatus::Uncertain,
        ] {
            capture.status = status;
            assert!(transport_failed(&capture));
        }
    }

    #[test]
    #[ignore = "requires the existing owned sky-m3b machine; no machine changes"]
    fn live_api_forward_and_missing_socket_have_no_fallback() {
        assert_eq!(std::env::var("SKY_MUX_LIVE_TEST").as_deref(), Ok("1"));
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let meta = fs::metadata(&home).unwrap();
        let before = Root::open(&home).unwrap().read_oci_connections().unwrap();
        let cancel = AtomicBool::new(false);
        let scope = Scope::activate(&home, meta.uid(), meta.gid()).unwrap();
        let args = [
            "--remote",
            "--connection",
            "sky-m3b",
            "info",
            "--format",
            "{{.Host.Security.Rootless}}",
        ];
        assert_eq!(
            captured(
                podman_command(&home, &args, &cancel).unwrap(),
                &home,
                &cancel
            )
            .unwrap(),
            b"true\n"
        );
        let mut passenger = command(&home, &["sleep", "3"], &cancel).unwrap();
        configure(&mut passenger, &home);
        let child = passenger.spawn().unwrap();
        let capture = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                cancel.store(true, Ordering::Release);
            });
            collect_child(child, Duration::from_secs(1), &cancel)
        });
        assert_eq!(capture.status, CaptureStatus::Cancelled);
        observe(&capture);
        let cleanup_cancel = AtomicBool::new(false);
        assert!(podman_command(&home, &args, &cancel).is_err());
        assert_eq!(
            captured(
                podman_command(&home, &args, &cleanup_cancel).unwrap(),
                &home,
                &cleanup_cancel
            )
            .unwrap(),
            b"true\n"
        );
        cancel.store(false, Ordering::Release);
        let mut prepared = podman_command(&home, &args, &cancel).unwrap();
        let directory = ACTIVE.with(|slot| {
            let mut slot = slot.borrow_mut();
            let session = slot.as_mut().unwrap().session.as_mut().unwrap();
            fs::remove_file(&session.api_socket).unwrap();
            session.private.path.clone()
        });
        configure(&mut prepared, &home);
        let result = prepared.output().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(directory.to_str().unwrap()));
        assert!(podman_command(&home, &args, &cancel).is_err());
        assert!(command(&home, &["id", "-u"], &cancel).is_err());
        scope.finish().unwrap();
        assert!(!directory.exists());
        assert_eq!(
            Root::open(&home).unwrap().read_oci_connections().unwrap(),
            before
        );
    }

    #[test]
    fn client_configuration_really_disables_fresh_connection_fallback() {
        let mut command = ssh_base(
            Path::new("/synthetic/home"),
            12345,
            Path::new("/private/tmp/synthetic-private"),
            Path::new("/private/tmp/synthetic-private/control"),
            true,
        );
        command.args(["-G", "core@127.0.0.1"]);
        configure(&mut command, Path::new("/private/tmp"));
        let result = command.output().unwrap();
        assert!(result.status.success());
        let config = String::from_utf8(result.stdout).unwrap();
        for expected in [
            "proxycommand /usr/bin/false",
            "controlmaster false",
            "stricthostkeychecking true",
            "batchmode yes",
            "identitiesonly yes",
            "clearallforwardings yes",
            "forwardagent no",
        ] {
            assert!(
                config.lines().any(|line| line == expected),
                "missing {expected}"
            );
        }
        assert!(!config.lines().any(|line| line.starts_with("proxyjump ")));
    }

    #[test]
    fn machine_configuration_cannot_redirect_identity_user_or_port() {
        let valid = br#"{"Name":"sky-m3b","SSH":{"RemoteUsername":"core","IdentityPath":"/synthetic/home/.local/share/containers/podman/machine/machine","Port":12345}}"#;
        assert_eq!(
            machine_port_bytes(valid, Path::new("/synthetic/home")).unwrap(),
            12345
        );
        let text = std::str::from_utf8(valid).unwrap();
        for (from, to) in [
            ("sky-m3b", "other"),
            ("core", "root"),
            ("12345", "0"),
            ("12345", "65536"),
            ("12345", "123.4"),
            ("12345", "\"12345\""),
            ("/synthetic/home", "/different/home"),
        ] {
            assert!(
                machine_port_bytes(
                    text.replace(from, to).as_bytes(),
                    Path::new("/synthetic/home")
                )
                .is_err()
            );
        }
    }

    #[test]
    fn owned_children_are_killed_and_reaped_without_ambient_commands() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        reap(&mut child).unwrap();
        assert!(child.try_wait().unwrap().is_some());
        reap(&mut child).unwrap();
    }

    #[test]
    fn activation_is_lazy_and_nested_scopes_fail() {
        let scope = Scope::activate(Path::new("/synthetic/home"), 501, 20).unwrap();
        assert!(Scope::activate(Path::new("/synthetic/home"), 501, 20).is_err());
        scope.finish().unwrap();
        Scope::activate(Path::new("/synthetic/home"), 501, 20)
            .unwrap()
            .finish()
            .unwrap();
    }

    #[test]
    fn cancellation_precedes_initialization_and_bad_home_poisons_scope() {
        let scope = Scope::activate(Path::new("/synthetic/home"), 501, 20).unwrap();
        assert_eq!(
            command(
                Path::new("/synthetic/home"),
                &["id", "-u"],
                &AtomicBool::new(true)
            )
            .unwrap_err(),
            "CANCELLED"
        );
        assert!(
            command(
                Path::new("/synthetic/home"),
                &["id", "-u"],
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert!(
            command(
                Path::new("/synthetic/home"),
                &["id", "-u"],
                &AtomicBool::new(false)
            )
            .is_err()
        );
        scope.finish().unwrap();
    }

    #[test]
    fn remote_arguments_do_not_become_shell_syntax() {
        for arg in [
            "plain",
            "space here",
            "'quoted'",
            "$(printf injected)",
            "; touch /synthetic/no",
        ] {
            let script = format!("printf '%s' {}", remote_command(&[arg]).unwrap());
            let output = Command::new("/bin/sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, arg.as_bytes());
        }
        for args in [vec![], vec![""], vec!["line\nother"], vec!["nul\0other"]] {
            assert!(remote_command(&args).is_err());
        }
    }

    #[test]
    fn public_keys_are_strict_and_cannot_add_known_hosts_entries() {
        let key = format!("ssh-ed25519 {} comment\n", "A".repeat(68));
        assert_eq!(
            public_key(key.as_bytes()).unwrap(),
            format!("ssh-ed25519 {}", "A".repeat(68))
        );
        for bad in [
            key + "other host",
            "ssh-rsa AA".into(),
            "ssh-ed25519 ;evil".into(),
        ] {
            assert!(public_key(bad.as_bytes()).is_err());
        }
    }
}
