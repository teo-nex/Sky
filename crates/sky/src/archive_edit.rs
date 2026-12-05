// Sky by NEXCORE · Created by Teo
// SPDX-License-Identifier: MPL-2.0

use crate::json::{self, JsonValue};
use crate::patch_text::{ERR_SIZE_LIMIT, MAX_BYTES};
use crate::session::{DENIED, FILE_NOT_FOUND, INTEGRITY_ERROR, INVALID_ARGUMENTS, Session};
use std::collections::BTreeSet;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

pub(super) const FORM: &str = "zip and sha256sums create an archive or checksum manifest from selected files. Set path to the output filename and new to a JSON-encoded array of exact selected member paths in order. Omit old.";

pub(super) fn build(
    session: &mut Session,
    action: &str,
    destination: &str,
    specification: &str,
) -> Result<Vec<u8>, &'static str> {
    let list = json::parse(specification).map_err(|_| INVALID_ARGUMENTS)?;
    let members = list.as_array().ok_or(INVALID_ARGUMENTS)?;
    if members.len() > 128 {
        return Err(ERR_SIZE_LIMIT);
    }
    let mut seen = BTreeSet::new();
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(zip::DateTime::default());
    let mut payload_bytes = 0;
    let mut manifest = Vec::new();
    for member in members {
        let path = member.as_str().ok_or(INVALID_ARGUMENTS)?;
        if path == destination
            || !seen.insert(path)
            || path.contains(['\\', ':'])
            || path.chars().any(char::is_control)
        {
            return Err(INVALID_ARGUMENTS);
        }
        if !session
            .state
            .selected()
            .iter()
            .any(|selected| selected == path)
        {
            return Err(DENIED);
        }
        let file = session
            .state
            .read(path)
            .map_err(|_| INTEGRITY_ERROR)?
            .ok_or(FILE_NOT_FOUND)?;
        if action == "zip" {
            payload_bytes += file.bytes.len();
            if payload_bytes > MAX_BYTES {
                return Err(ERR_SIZE_LIMIT);
            }
            archive
                .start_file(path, options)
                .map_err(|_| ERR_SIZE_LIMIT)?;
            archive.write_all(&file.bytes).map_err(|_| ERR_SIZE_LIMIT)?;
        } else {
            writeln!(manifest, "{}  {path}", file.sha256).map_err(|_| ERR_SIZE_LIMIT)?;
        }
    }
    let bytes = if action == "zip" {
        archive.finish().map_err(|_| ERR_SIZE_LIMIT)?.into_inner()
    } else {
        manifest
    };
    if bytes.len() > MAX_BYTES {
        return Err(ERR_SIZE_LIMIT);
    }
    Ok(bytes)
}
