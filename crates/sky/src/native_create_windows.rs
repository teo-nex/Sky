// SPDX-License-Identifier: MPL-2.0
use crate::native_fs::{FileSnapshot, Root};

pub(crate) fn copy_selected(
    source: &Root,
    destination: &Root,
    path: &str,
    expected: &FileSnapshot,
) -> Result<FileSnapshot, String> {
    let actual = source
        .read(path, 4_194_304)?
        .ok_or("selected source absent")?;
    if &actual != expected {
        return Err("selected source drift".into());
    }
    let mut relative = String::new();
    let parts: Vec<_> = path.split('/').collect();
    for parent in &parts[..parts.len() - 1] {
        if !relative.is_empty() {
            relative.push('/');
        }
        relative.push_str(parent);
        destination.ensure_private_directory(&relative)?;
    }
    let created = destination.create_selected(path, &actual.bytes, actual.mode)?;
    if source.read(path, 4_194_304)?.as_ref() != Some(expected) {
        return Err("selected source drift after copy".into());
    }
    Ok(created)
}
