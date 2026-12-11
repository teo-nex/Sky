// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
use std::io::Write;

fn test_root(prefix: &str) -> PathBuf {
    let base = std::env::var_os("SKY_COPY_TEST_BASE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = base.join(format!("sky_{prefix}_{}_{}", std::process::id(), unique));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_tree(master: &Path, copy: &Path) -> Result<(), String> {
    fs::create_dir(copy).unwrap();
    let root = crate::native_fs::Root::open(&master.canonicalize().unwrap()).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let (mut bytes, mut entries) = (0usize, 0usize);
    copy_check_tree(
        &root,
        Path::new(""),
        copy,
        &mut bytes,
        &mut entries,
        &cancel,
        crate::model_client::Deadline::Unlimited,
    )
}

#[cfg(all(target_os = "linux", not(feature = "study-public-inputs")))]
#[test]
fn partial_kernel_copy_falls_back_to_the_whole_source() {
    use std::os::unix::fs::FileExt;

    let base = DisposableCheckTree(test_root("copy_kernel_fallback"));
    let original = b"complete check input";
    fs::write(base.0.join("input.txt"), original).unwrap();
    let root = crate::native_fs::Root::open(&base.0.canonicalize().unwrap()).unwrap();
    let source = open_clone_source(&root, "input.txt", original.len())
        .unwrap()
        .unwrap();
    let target = base.0.join("output.txt");
    let mut output = File::create(&target).unwrap();
    let mut calls = 0;
    copy_source_via_kernel(
        &source,
        &mut output,
        original.len(),
        |input, start, dest, end, _| {
            calls += 1;
            if calls == 2 {
                assert_eq!((*start, *end), (4, 4));
                return Err(rustix::io::Errno::IO);
            }
            let mut prefix = [0; 4];
            input.read_exact_at(&mut prefix, *start).unwrap();
            dest.write_all_at(&prefix, *end).unwrap();
            *start += prefix.len() as u64;
            *end += prefix.len() as u64;
            Ok(prefix.len())
        },
    )
    .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(fs::read(target).unwrap(), original);
}

#[test]
fn copy_check_tree_isolates_cow_writes() {
    use std::os::unix::fs::PermissionsExt;
    let base = test_root("copy_isolation");
    let master = base.join("master");
    let nested = master.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let original = vec![b'm'; 4096];
    fs::write(nested.join("inplace.bin"), &original).unwrap();
    fs::set_permissions(
        nested.join("inplace.bin"),
        fs::Permissions::from_mode(0o751),
    )
    .unwrap();
    fs::write(master.join("plain.txt"), b"plain").unwrap();
    fs::write(master.join("empty.bin"), b"").unwrap();

    let copy = base.join("copy");
    let before = COW_CLONES.load(Ordering::Relaxed);
    copy_tree(&master, &copy).unwrap();
    assert_eq!(fs::read(copy.join("nested/inplace.bin")).unwrap(), original);
    assert_eq!(fs::read(copy.join("plain.txt")).unwrap(), b"plain");
    assert_eq!(fs::read(copy.join("empty.bin")).unwrap(), b"");
    assert_eq!(
        fs::metadata(copy.join("nested/inplace.bin"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(copy.join("plain.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let replacement = vec![b'x'; original.len()];
    let mut copied = OpenOptions::new()
        .write(true)
        .open(copy.join("nested/inplace.bin"))
        .unwrap();
    copied.write_all(&replacement).unwrap();
    drop(copied);
    assert_eq!(fs::read(nested.join("inplace.bin")).unwrap(), original);
    assert_eq!(
        fs::read(copy.join("nested/inplace.bin")).unwrap(),
        replacement
    );

    let reflinked = COW_CLONES.load(Ordering::Relaxed) > before;
    eprintln!("copy_check_tree reflink exercised on this machine: {reflinked}");
    let _ = fs::remove_dir_all(&base);
}

#[cfg(target_os = "linux")]
#[test]
fn ficlone_ioctl_probe_is_well_formed() {
    let base = test_root("copy_ficlone_probe");
    let source_path = base.join("source.bin");
    let target_path = base.join("target.bin");
    fs::write(&source_path, b"probe-data").unwrap();
    let source = File::open(&source_path).unwrap();
    let target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target_path)
        .unwrap();
    match reflink_clone_linux(&source, &target) {
        Ok(()) => assert_eq!(fs::read(&target_path).unwrap(), b"probe-data"),
        Err(error) => {
            eprintln!("FICLONE probe error on this machine: {error}");
            assert_ne!(error, rustix::io::Errno::BADF);
            assert_ne!(error, rustix::io::Errno::NOTTY);
        }
    }
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn copy_check_tree_rejects_hardlinks_and_symlinks() {
    let base = test_root("copy_links");
    let hard_master = base.join("hard-master");
    fs::create_dir_all(&hard_master).unwrap();
    let original = hard_master.join("original.txt");
    fs::write(&original, b"hardlinked").unwrap();
    fs::hard_link(&original, hard_master.join("alias.txt")).unwrap();
    assert!(copy_tree(&hard_master, &base.join("hard-copy")).is_err());

    let sym_master = base.join("sym-master");
    fs::create_dir_all(&sym_master).unwrap();
    fs::write(sym_master.join("real.txt"), b"real").unwrap();
    std::os::unix::fs::symlink("real.txt", sym_master.join("link.txt")).unwrap();
    assert!(copy_tree(&sym_master, &base.join("sym-copy")).is_err());
    let _ = fs::remove_dir_all(&base);
}
