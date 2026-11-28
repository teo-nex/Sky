// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Small JSON/file helpers shared by the draft `sky-rs` launcher.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use sky::json::{self, JsonValue};

pub fn s(value: impl Into<String>) -> JsonValue {
    JsonValue::String(value.into())
}

pub fn n(value: u64) -> JsonValue {
    JsonValue::Number(value.to_string())
}

pub fn strings(values: &[String]) -> JsonValue {
    JsonValue::Array(values.iter().map(|v| s(v.clone())).collect())
}

pub fn obj(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

pub fn opt_s(value: Option<&str>) -> JsonValue {
    value.map(|v| s(v)).unwrap_or(JsonValue::Null)
}

pub fn set_field(object: &mut JsonValue, key: &str, value: JsonValue) {
    let JsonValue::Object(fields) = object else {
        unreachable!("launcher result must be an object");
    };
    if let Some((_, previous)) = fields.iter_mut().find(|(name, _)| name == key) {
        *previous = value;
    } else {
        fields.push((key.into(), value));
    }
}

pub fn parse_json(text: &str) -> Result<JsonValue, String> {
    json::parse_control(text).map_err(|e| format!("invalid JSON: {e}"))
}

pub fn read_text(path: &Path, max: usize) -> Result<String, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("cannot stat '{}': {e}", path.display()))?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        return Err(format!("'{}' must be an ordinary file", path.display()));
    }
    if meta.len() > max as u64 {
        return Err(format!("'{}' exceeds {} bytes", path.display(), max));
    }
    let bytes = fs::read(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("'{}' is not UTF-8", path.display()))
}

pub fn read_json(path: &Path, max: usize) -> Result<JsonValue, String> {
    parse_json(&read_text(path, max)?)
}

pub fn save_json(path: &Path, value: &JsonValue) -> Result<(), String> {
    let mut data = json::stringify(value).into_bytes();
    data.push(b'\n');
    write_new(path, &data, 0o600)
}

/// Creates a new file with `create_new`, writes all bytes, and syncs it.
pub fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.is_dir() {
            return Err(format!("parent directory '{}' does not exist", parent.display()));
        }
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("cannot create '{}': {e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
    file.sync_all()
        .map_err(|e| format!("cannot sync '{}': {e}", path.display()))?;
    Ok(())
}

pub fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))
            .map_err(|e| format!("cannot chmod '{}': {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

pub fn ensure_dir(path: &Path, mode: u32) -> Result<(), String> {
    if path.is_dir() {
        return Ok(());
    }
    if path.exists() {
        return Err(format!("'{}' exists and is not a directory", path.display()));
    }
    fs::create_dir_all(path).map_err(|e| format!("cannot create '{}': {e}", path.display()))?;
    set_mode(path, mode)
}

pub fn get_str<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    value.get(key).and_then(JsonValue::as_str)
}

pub fn require_str(value: &JsonValue, key: &str) -> Result<String, String> {
    get_str(value, key)
        .map(str::to_string)
        .ok_or_else(|| format!("missing string '{key}'"))
}
