//! USTAR writer for ordinary, root-checked files. Never mount a host directory.
use std::{fs, path::Path};

use crate::candidate_delivery::{MAX_FILE, MAX_FILES, MAX_TOTAL};
use crate::native_fs::Root;

fn octal(field: &mut [u8], value: u64) -> Result<(), String> {
    let text = format!("{value:0width$o}", width = field.len() - 1);
    if text.len() != field.len() - 1 {
        return Err("Tar numeric field overflow".into());
    }
    field[..text.len()].copy_from_slice(text.as_bytes());
    Ok(())
}

fn header(path: &str, mode: u32, size: usize, dir: bool) -> Result<[u8; 512], String> {
    let mut h = [0; 512];
    let (prefix, leaf) = if path.len() <= 100 {
        ("", path)
    } else {
        path.match_indices('/')
            .filter(|(i, _)| *i <= 155 && path.len() - i - 1 <= 100)
            .next_back()
            .map(|(i, _)| (&path[..i], &path[i + 1..]))
            .ok_or("Path exceeds USTAR format")?
    };
    h[..leaf.len()].copy_from_slice(leaf.as_bytes());
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    octal(&mut h[100..108], mode as u64)?;
    octal(&mut h[108..116], 65534)?;
    octal(&mut h[116..124], 65534)?;
    octal(&mut h[124..136], size as u64)?;
    octal(&mut h[136..148], 0)?;
    h[148..156].fill(b' ');
    h[156] = if dir { b'5' } else { b'0' };
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let checksum = h.iter().map(|&b| u64::from(b)).sum();
    octal(&mut h[148..155], checksum)?;
    Ok(h)
}

pub(super) fn archive(path: &Path) -> Result<Vec<u8>, String> {
    let root = Root::open(path)?;
    let mut dirs = vec![(path.to_owned(), String::new())];
    let mut result = Vec::new();
    let mut count = 0;
    let mut bytes = 0;
    while let Some((folder, rel)) = dirs.pop() {
        let held = Root::open(&folder)?;
        for item in fs::read_dir(&folder).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            count += 1;
            if count > MAX_FILES * 2 {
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
                result.extend_from_slice(&header(&name, 0o755, 0, true)?);
                // Keep the host path native; USTAR entry names use '/' on every OS.
                dirs.push((item.path(), name));
            } else if kind.is_file() {
                let snap = root
                    .read(&name, MAX_FILE as usize)?
                    .ok_or("OCI input disappeared")?;
                bytes += snap.bytes.len() as u64;
                if bytes > MAX_TOTAL {
                    return Err("OCI input byte limit".into());
                }
                result.extend_from_slice(&header(
                    &name,
                    0o644 | (snap.mode & 0o111),
                    snap.bytes.len(),
                    false,
                )?);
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
