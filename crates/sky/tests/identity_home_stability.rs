#![cfg(target_os = "macos")]
use sky::native_fs::{IdentityExpected, IdentitySnapshot, StageExpected};
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
static NEXT: AtomicU64 = AtomicU64::new(0);
unsafe extern "C" {
    fn getgid() -> u32;
}
struct Fixture {
    home: PathBuf,
    identity: PathBuf,
    uid: u32,
    gid: u32,
    owned_root: Option<PathBuf>,
}
impl Fixture {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (parent, owned_root) = match std::env::var_os("SKY_IDENTITY_FIXTURE_PARENT") {
            Some(parent) => (PathBuf::from(parent), None),
            None => {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos();
                let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
                    "sky-identity-test-{}-{stamp}-{id}",
                    std::process::id()
                ));
                std::fs::create_dir(&root).unwrap();
                // macOS /private/tmp inherits gid=0 (wheel). Native identity
                // fixtures require the user's nonzero primary group, just as
                // explicit fixtures under the project do. Touch only our root.
                let gid = unsafe { getgid() };
                assert_ne!(
                    gid, 0,
                    "native identity tests require a nonzero primary gid"
                );
                chown(&root, None, Some(gid)).unwrap();
                std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
                (root.clone(), Some(root))
            }
        };
        let home = parent.join(format!("fixture-{}-{id}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let identity = home.join(".local/share/containers/podman/machine/machine");
        std::fs::create_dir_all(identity.parent().unwrap()).unwrap();
        std::fs::write(&identity, b"synthetic identity only\n").unwrap();
        std::fs::set_permissions(&identity, std::fs::Permissions::from_mode(0o600)).unwrap();
        let m = std::fs::metadata(&home).unwrap();
        Self {
            home,
            identity,
            uid: m.uid(),
            gid: m.gid(),
            owned_root,
        }
    }
    fn snapshot(&self) -> IdentitySnapshot {
        sky::native_fs::read_identity_constraints(&IdentityExpected {
            home: &self.home,
            host_uid: self.uid,
            host_gid: self.gid,
        })
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(root) = &self.owned_root {
            // Only the private root created by this fixture is cleaned up.
            // Explicit admission fixtures remain available as evidence.
            let _ = std::fs::remove_dir_all(root);
        }
    }
}
fn ordinary(result: Result<(), &'static str>) {
    #[cfg(feature = "study-identity-home-stability")]
    assert_eq!(result, Ok(()));
    #[cfg(not(feature = "study-identity-home-stability"))]
    assert_eq!(result, Err("STALE_IDENTITY"));
}
#[test]
fn unchanged_identity_valid() {
    let f = Fixture::new();
    assert_eq!(f.snapshot().verify_current(), Ok(()));
}
#[test]
fn unrelated_file_create() {
    let f = Fixture::new();
    let s = f.snapshot();
    std::fs::write(f.home.join("notes"), b"notes").unwrap();
    ordinary(s.verify_current());
}
#[test]
fn unrelated_directory_create() {
    let f = Fixture::new();
    let s = f.snapshot();
    std::fs::create_dir(f.home.join("project")).unwrap();
    ordinary(s.verify_current());
}
#[test]
fn unrelated_file_remove() {
    let f = Fixture::new();
    let p = f.home.join("notes");
    std::fs::write(&p, b"notes").unwrap();
    let s = f.snapshot();
    std::fs::remove_file(p).unwrap();
    ordinary(s.verify_current());
}
#[test]
fn unrelated_file_rename() {
    let f = Fixture::new();
    let p = f.home.join("notes");
    std::fs::write(&p, b"notes").unwrap();
    let s = f.snapshot();
    std::fs::rename(p, f.home.join("renamed")).unwrap();
    ordinary(s.verify_current());
}
#[test]
fn identity_replacement_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    let p = f.identity.with_extension("new");
    std::fs::copy(&f.identity, &p).unwrap();
    std::fs::rename(p, &f.identity).unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn identity_same_length_write_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    std::fs::write(&f.identity, b"SYNTHETIC IDENTITY ONLY\n").unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn identity_permission_change_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    std::fs::set_permissions(&f.identity, std::fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn identity_hardlink_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    std::fs::hard_link(&f.identity, f.home.join("identity-hardlink")).unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn identity_symlink_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    let original = f.identity.with_extension("original");
    std::fs::rename(&f.identity, &original).unwrap();
    symlink(original, &f.identity).unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn home_replacement_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    let moved = f.home.with_extension("moved");
    std::fs::rename(&f.home, &moved).unwrap();
    std::fs::create_dir(&f.home).unwrap();
    std::fs::set_permissions(&f.home, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn home_permission_change_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    std::fs::set_permissions(&f.home, std::fs::Permissions::from_mode(0o750)).unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn home_symlink_rejected() {
    let f = Fixture::new();
    let s = f.snapshot();
    let moved = f.home.with_extension("moved");
    std::fs::rename(&f.home, &moved).unwrap();
    symlink(moved, &f.home).unwrap();
    assert_eq!(s.verify_current(), Err("STALE_IDENTITY"));
}
#[test]
fn wrong_owner_rejected() {
    let f = Fixture::new();
    assert!(
        sky::native_fs::read_identity_constraints(&IdentityExpected {
            home: &f.home,
            host_uid: f.uid + 1,
            host_gid: f.gid
        })
        .is_err()
    );
}
#[test]
fn execution_stage_metadata_remains_strict() {
    let f = Fixture::new();
    let s = sky::native_fs::read_stage_constraints(&StageExpected {
        host_stage: &f.home,
        host_uid: f.uid,
        host_gid: f.gid,
    })
    .unwrap();
    std::fs::write(f.home.join("foreign"), b"changed stage").unwrap();
    assert!(s.verify_current().is_err());
}
