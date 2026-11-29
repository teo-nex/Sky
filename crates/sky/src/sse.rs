// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

// Bounded byte-stream SSE decoder with strict truncation/poison semantics.

pub const MAX_CUMULATIVE_BYTES: usize = 16_777_216; // 16 MB
pub const MAX_LINE_BYTES: usize = 256_000;
pub const MAX_DATA_BYTES: usize = 256_000;
pub const MAX_EVENT_NAME_CHARS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub event: Option<String>,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BomState {
    Pending(Vec<u8>),
    Done,
}

pub struct Decoder {
    line_buf: Vec<u8>,
    pending_cr: bool,
    has_data: bool,
    current_data: String,
    current_event: Option<String>,
    cumulative_bytes: usize,
    bom_state: BomState,
    poisoned: bool,
    finished: bool,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder {
            line_buf: Vec::new(),
            pending_cr: false,
            has_data: false,
            current_data: String::new(),
            current_event: None,
            cumulative_bytes: 0,
            bom_state: BomState::Pending(Vec::new()),
            poisoned: false,
            finished: false,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Event>, String> {
        if self.poisoned {
            return Err("DECODER_POISONED".to_string());
        }
        if self.finished {
            return Err("DECODER_FINISHED".to_string());
        }

        // Reject oversized chunks before any buffer allocation
        if self.cumulative_bytes.saturating_add(bytes.len()) > MAX_CUMULATIVE_BYTES {
            self.poisoned = true;
            return Err("CUMULATIVE_LIMIT_EXCEEDED".to_string());
        }
        self.cumulative_bytes += bytes.len();

        let mut events = Vec::new();
        let mut idx = 0;

        // Stream start BOM handling
        if let BomState::Pending(ref mut pending) = self.bom_state {
            const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
            while idx < bytes.len() {
                let b = bytes[idx];
                let expected = BOM[pending.len()];
                if b == expected {
                    pending.push(b);
                    idx += 1;
                    if pending.len() == 3 {
                        self.bom_state = BomState::Done;
                        break;
                    }
                } else {
                    let prefix = std::mem::take(pending);
                    self.bom_state = BomState::Done;
                    for p in prefix {
                        if let Err(err) = self.process_byte(p, &mut events) {
                            self.poisoned = true;
                            return Err(err);
                        }
                    }
                    break;
                }
            }
        }

        // Bulk scan: complete lines are dispatched straight from the input
        // slice; only a line split across chunks (or a CR split from its LF)
        // pays a copy into line_buf. Boundary, limit, poison and CR/LF
        // semantics are exactly those of process_byte: LINE_LIMIT_EXCEEDED
        // poisons at the same byte, a bare CR errors identically, CR itself
        // never dispatches (dispatch happens on the LF that follows it), and
        // pending_cr consumes one byte at a time.
        while idx < bytes.len() {
            if self.pending_cr {
                let b = bytes[idx];
                idx += 1;
                if let Err(err) = self.process_byte(b, &mut events) {
                    self.poisoned = true;
                    return Err(err);
                }
                continue;
            }
            let window = &bytes[idx..];
            let split = window.iter().position(|&b| b == b'\n' || b == b'\r');
            let end = split.unwrap_or(window.len());
            let borrowed = self.line_buf.is_empty()
                && end > 0
                && match split {
                    Some(i) if window[i] == b'\n' => true,
                    Some(_) => end + 1 < window.len() && window[end + 1] == b'\n',
                    None => false,
                };
            if !borrowed && end > 0 {
                let allowed = MAX_LINE_BYTES - self.line_buf.len();
                if end > allowed {
                    self.line_buf.extend_from_slice(&window[..allowed]);
                    self.poisoned = true;
                    return Err("LINE_LIMIT_EXCEEDED".to_string());
                }
                self.line_buf.extend_from_slice(&window[..end]);
            }
            let Some(term_at) = split else {
                idx += end;
                continue;
            };
            // Same limit boundary as per-byte pushing: a line of exactly
            // MAX_LINE_BYTES dispatches, one byte more errors first.
            if borrowed && end > MAX_LINE_BYTES {
                self.poisoned = true;
                return Err("LINE_LIMIT_EXCEEDED".to_string());
            }
            match window[term_at] {
                b'\n' => {
                    if borrowed {
                        if let Err(err) = self.dispatch_line_bytes(&window[..end], &mut events) {
                            self.poisoned = true;
                            return Err(err);
                        }
                    } else if let Err(err) = self.dispatch_line(&mut events) {
                        self.poisoned = true;
                        return Err(err);
                    }
                    idx += end + 1;
                }
                _ => {
                    if borrowed {
                        // Complete CRLF line inside the chunk: dispatch
                        // borrowed and consume both terminator bytes.
                        if let Err(err) = self.dispatch_line_bytes(&window[..end], &mut events) {
                            self.poisoned = true;
                            return Err(err);
                        }
                        idx += end + 2;
                    } else {
                        // CR not pairable inside this chunk: buffer the split
                        // line and keep per-byte pending_cr handling.
                        self.pending_cr = true;
                        idx += end + 1;
                    }
                }
            }
        }

        Ok(events)
    }

    fn process_byte(&mut self, b: u8, events: &mut Vec<Event>) -> Result<(), String> {
        if self.pending_cr {
            self.pending_cr = false;
            if b == b'\n' {
                self.dispatch_line(events)?;
                return Ok(());
            } else {
                return Err("BARE_CR_UNSUPPORTED".to_string());
            }
        }

        if b == b'\r' {
            self.pending_cr = true;
            Ok(())
        } else if b == b'\n' {
            self.dispatch_line(events)
        } else {
            if self.line_buf.len() >= MAX_LINE_BYTES {
                return Err("LINE_LIMIT_EXCEEDED".to_string());
            }
            self.line_buf.push(b);
            Ok(())
        }
    }

    fn dispatch_line(&mut self, events: &mut Vec<Event>) -> Result<(), String> {
        let mut line = std::mem::take(&mut self.line_buf);
        let result = self.dispatch_line_bytes(&line, events);
        line.clear();
        self.line_buf = line;
        result
    }

    fn dispatch_line_bytes(&mut self, line_bytes: &[u8], events: &mut Vec<Event>) -> Result<(), String> {
        let line_str = match std::str::from_utf8(line_bytes) {
            Ok(s) => s,
            Err(_) => return Err("INVALID_UTF8".to_string()),
        };

        if line_str.is_empty() {
            if self.has_data {
                events.push(Event {
                    event: self.current_event.take(),
                    data: std::mem::take(&mut self.current_data),
                });
                self.has_data = false;
            } else {
                self.current_event = None;
            }
        } else if line_str.starts_with(':') {
            // comment line: ignored
        } else {
            let (field, value) = if let Some((f, v)) = line_str.split_once(':') {
                let v = if let Some(stripped) = v.strip_prefix(' ') {
                    stripped
                } else {
                    v
                };
                (f, v)
            } else {
                (line_str, "")
            };

            match field {
                "data" => {
                    if !self.has_data {
                        self.has_data = true;
                        self.current_data.clear();
                        if value.len() > MAX_DATA_BYTES {
                            return Err("DATA_LIMIT_EXCEEDED".to_string());
                        }
                        self.current_data.push_str(value);
                    } else {
                        let new_len = self.current_data.len() + 1 + value.len();
                        if new_len > MAX_DATA_BYTES {
                            return Err("DATA_LIMIT_EXCEEDED".to_string());
                        }
                        self.current_data.push('\n');
                        self.current_data.push_str(value);
                    }
                }
                "event" => {
                    if value.chars().count() > MAX_EVENT_NAME_CHARS {
                        return Err("EVENT_NAME_LIMIT_EXCEEDED".to_string());
                    }
                    self.current_event = Some(value.to_string());
                }
                _ => {
                    // id, retry, and unknown fields ignored
                }
            }
        }

        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if self.poisoned {
            return Err("DECODER_POISONED".to_string());
        }
        if self.finished {
            return Ok(());
        }

        if let BomState::Pending(ref pending) = self.bom_state {
            if !pending.is_empty() {
                self.poisoned = true;
                return Err("STREAM_TRUNCATED".to_string());
            }
        }

        if !self.line_buf.is_empty() || self.pending_cr || self.has_data || self.current_event.is_some() {
            self.poisoned = true;
            return Err("STREAM_TRUNCATED".to_string());
        }

        self.finished = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_event() {
        let mut decoder = Decoder::new();
        let evs = decoder.push(b"data: hello world\n\n").unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "hello world");
        assert_eq!(evs[0].event, None);
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_crlf_and_multiline_data() {
        let mut decoder = Decoder::new();
        let evs = decoder.push(b"data: line1\r\ndata: line2\r\n\r\n").unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "line1\nline2");
        assert_eq!(evs[0].event, None);
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_event_name_and_comments() {
        let mut decoder = Decoder::new();
        let evs = decoder.push(b":comment\nevent: custom\ndata: payload\n\n").unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].event, Some("custom".to_string()));
        assert_eq!(evs[0].data, "payload");
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_empty_data() {
        let mut decoder = Decoder::new();
        let evs = decoder.push(b"data:\n\n").unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "");
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_event_without_data_ignored() {
        let mut decoder = Decoder::new();
        let evs = decoder.push(b"event: ping\n\n").unwrap();
        assert!(evs.is_empty());
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_bom_at_start() {
        let mut decoder = Decoder::new();
        let evs = decoder.push(b"\xEF\xBB\xBFdata: test\n\n").unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "test");
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_fragmented_byte_by_byte() {
        let mut decoder = Decoder::new();
        let input = b"\xEF\xBB\xBFevent: foo\r\ndata: bar\r\n\r\n";
        let mut all_events = Vec::new();
        for &b in input {
            let evs = decoder.push(&[b]).unwrap();
            all_events.extend(evs);
        }
        assert_eq!(all_events.len(), 1);
        assert_eq!(all_events[0].event, Some("foo".to_string()));
        assert_eq!(all_events[0].data, "bar");
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_done_event() {
        let mut decoder = Decoder::new();
        let evs = decoder.push(b"data: [DONE]\n\n").unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "[DONE]");
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn test_truncation_on_finish() {
        let mut decoder = Decoder::new();
        decoder.push(b"data: unfinished").unwrap();
        assert_eq!(decoder.finish().unwrap_err(), "STREAM_TRUNCATED");
        // poison check
        assert_eq!(decoder.push(b"\n\n").unwrap_err(), "DECODER_POISONED");
    }

    #[test]
    fn test_finished_no_further_push() {
        let mut decoder = Decoder::new();
        decoder.push(b"data: ok\n\n").unwrap();
        assert!(decoder.finish().is_ok());
        assert_eq!(decoder.push(b"data: next\n\n").unwrap_err(), "DECODER_FINISHED");
        assert!(decoder.finish().is_ok());
    }

    /// Byte-at-a-time feeding drives the decoder exactly like the original
    /// per-byte implementation (one-byte windows never borrow, pending_cr
    /// consumes through process_byte), so it is the reference semantics the
    /// bulk-scan fast paths must reproduce. Every interesting input below is
    /// replayed through many chunkings and must produce byte-identical event
    /// streams, error strings and finish() outcomes.
    #[test]
    fn test_chunked_feeding_matches_byte_at_a_time() {
        let inputs: Vec<Vec<u8>> = vec![
            b"data: hello world\n\n".to_vec(),
            b"data: line1\r\ndata: line2\r\n\r\n".to_vec(),
            b"\xEF\xBB\xBFevent: foo\r\ndata: bar\r\n\r\n".to_vec(),
            b"\xEF\xBBdata: partial-bom\n\n".to_vec(),
            b":comment\nevent: custom\ndata: payload\n\ndata: second\n\n".to_vec(),
            b"data: unfinished".to_vec(),
            b"data: bare-cr\rx\n".to_vec(),
            b"data: cr-at-end\r".to_vec(),
            b"data:\xff\xfe\n\n".to_vec(),
            b"data: a\n\r\n\n".to_vec(),
            {
                let mut v = b"data: ".to_vec();
                v.extend(std::iter::repeat(b'x').take(MAX_LINE_BYTES - 6));
                v.extend(b"\n\n");
                v
            },
            {
                let mut v = b"data: ".to_vec();
                v.extend(std::iter::repeat(b'x').take(MAX_LINE_BYTES - 5));
                v.extend(b"\n\n");
                v
            },
            {
                let mut v = Vec::new();
                v.extend(std::iter::repeat(b'y').take(MAX_LINE_BYTES + 1));
                v.extend(b"\n\n");
                v
            },
            b"event: ping\n\ndata: [DONE]\n\n".to_vec(),
        ];

        // xorshift32 for deterministic pseudo-random chunkings.
        let mut rng: u32 = 0x9E3779B9;
        let mut next_rand = move || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };

        fn run(decoder: &mut Decoder, input: &[u8], chunking: &[usize]) -> (Vec<Event>, Option<String>, Result<(), String>) {
            let mut events = Vec::new();
            let mut first_error = None;
            let mut idx = 0;
            let mut lens: Vec<usize> = chunking.to_vec();
            lens.push(usize::MAX);
            for &len in &lens {
                if idx >= input.len() {
                    break;
                }
                let end = idx.saturating_add(len).min(input.len());
                match decoder.push(&input[idx..end]) {
                    Ok(evs) => events.extend(evs),
                    Err(err) => {
                        first_error = Some(err);
                        break;
                    }
                }
                idx = end;
            }
            if first_error.is_some() {
                return (events, first_error, Err("push-poisoned".to_string()));
            }
            let fin = decoder.finish().map_err(|e| e.to_string());
            (events, first_error, fin)
        }

        fn chunkings(input_len: usize, rand: &mut dyn FnMut() -> u32) -> Vec<Vec<usize>> {
            let mut out = vec![
                vec![1],          // byte at a time: the reference semantics
                vec![input_len],  // single shot
                vec![2], vec![3], vec![5], vec![7], vec![64],
            ];
            // deterministic random chunking
            let mut random = Vec::new();
            let mut remaining = input_len;
            while remaining > 0 {
                let step = (rand() as usize % 13) + 1;
                random.push(step.min(remaining));
                remaining -= step.min(remaining);
            }
            out.push(random);
            out
        }

        for input in &inputs {
            for chunking in chunkings(input.len(), &mut next_rand) {
                let mut reference = Decoder::new();
                let reference_out = run(&mut reference, input, &vec![1]);
                let mut chunked = Decoder::new();
                let chunked_out = run(&mut chunked, input, &chunking);
                assert_eq!(
                    reference_out, chunked_out,
                    "chunking {:?} diverged on input {:?}",
                    chunking,
                    String::from_utf8_lossy(&input[..input.len().min(64)])
                );
            }
        }
    }
}
