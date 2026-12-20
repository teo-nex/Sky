// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Machine-readable `watch` reader for a run's `events.jsonl` stream.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_EVENT_LINE_BYTES: usize = 8192;
const NO_RECORDED_RUNS: &str = "No runs with recorded events yet.";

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
    let directory =
        fs::symlink_metadata(target).map_err(|error| format!("Run does not exist: {error}"))?;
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

pub(super) fn first_event(path: &Path) -> Option<(sky::json::JsonValue, File)> {
    let trace = validate_events_file(path).ok()?;
    let mut reader = BufReader::new(File::open(trace).ok()?);
    let line = read_line_capped(&mut reader).ok()?;
    if line.len() > MAX_EVENT_LINE_BYTES || !line.ends_with(b"\n") {
        return None;
    }
    let row = sky::json::parse_control(std::str::from_utf8(&line).ok()?).ok()?;
    Some((row, reader.into_inner()))
}

/// The first published event identifies the start; later writes (including
/// RESULT.json) must not reorder overlapping runs.
pub fn latest_run(runs: &Path) -> Result<PathBuf, String> {
    let entries = fs::read_dir(runs).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            NO_RECORDED_RUNS.to_owned()
        } else {
            error.to_string()
        }
    })?;
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if !super::valid_run_id(&entry.file_name().to_string_lossy()) {
                return None;
            }
            let (row, file) = first_event(&path)?;
            let event_ts = row.get("ts_ms")?.as_u64()?;
            let start = if row.get("event")?.as_str()? == "run_start" {
                event_ts
            } else {
                // Older/partial logs may begin with another event. The trace's
                // creation time is unaffected by subsequent writes to the run.
                file.metadata()
                    .ok()?
                    .created()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(event_ts, |elapsed| elapsed.as_millis() as u64)
            };
            Some((start, path))
        })
        .max()
        .map(|(_, path)| path)
        .ok_or_else(|| NO_RECORDED_RUNS.into())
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
        if line.last() == Some(&b'\n') {
            let text =
                std::str::from_utf8(&line).map_err(|_| "Sky event log is not valid UTF-8")?;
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
        let finished = once || target.join("RESULT.json").is_file();
        if let Err(error) = std::str::from_utf8(&line)
            && (finished || error.error_len().is_some())
        {
            return Err("Sky event log is not valid UTF-8".into());
        }
        if finished {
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
    fn latest_run_reports_the_same_empty_queue_before_initialization() {
        let temp = super::super::util::TempDir::new().unwrap();
        let runs = temp.path().join("runs");
        let empty_queue = "No runs with recorded events yet.";
        assert_eq!(latest_run(&runs).unwrap_err(), empty_queue);
        assert!(!runs.exists());
        fs::create_dir(&runs).unwrap();
        assert_eq!(latest_run(&runs).unwrap_err(), empty_queue);

        let file = temp.path().join("ordinary-file");
        fs::write(&file, b"").unwrap();
        assert_ne!(latest_run(&file).unwrap_err(), empty_queue);
    }

    #[test]
    fn latest_run_orders_overlapping_tasks_by_start() {
        let temp = super::super::util::TempDir::new().unwrap();
        let old = temp.path().join(format!("run-{:032x}", 2));
        let new = temp.path().join(format!("run-{:032x}", 1));
        for (path, start) in [(&old, 70_000), (&new, 90_000)] {
            fs::create_dir(path).unwrap();
            fs::write(
                path.join("events.jsonl"),
                format!("{{\"event\":\"run_start\",\"ts_ms\":{start}}}\n"),
            )
            .unwrap();
        }
        fs::write(old.join("RESULT.json"), b"{}").unwrap();
        assert_eq!(latest_run(temp.path()).unwrap(), new);
    }

    #[test]
    fn capped_reader_accepts_exact_limit_and_rejects_one_more() {
        let exact = vec![b'x'; MAX_EVENT_LINE_BYTES - 1]
            .into_iter()
            .chain(*b"\n")
            .collect::<Vec<_>>();
        let mut reader = BufReader::new(exact.as_slice());
        assert_eq!(
            read_line_capped(&mut reader).unwrap().len(),
            MAX_EVENT_LINE_BYTES
        );

        let too_long = vec![b'x'; MAX_EVENT_LINE_BYTES + 1]
            .into_iter()
            .chain(*b"\n")
            .collect::<Vec<_>>();
        let mut reader = BufReader::new(too_long.as_slice());
        assert_eq!(
            read_line_capped(&mut reader).unwrap().len(),
            MAX_EVENT_LINE_BYTES + 1
        );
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
    fn follow_accepts_a_utf8_character_split_across_writes() {
        use std::io::Write;
        let temp = super::super::util::TempDir::new().unwrap();
        let run = temp.path().join("run");
        std::fs::create_dir(&run).unwrap();
        let path = run.join("events.jsonl");
        let text = "{\"event\":\"run_done\",\"text\":\"итог\"}\n".as_bytes();
        let split = text.iter().position(|&b| b >= 128).unwrap() + 1;
        std::fs::write(&path, &text[..split]).unwrap();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            std::fs::OpenOptions::new()
                .append(true)
                .open(path)
                .unwrap()
                .write_all(&text[split..])
                .unwrap();
        });
        let result = run_watch(&run, false);
        writer.join().unwrap();
        assert_eq!(result, Ok(0));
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
        assert!(run_watch(&run, true).unwrap_err().contains("line limit"));
    }
}
