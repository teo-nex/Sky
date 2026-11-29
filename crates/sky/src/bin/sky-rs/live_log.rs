// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Machine-readable `watch` reader for a run's `events.jsonl` stream.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_EVENT_LINE_BYTES: usize = 8192;

fn read_line_capped(reader: &mut impl BufRead) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        if out.len() > MAX_EVENT_LINE_BYTES {
            return Ok(out);
        }
        let available = reader
            .fill_buf()
            .map_err(|error| format!("Cannot read Sky events: {error}"))?;
        if available.is_empty() {
            return Ok(out);
        }
        let remaining = (MAX_EVENT_LINE_BYTES + 1) - out.len();
        let scan_len = available.len().min(remaining);
        let scan = &available[..scan_len];
        let consumed = if let Some(newline) = scan.iter().position(|byte| *byte == b'\n') {
            out.extend_from_slice(&scan[..=newline]);
            newline + 1
        } else {
            out.extend_from_slice(scan);
            scan_len
        };
        reader.consume(consumed);
        if out.last() == Some(&b'\n') || out.len() > MAX_EVENT_LINE_BYTES {
            return Ok(out);
        }
    }
}

fn validate_events_file(target: &Path) -> Result<PathBuf, String> {
    let directory = fs::symlink_metadata(target)
        .map_err(|error| format!("Run does not exist: {error}"))?;
    if !directory.is_dir() || directory.file_type().is_symlink() {
        return Err("Run does not exist".into());
    }
    let trace = target.join("events.jsonl");
    let metadata = fs::symlink_metadata(&trace)
        .map_err(|_| "Expected a regular Sky events file.".to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("Expected a regular Sky events file.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err("Expected a regular Sky events file.".into());
        }
    }
    fs::canonicalize(&trace).map_err(|error| format!("Cannot resolve Sky events file: {error}"))
}

/// Print complete event lines unchanged. In follow mode, stop at `run_done`;
/// if no terminal event was written, a finished `RESULT.json` still ends the wait.
pub fn run_watch(target: &Path, once: bool) -> Result<i32, String> {
    let trace = validate_events_file(target)?;
    let file = File::open(&trace).map_err(|error| format!("Cannot open Sky events: {error}"))?;
    let mut reader = BufReader::new(file);
    let mut position = 0u64;
    loop {
        let line_offset = position;
        let line = read_line_capped(&mut reader)?;
        position += line.len() as u64;
        if line.len() > MAX_EVENT_LINE_BYTES {
            return Err("Sky event exceeds the log line limit.".into());
        }
        if !line.is_empty() {
            std::str::from_utf8(&line).map_err(|_| "Sky event log is not valid UTF-8")?;
        }
        if line.last() == Some(&b'\n') {
            let text = std::str::from_utf8(&line).map_err(|_| "Sky event log is not valid UTF-8")?;
            let row = sky::json::parse_control(text)
                .map_err(|error| format!("Invalid Sky event JSON: {error}"))?;
            io::stdout()
                .lock()
                .write_all(&line)
                .and_then(|()| io::stdout().flush())
                .map_err(|error| format!("Cannot write Sky events: {error}"))?;
            if row.get("event").and_then(sky::json::JsonValue::as_str) == Some("run_done") {
                return Ok(0);
            }
            continue;
        }
        if once || target.join("RESULT.json").is_file() {
            return Ok(0);
        }
        reader
            .seek(SeekFrom::Start(line_offset))
            .map_err(|error| format!("Cannot follow Sky events: {error}"))?;
        position = line_offset;
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_reader_accepts_exact_limit_and_rejects_one_more() {
        let exact = vec![b'x'; MAX_EVENT_LINE_BYTES - 1]
            .into_iter()
            .chain([b'\n'])
            .collect::<Vec<_>>();
        let mut reader = BufReader::new(exact.as_slice());
        assert_eq!(read_line_capped(&mut reader).unwrap().len(), MAX_EVENT_LINE_BYTES);

        let too_long = vec![b'x'; MAX_EVENT_LINE_BYTES + 1]
            .into_iter()
            .chain([b'\n'])
            .collect::<Vec<_>>();
        let mut reader = BufReader::new(too_long.as_slice());
        assert_eq!(read_line_capped(&mut reader).unwrap().len(), MAX_EVENT_LINE_BYTES + 1);
    }

    #[test]
    fn run_done_terminates_follow_mode() {
        let temp = super::super::util::TempDir::new().unwrap();
        let run = temp.path().join("run-test");
        std::fs::create_dir(&run).unwrap();
        std::fs::write(
            run.join("events.jsonl"),
            b"{\"schema\":1,\"ts_ms\":1,\"event\":\"run_done\",\"ok\":true}\n",
        )
        .unwrap();
        assert_eq!(run_watch(&run, false), Ok(0));
    }

    #[test]
    fn once_stops_at_eof_without_a_terminal_event() {
        let temp = super::super::util::TempDir::new().unwrap();
        let run = temp.path().join("run-test");
        std::fs::create_dir(&run).unwrap();
        std::fs::write(
            run.join("events.jsonl"),
            b"{\"schema\":1,\"ts_ms\":1,\"event\":\"turn_start\"}\n",
        )
        .unwrap();
        assert_eq!(run_watch(&run, true), Ok(0));
    }

    #[test]
    fn invalid_utf8_and_oversized_lines_are_errors() {
        let temp = super::super::util::TempDir::new().unwrap();
        let run = temp.path().join("run-test");
        std::fs::create_dir(&run).unwrap();
        std::fs::write(run.join("events.jsonl"), b"\xff").unwrap();
        assert!(run_watch(&run, true).unwrap_err().contains("UTF-8"));

        let mut oversized = vec![b'x'; MAX_EVENT_LINE_BYTES + 1];
        oversized.push(b'\n');
        std::fs::write(run.join("events.jsonl"), oversized).unwrap();
        assert!(run_watch(&run, true)
            .unwrap_err()
            .contains("line limit"));
    }
}
