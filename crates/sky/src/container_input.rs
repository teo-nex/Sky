//! USTAR writer with PAX long paths for ordinary, root-checked files.
//! Never mount a host directory.
use std::{fs, path::Path};

use crate::candidate_delivery::{MAX_FILE, MAX_FILES, MAX_TOTAL};
use crate::native_fs::Root;

const MAX_DEPTH: usize = 64;
// Each admitted file may have its own full chain of parent directories.
const MAX_ENTRIES: usize = MAX_FILES * (MAX_DEPTH + 1);

fn octal(field: &mut [u8], value: u64) -> Result<(), String> {
    let text = format!("{value:0width$o}", width = field.len() - 1);
    if text.len() != field.len() - 1 {
        return Err("Tar numeric field overflow".into());
    }
    field[..text.len()].copy_from_slice(text.as_bytes());
    Ok(())
}

fn ustar_name(path: &str) -> Option<(&str, &str)> {
    if path.len() <= 100 {
        Some(("", path))
    } else {
        path.match_indices('/')
            .filter(|(i, _)| *i <= 155 && path.len() - i - 1 <= 100)
            .next_back()
            .map(|(i, _)| (&path[..i], &path[i + 1..]))
    }
}

fn header(path: &str, mode: u32, size: usize, kind: u8) -> Result<[u8; 512], String> {
    let mut h = [0; 512];
    let (prefix, leaf) = ustar_name(path).ok_or("Path exceeds USTAR format")?;
    h[..leaf.len()].copy_from_slice(leaf.as_bytes());
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    octal(&mut h[100..108], mode as u64)?;
    octal(&mut h[108..116], 65534)?;
    octal(&mut h[116..124], 65534)?;
    octal(&mut h[124..136], size as u64)?;
    octal(&mut h[136..148], 0)?;
    h[148..156].fill(b' ');
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let checksum = h.iter().map(|&b| u64::from(b)).sum();
    octal(&mut h[148..155], checksum)?;
    Ok(h)
}

fn append_header(out: &mut Vec<u8>, path: &str, mode: u32, size: usize, kind: u8) -> Result<(), String> {
    let name = if ustar_name(path).is_some() {
        path
    } else {
        // POSIX PAX record length includes its own decimal digits, in UTF-8 bytes.
        let body = format!(" path={path}\n");
        let mut length = body.len() + 1;
        loop {
            let next = length.to_string().len() + body.len();
            if next == length { break; }
            length = next;
        }
        let record = format!("{length}{body}");
        out.extend_from_slice(&header("PaxHeader", 0o644, record.len(), b'x')?);
        out.extend_from_slice(record.as_bytes());
        out.resize(out.len().next_multiple_of(512), 0);
        "PaxEntry"
    };
    out.extend_from_slice(&header(name, mode, size, kind)?);
    Ok(())
}

pub(super) fn archive(path: &Path) -> Result<Vec<u8>, String> {
    let root = Root::open(path)?;
    let mut dirs = vec![(path.to_owned(), String::new(), 0usize)];
    let mut result = Vec::new();
    let mut count = 0;
    let mut files = 0;
    let mut bytes = 0;
    while let Some((folder, rel, depth)) = dirs.pop() {
        let held = Root::open(&folder)?;
        for item in fs::read_dir(&folder).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            count += 1;
            if count > MAX_ENTRIES {
                return Err("OCI snapshot entry limit".into());
            }
            let leaf = item
                .file_name()
                .into_string()
                .map_err(|_| "Invalid OCI input name")?;
            if leaf.contains(['\\', ':']) || leaf.chars().any(char::is_control) {
                return Err("Invalid OCI input name".into());
            }
            let name = if rel.is_empty() {
                leaf
            } else {
                format!("{rel}/{leaf}")
            };
            let kind = item.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                if depth >= MAX_DEPTH {
                    return Err("OCI snapshot directory nesting exceeds 64 levels".into());
                }
                append_header(&mut result, &name, 0o755, 0, b'5')?;
                // Keep the host path native; USTAR entry names use '/' on every OS.
                dirs.push((item.path(), name, depth + 1));
            } else if kind.is_file() {
                files += 1;
                if files > MAX_FILES {
                    return Err("OCI snapshot file-count limit".into());
                }
                let snap = root
                    .read(&name, MAX_FILE as usize)?
                    .ok_or("OCI input disappeared")?;
                bytes += snap.bytes.len() as u64;
                if bytes > MAX_TOTAL {
                    return Err("OCI input byte limit".into());
                }
                append_header(
                    &mut result,
                    &name,
                    0o644 | (snap.mode & 0o111),
                    snap.bytes.len(),
                    b'0',
                )?;
                result.extend_from_slice(&snap.bytes);
                result.resize(result.len().next_multiple_of(512), 0);
            } else {
                return Err("OCI input must contain only directories and regular files".into());
            }
        }
        held.verify_visible_root()?;
    }
    result.resize(result.len() + 1024, 0);
    Ok(result)
}

#[test]
fn nested_directories_keep_portable_tar_names_and_file_contents() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    #[cfg(windows)]
    let temp = crate::native_fs::local_drive_path(&temp).unwrap();
    let root = temp.join(format!("sky-nested-ustar-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let nested = root.join("src").join("models");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("item.txt"), b"proof").unwrap();
    let result = archive(&root);
    fs::remove_dir_all(&root).unwrap();
    let bytes = result.unwrap();

    for (index, (name, kind)) in [
        ("src", b'5'),
        ("src/models", b'5'),
        ("src/models/item.txt", b'0'),
    ]
    .iter()
    .enumerate()
    {
        let header = &bytes[index * 512..(index + 1) * 512];
        let end = header[..100].iter().position(|&b| b == 0).unwrap();
        assert_eq!(&header[..end], name.as_bytes());
        assert_eq!(header[156], *kind);
    }
    assert_eq!(&bytes[1536..1541], b"proof");
    assert_eq!(bytes.len(), 6 * 512);
}

#[test]
fn admitted_long_leaf_names_can_be_archived() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    #[cfg(windows)]
    let temp = crate::native_fs::local_drive_path(&temp).unwrap();
    let root = temp.join(format!("sky-long-archive-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let directory = "д".repeat(52);
    fs::create_dir(root.join(&directory)).unwrap();
    for name in [
        format!("{}.txt", "a".repeat(97)),
        format!("{}.txt", "b".repeat(236)),
        format!("{}.txt", "я".repeat(60)),
        format!("{directory}/{}.txt", "в".repeat(52)),
    ] {
        crate::contract::validate_path_syntax(&name, false).unwrap();
        fs::write(root.join(&name), b"long-name-proof").unwrap();
        let admitted = Root::open(&root).unwrap().read(&name, MAX_FILE as usize).unwrap().unwrap();
        assert_eq!(admitted.bytes, b"long-name-proof");
    }
    let result = archive(&root);
    fs::remove_dir_all(&root).unwrap();
    assert!(result.is_ok(), "admitted paths must reach OCI checks: {result:?}");
}

#[test]
fn long_path_headers_use_byte_counted_pax_records_without_changing_ustar_entries() {
    for path in ["a".repeat(100), format!("{}/b", "d".repeat(120))] {
        let mut bytes = Vec::new();
        append_header(&mut bytes, &path, 0o755, 17, b'0').unwrap();
        assert_eq!(bytes.as_slice(), header(&path, 0o755, 17, b'0').unwrap());
    }
    for path in ["a".repeat(101), "b".repeat(240), "я".repeat(60)] {
        for kind in [b'0', b'5'] {
            let mut bytes = Vec::new();
            append_header(&mut bytes, &path, 0o755, 17, kind).unwrap();
            assert_eq!(bytes.len(), 1536);
            assert_eq!(bytes[156], b'x');
            let size = std::str::from_utf8(&bytes[124..135]).unwrap();
            let size = usize::from_str_radix(size, 8).unwrap();
            let record = std::str::from_utf8(&bytes[512..512 + size]).unwrap();
            let (length, field) = record.split_once(' ').unwrap();
            assert_eq!(length.parse::<usize>().unwrap(), record.len());
            assert_eq!(field, format!("path={path}\n"));
            assert!(bytes[512 + size..1024].iter().all(|&byte| byte == 0));
            assert_eq!(&bytes[1024..], &header("PaxEntry", 0o755, 17, kind).unwrap());
        }
    }
}

#[test]
fn admitted_files_with_distinct_parent_directories_fit_archive_limits() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    #[cfg(windows)]
    let temp = crate::native_fs::local_drive_path(&temp).unwrap();
    let root = temp.join(format!("sky-archive-parents-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for index in 0..1366 {
        let parent = root.join(format!("package{index}")).join("src");
        fs::create_dir_all(&parent).unwrap();
        fs::write(parent.join("input.txt"), b"proof").unwrap();
    }
    let result = archive(&root);
    fs::remove_dir_all(&root).unwrap();
    assert!(result.is_ok(), "1366 files are below the 2048-file limit: {result:?}");
}

#[test]
fn archive_still_rejects_excessive_files_and_directory_depth() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    #[cfg(windows)]
    let temp = crate::native_fs::local_drive_path(&temp).unwrap();
    let root = temp.join(format!("sky-archive-limits-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let files = root.join("files");
    fs::create_dir(&files).unwrap();
    for index in 0..MAX_FILES {
        fs::write(files.join(format!("f{index}")), b"").unwrap();
    }
    let at_file_limit = archive(&files);
    fs::write(files.join("extra"), b"").unwrap();
    let too_many = archive(&files);
    let deep = root.join("deep");
    fs::create_dir(&deep).unwrap();
    let mut parent = deep.clone();
    for _ in 0..MAX_DEPTH {
        parent = parent.join("d");
        fs::create_dir(&parent).unwrap();
    }
    fs::write(parent.join("input.txt"), b"proof").unwrap();
    let at_depth_limit = archive(&deep);
    fs::create_dir(parent.join("extra")).unwrap();
    let too_deep = archive(&deep);
    fs::remove_dir_all(&root).unwrap();
    assert!(at_file_limit.is_ok());
    assert!(at_depth_limit.is_ok());
    assert_eq!(too_many.unwrap_err(), "OCI snapshot file-count limit");
    assert_eq!(too_deep.unwrap_err(), "OCI snapshot directory nesting exceeds 64 levels");
}
