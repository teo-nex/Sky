// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const MAX_HEADERS_BYTES: usize = 16_384;
pub const MAX_LINE_BYTES: usize = 8_192;
pub const MAX_BODY_BYTES: usize = 16_777_216;

pub const HTTP_STATUS_ERROR: &str = "HTTP_STATUS_ERROR";
pub const HTTP_TRUNCATED: &str = "HTTP_TRUNCATED";
pub const HTTP_MALFORMED: &str = "HTTP_MALFORMED";
pub const HTTP_OVERSIZE: &str = "HTTP_OVERSIZE";
pub const HTTP_POISONED: &str = "HTTP_POISONED";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    ContentLength(usize),
    Chunked,
    Eof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkState {
    Size,
    Data(usize),
    DataCrlf,
    Trailers,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Headers,
    Body,
    Complete,
    Poisoned,
}

pub struct Decoder {
    state: State,
    status: Option<u16>,
    framing: Option<Framing>,
    allow_gzip: bool,
    gzip_encoded: bool,
    turn_state: Option<String>,
    header_buf: Vec<u8>,
    headers_bytes_parsed: usize,
    body_bytes_read: usize,
    body_limit: usize,
    chunk_state: ChunkState,
    chunk_rem: usize,
    error: Option<String>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::with_limit(MAX_BODY_BYTES)
    }

    pub fn with_limit(body_limit: usize) -> Self {
        Decoder {
            state: State::Headers,
            status: None,
            framing: None,
            allow_gzip: false,
            gzip_encoded: false,
            turn_state: None,
            header_buf: Vec::new(),
            headers_bytes_parsed: 0,
            body_bytes_read: 0,
            body_limit,
            chunk_state: ChunkState::Size,
            chunk_rem: 0,
            error: None,
        }
    }

    /// Expose a gzip content coding only to callers that decode it before use.
    pub fn with_gzip_limit(limit: usize) -> Self {
        Self {
            allow_gzip: true,
            ..Self::with_limit(limit)
        }
    }

    /// Only a single bounded, visible-ASCII value from the final 200 response.
    pub fn codex_turn_state(&self) -> Option<&str> {
        self.turn_state.as_deref()
    }

    pub fn gzip_encoded(&self) -> bool {
        self.gzip_encoded
    }

    pub fn is_complete(&self) -> bool {
        self.state == State::Complete
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    fn fail<T>(&mut self, err: &str) -> Result<T, String> {
        self.state = State::Poisoned;
        let s = err.to_string();
        self.error = Some(s.clone());
        Err(s)
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        if self.state == State::Poisoned {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| HTTP_POISONED.to_string()));
        }

        if self.state == State::Complete {
            if !bytes.is_empty() {
                return self.fail(HTTP_MALFORMED);
            }
            return Ok(Vec::new());
        }

        let mut out = Vec::new();
        let mut idx = 0;

        while idx < bytes.len() {
            if self.state == State::Headers {
                let b = bytes[idx];
                idx += 1;

                if self.headers_bytes_parsed + self.header_buf.len() + 1 > MAX_HEADERS_BYTES {
                    return self.fail(HTTP_OVERSIZE);
                }
                self.header_buf.push(b);

                if self.header_buf.len() > MAX_LINE_BYTES && !self.header_buf.contains(&b'\n') {
                    return self.fail(HTTP_OVERSIZE);
                }

                if self.header_buf.ends_with(b"\r\n\r\n") {
                    self.parse_headers()?;
                    self.header_buf.clear();
                    if self.state == State::Complete {
                        if idx < bytes.len() {
                            return self.fail(HTTP_MALFORMED);
                        }
                        return Ok(out);
                    }
                }
            } else if self.state == State::Body {
                let framing = match self.framing {
                    Some(f) => f,
                    None => return self.fail(HTTP_MALFORMED),
                };

                match framing {
                    Framing::ContentLength(total_cl) => {
                        let remaining_cl = total_cl - self.body_bytes_read;
                        let available = bytes.len() - idx;
                        let to_take = available.min(remaining_cl);

                        if self.body_bytes_read + to_take > self.body_limit {
                            return self.fail(HTTP_OVERSIZE);
                        }

                        out.extend_from_slice(&bytes[idx..idx + to_take]);
                        idx += to_take;
                        self.body_bytes_read += to_take;

                        if self.body_bytes_read == total_cl {
                            self.state = State::Complete;
                            if idx < bytes.len() {
                                return self.fail(HTTP_MALFORMED);
                            }
                        }
                    }
                    Framing::Eof => {
                        let available = bytes.len() - idx;
                        if self.body_bytes_read + available > self.body_limit {
                            return self.fail(HTTP_OVERSIZE);
                        }
                        out.extend_from_slice(&bytes[idx..idx + available]);
                        self.body_bytes_read += available;
                        idx += available;
                    }
                    Framing::Chunked => match self.chunk_state {
                        ChunkState::Size => {
                            let b = bytes[idx];
                            idx += 1;

                            if self.header_buf.len() + 1 > MAX_LINE_BYTES {
                                return self.fail(HTTP_OVERSIZE);
                            }
                            self.header_buf.push(b);

                            if self.header_buf.ends_with(b"\r\n") {
                                let line = &self.header_buf[..self.header_buf.len() - 2];
                                let (size_part, ext_part) =
                                    match line.iter().position(|&c| c == b';') {
                                        Some(pos) => (&line[..pos], Some(&line[pos + 1..])),
                                        None => (line, None),
                                    };

                                if let Some(ext) = ext_part {
                                    for &eb in ext {
                                        if !is_safe_ascii_or_ht(eb) {
                                            return self.fail(HTTP_MALFORMED);
                                        }
                                    }
                                }

                                if size_part.is_empty() || size_part.len() > 16 {
                                    return self.fail(HTTP_MALFORMED);
                                }

                                let mut chunk_len: u64 = 0;
                                for &c in size_part {
                                    let val = match c {
                                        b'0'..=b'9' => (c - b'0') as u64,
                                        b'a'..=b'f' => (c - b'a' + 10) as u64,
                                        b'A'..=b'F' => (c - b'A' + 10) as u64,
                                        _ => return self.fail(HTTP_MALFORMED),
                                    };
                                    chunk_len = match chunk_len
                                        .checked_mul(16)
                                        .and_then(|v| v.checked_add(val))
                                    {
                                        Some(v) => v,
                                        None => return self.fail(HTTP_OVERSIZE),
                                    };
                                }

                                if chunk_len > self.body_limit as u64 {
                                    return self.fail(HTTP_OVERSIZE);
                                }
                                let clen = chunk_len as usize;
                                if self.body_bytes_read + clen > self.body_limit {
                                    return self.fail(HTTP_OVERSIZE);
                                }

                                self.header_buf.clear();

                                if clen == 0 {
                                    self.chunk_state = ChunkState::Trailers;
                                } else {
                                    self.chunk_rem = clen;
                                    self.chunk_state = ChunkState::Data(clen);
                                }
                            }
                        }
                        ChunkState::Data(_) => {
                            let available = bytes.len() - idx;
                            let to_take = available.min(self.chunk_rem);

                            out.extend_from_slice(&bytes[idx..idx + to_take]);
                            idx += to_take;
                            self.chunk_rem -= to_take;
                            self.body_bytes_read += to_take;

                            if self.chunk_rem == 0 {
                                self.chunk_state = ChunkState::DataCrlf;
                            }
                        }
                        ChunkState::DataCrlf => {
                            let b = bytes[idx];
                            idx += 1;
                            self.header_buf.push(b);
                            if self.header_buf.len() == 2 {
                                if self.header_buf != b"\r\n" {
                                    return self.fail(HTTP_MALFORMED);
                                }
                                self.header_buf.clear();
                                self.chunk_state = ChunkState::Size;
                            }
                        }
                        ChunkState::Trailers => {
                            let b = bytes[idx];
                            idx += 1;

                            if self.headers_bytes_parsed + self.header_buf.len() + 1
                                > MAX_HEADERS_BYTES
                            {
                                return self.fail(HTTP_OVERSIZE);
                            }
                            if self.header_buf.len() + 1 > MAX_LINE_BYTES {
                                return self.fail(HTTP_OVERSIZE);
                            }
                            self.header_buf.push(b);

                            if self.header_buf.ends_with(b"\r\n") {
                                let line_len = self.header_buf.len();
                                self.headers_bytes_parsed += line_len;
                                if self.header_buf == b"\r\n" {
                                    self.header_buf.clear();
                                    self.chunk_state = ChunkState::Done;
                                    self.state = State::Complete;
                                    if idx < bytes.len() {
                                        return self.fail(HTTP_MALFORMED);
                                    }
                                } else {
                                    let mut line_buf = std::mem::take(&mut self.header_buf);
                                    let line = &line_buf[..line_len - 2];
                                    let res = Self::check_trailer_line(line);
                                    line_buf.clear();
                                    self.header_buf = line_buf;
                                    if let Err(e) = res {
                                        return self.fail(&e);
                                    }
                                }
                            }
                        }
                        ChunkState::Done => {
                            return self.fail(HTTP_MALFORMED);
                        }
                    },
                }
            } else {
                return self.fail(HTTP_MALFORMED);
            }
        }

        Ok(out)
    }

    fn check_trailer_line(line: &[u8]) -> Result<(), String> {
        let colon_pos = match line.iter().position(|&b| b == b':') {
            Some(p) => p,
            None => return Err(HTTP_MALFORMED.to_string()),
        };
        let key = &line[..colon_pos];
        if key.is_empty() || !is_valid_token(key) {
            return Err(HTTP_MALFORMED.to_string());
        }
        let val = &line[colon_pos + 1..];
        for &vb in val {
            if !is_safe_ascii_or_ht(vb) {
                return Err(HTTP_MALFORMED.to_string());
            }
        }

        if key.eq_ignore_ascii_case(b"content-length")
            || key.eq_ignore_ascii_case(b"transfer-encoding")
            || key.eq_ignore_ascii_case(b"trailer")
        {
            return Err(HTTP_MALFORMED.to_string());
        }

        Ok(())
    }

    fn parse_headers(&mut self) -> Result<(), String> {
        self.headers_bytes_parsed += self.header_buf.len();

        let raw = self.header_buf.clone();
        let content = &raw[..raw.len() - 4];

        let mut lines = Vec::new();
        let mut start = 0;
        let mut i = 0;
        while i + 1 < content.len() {
            if content[i] == b'\r' && content[i + 1] == b'\n' {
                lines.push(&content[start..i]);
                start = i + 2;
                i += 2;
            } else {
                i += 1;
            }
        }
        if start <= content.len() {
            lines.push(&content[start..]);
        }

        if lines.is_empty() {
            return self.fail(HTTP_MALFORMED);
        }

        let status_line = lines[0];
        if status_line.is_empty() || status_line.len() > MAX_LINE_BYTES {
            return self.fail(HTTP_OVERSIZE);
        }

        let status_code = self.parse_status_line(status_line)?;
        let mut saw_turn_state = false;
        let mut content_encoding = None;

        let mut seen_cl = false;
        let mut cl_value: Option<usize> = None;
        let mut seen_te = false;
        let mut is_te_chunked = false;

        for &line in &lines[1..] {
            if line.len() > MAX_LINE_BYTES {
                return self.fail(HTTP_OVERSIZE);
            }
            if line.is_empty() {
                return self.fail(HTTP_MALFORMED);
            }
            if line[0] == b' ' || line[0] == b'\t' {
                return self.fail(HTTP_MALFORMED);
            }

            let colon_pos = match line.iter().position(|&b| b == b':') {
                Some(p) => p,
                None => return self.fail(HTTP_MALFORMED),
            };

            let key = &line[..colon_pos];
            if key.is_empty() || !is_valid_token(key) {
                return self.fail(HTTP_MALFORMED);
            }

            let value = &line[colon_pos + 1..];
            for &vb in value {
                if !is_safe_ascii_or_ht(vb) {
                    return self.fail(HTTP_MALFORMED);
                }
            }

            let trimmed_val = trim_sp_ht(value);

            if key.eq_ignore_ascii_case(b"x-codex-turn-state") && status_code == 200 {
                self.turn_state = if !saw_turn_state
                    && (1..=4096).contains(&trimmed_val.len())
                    && trimmed_val.iter().all(u8::is_ascii_graphic)
                {
                    std::str::from_utf8(trimmed_val).ok().map(str::to_owned)
                } else {
                    None
                };
                saw_turn_state = true;
            } else if key.eq_ignore_ascii_case(b"content-encoding") && status_code == 200 {
                if content_encoding.replace(trimmed_val).is_some() {
                    return self.fail(HTTP_MALFORMED);
                }
            } else if key.eq_ignore_ascii_case(b"content-length") {
                if seen_cl {
                    return self.fail(HTTP_MALFORMED);
                }
                seen_cl = true;

                if trimmed_val.is_empty() {
                    return self.fail(HTTP_MALFORMED);
                }
                for &b in trimmed_val {
                    if !b.is_ascii_digit() {
                        return self.fail(HTTP_MALFORMED);
                    }
                }
                let s_val = match std::str::from_utf8(trimmed_val) {
                    Ok(s) => s,
                    Err(_) => return self.fail(HTTP_MALFORMED),
                };
                let parsed_cl: usize = match s_val.parse() {
                    Ok(v) => v,
                    Err(_) => return self.fail(HTTP_OVERSIZE),
                };
                if parsed_cl > self.body_limit {
                    return self.fail(HTTP_OVERSIZE);
                }
                cl_value = Some(parsed_cl);
            } else if key.eq_ignore_ascii_case(b"transfer-encoding") {
                if seen_te {
                    return self.fail(HTTP_MALFORMED);
                }
                seen_te = true;

                if trimmed_val.eq_ignore_ascii_case(b"chunked") {
                    is_te_chunked = true;
                } else {
                    return self.fail(HTTP_MALFORMED);
                }
            }
        }

        if seen_cl && seen_te {
            return self.fail(HTTP_MALFORMED);
        }

        if (100..200).contains(&status_code) && status_code != 101 {
            // Informational responses have no body. Keep the aggregate header
            // budget and read another complete head before exposing a status.
            if seen_cl || seen_te {
                return self.fail(HTTP_MALFORMED);
            }
            return Ok(());
        }
        self.status = Some(status_code);
        if status_code != 200 {
            return self.fail(HTTP_STATUS_ERROR);
        }

        if let Some(encoding) = content_encoding {
            if self.allow_gzip && encoding.eq_ignore_ascii_case(b"gzip") {
                self.gzip_encoded = true;
            } else if !encoding.eq_ignore_ascii_case(b"identity") {
                return self.fail(HTTP_MALFORMED);
            }
        }
        if seen_te {
            if !is_te_chunked {
                return self.fail(HTTP_MALFORMED);
            }
            self.framing = Some(Framing::Chunked);
            self.state = State::Body;
        } else if let Some(cl) = cl_value {
            self.framing = Some(Framing::ContentLength(cl));
            if cl == 0 {
                self.state = State::Complete;
            } else {
                self.state = State::Body;
            }
        } else {
            self.framing = Some(Framing::Eof);
            self.state = State::Body;
        }

        Ok(())
    }

    fn parse_status_line(&mut self, line: &[u8]) -> Result<u16, String> {
        let parts: Vec<&[u8]> = line.splitn(3, |&b| b == b' ').collect();
        if parts.len() < 2 {
            return self.fail(HTTP_MALFORMED);
        }

        let proto = parts[0];
        if proto != b"HTTP/1.1" && proto != b"HTTP/1.0" {
            return self.fail(HTTP_MALFORMED);
        }

        let code_bytes = parts[1];
        if code_bytes.len() != 3 || !code_bytes.iter().all(|b| b.is_ascii_digit()) {
            return self.fail(HTTP_MALFORMED);
        }

        let code_str = match std::str::from_utf8(code_bytes) {
            Ok(s) => s,
            Err(_) => return self.fail(HTTP_MALFORMED),
        };

        let status_code: u16 = match code_str.parse() {
            Ok(c @ 100..=599) => c,
            _ => return self.fail(HTTP_MALFORMED),
        };

        if parts.len() == 3 {
            for &b in parts[2] {
                if !is_safe_ascii_or_ht(b) {
                    return self.fail(HTTP_MALFORMED);
                }
            }
        }

        Ok(status_code)
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if self.state == State::Poisoned {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| HTTP_POISONED.to_string()));
        }

        if self.state == State::Complete {
            return Ok(());
        }

        match self.state {
            State::Headers => self.fail(HTTP_TRUNCATED),
            State::Body => match self.framing {
                Some(Framing::Eof) => {
                    self.state = State::Complete;
                    Ok(())
                }
                Some(Framing::ContentLength(_)) => self.fail(HTTP_TRUNCATED),
                Some(Framing::Chunked) => self.fail(HTTP_TRUNCATED),
                None => self.fail(HTTP_TRUNCATED),
            },
            State::Poisoned => Err(self
                .error
                .clone()
                .unwrap_or_else(|| HTTP_POISONED.to_string())),
            State::Complete => Ok(()),
        }
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

fn is_valid_token(s: &[u8]) -> bool {
    s.iter().all(|&b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    })
}

fn is_safe_ascii_or_ht(b: u8) -> bool {
    b == b'\t' || (0x20..=0x7E).contains(&b)
}

fn trim_sp_ht(mut s: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = s.split_first() {
        if first == b' ' || first == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = s.split_last() {
        if last == b' ' || last == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_download_decoder_accepts_larger_artifact_headers() {
        let bytes = b"HTTP/1.1 200 OK\r\nContent-Length: 625266608\r\n\r\n";
        assert_eq!(Decoder::new().push(bytes).unwrap_err(), HTTP_OVERSIZE);
        let mut download = Decoder::with_limit(2 * 1024 * 1024 * 1024);
        assert_eq!(download.push(bytes).unwrap(), b"");
        assert_eq!(download.status(), Some(200));
    }

    #[test]
    fn explicit_body_limit_applies_to_chunked_responses() {
        let mut download = Decoder::with_limit(5);
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert!(download.push(head).unwrap().is_empty());
        assert_eq!(download.push(b"3\r\nabc\r\n").unwrap(), b"abc");
        assert_eq!(download.push(b"3\r\ndef\r\n").unwrap_err(), HTTP_OVERSIZE);
    }

    #[test]
    fn test_content_length_normal_and_fragmented() {
        let mut d = Decoder::new();
        let chunk1 = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nHe";
        let out1 = d.push(chunk1).expect("push chunk1");
        assert_eq!(out1, b"He");
        assert_eq!(d.status(), Some(200));
        assert!(!d.is_complete());

        let chunk2 = b"llo";
        let out2 = d.push(chunk2).expect("push chunk2");
        assert_eq!(out2, b"llo");
        assert!(d.is_complete());
        assert!(d.finish().is_ok());

        // Trailing byte rejection
        assert!(d.push(b"x").is_err());
    }

    #[test]
    fn informational_heads_wait_for_final_response_across_any_split() {
        let interim =
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </model>\r\n\r\n";
        let final_head = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        let wire = [interim.as_slice(), final_head.as_slice()].concat();
        for split in 0..=wire.len() {
            let mut decoder = Decoder::new();
            let mut body = decoder.push(&wire[..split]).unwrap();
            if split <= interim.len() {
                assert_eq!(decoder.status(), None);
            }
            body.extend(decoder.push(&wire[split..]).unwrap());
            decoder.finish().unwrap();
            assert_eq!(decoder.status(), Some(200));
            assert_eq!(body, b"ok");
        }
        let mut missing = Decoder::new();
        missing.push(interim).unwrap();
        assert_eq!(missing.finish().unwrap_err(), HTTP_TRUNCATED);
        let mut rejected = Decoder::new();
        rejected.push(interim).unwrap();
        assert_eq!(
            rejected
                .push(b"HTTP/1.1 429 Rate Limited\r\n\r\n")
                .unwrap_err(),
            HTTP_STATUS_ERROR
        );
        assert_eq!(rejected.status(), Some(429));
        let mut invalid = Decoder::new();
        invalid.push(interim).unwrap();
        assert_eq!(
            invalid.push(b"HTTP/1.1 600 Invalid\r\n\r\n").unwrap_err(),
            HTTP_MALFORMED
        );
        assert_eq!(invalid.status(), None);
        let mut bounded = Decoder::new();
        let repeated = interim.repeat(MAX_HEADERS_BYTES / interim.len() + 1);
        assert_eq!(bounded.push(&repeated).unwrap_err(), HTTP_OVERSIZE);
    }

    #[test]
    fn test_content_length_zero() {
        let mut d = Decoder::new();
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
        let out = d.push(resp).expect("cl 0");
        assert!(out.is_empty());
        assert!(d.is_complete());
        assert!(d.finish().is_ok());
    }

    #[test]
    fn test_eof_body() {
        let mut d = Decoder::new();
        let resp1 = b"HTTP/1.0 200 OK\r\nConnection: close\r\n\r\nData 1";
        let out1 = d.push(resp1).expect("eof chunk1");
        assert_eq!(out1, b"Data 1");
        assert!(!d.is_complete());

        let out2 = d.push(b" Data 2").expect("eof chunk2");
        assert_eq!(out2, b" Data 2");
        assert!(!d.is_complete());

        d.finish().expect("finish eof");
        assert!(d.is_complete());
    }

    #[test]
    fn test_chunked_normal_and_trailers() {
        let mut d = Decoder::new();
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(d.push(head).unwrap(), b"");
        assert!(!d.is_complete());

        assert_eq!(d.push(b"5\r\nHello\r\n").unwrap(), b"Hello");
        assert!(!d.is_complete());

        assert_eq!(d.push(b"6;ext=foo\r\n World\r\n").unwrap(), b" World");
        assert!(!d.is_complete());

        let end_chunks = b"0\r\nX-Trailer: custom\r\n\r\n";
        assert_eq!(d.push(end_chunks).unwrap(), b"");
        assert!(d.is_complete());
        assert!(d.finish().is_ok());
    }

    #[test]
    fn test_chunked_forbidden_trailers() {
        let mut d = Decoder::new();
        let head =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nContent-Length: 10\r\n\r\n";
        assert!(d.push(head).is_err());
    }

    #[test]
    fn test_status_error() {
        let mut d = Decoder::new();
        let resp = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n";
        let err = d.push(resp).unwrap_err();
        assert_eq!(err, HTTP_STATUS_ERROR);
        assert_eq!(d.status(), Some(404));
        assert!(d.push(b"").is_err());
        assert!(d.finish().is_err());
    }

    #[test]
    fn test_duplicate_content_length() {
        let mut d = Decoder::new();
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nHello";
        assert!(d.push(resp).is_err());
    }

    #[test]
    fn test_cl_and_te_conflict() {
        let mut d = Decoder::new();
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nHello\r\n0\r\n\r\n";
        assert!(d.push(resp).is_err());
    }

    #[test]
    fn test_incomplete_finish() {
        let mut d = Decoder::new();
        d.push(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nHello")
            .unwrap();
        let err = d.finish().unwrap_err();
        assert_eq!(err, HTTP_TRUNCATED);
    }
}

#[cfg(test)]
mod routing_header_tests {
    use super::*;
    #[test]
    fn ignores_interim_duplicate_oversized_or_invalid_routing_values() {
        let cases = [
            (
                "HTTP/1.1 103 Early Hints\r\nX-Codex-Turn-State: wrong\r\n\r\n".to_string(),
                "".to_string(),
            ),
            (
                String::new(),
                "X-Codex-Turn-State: A\r\nX-Codex-Turn-State: B\r\n".into(),
            ),
            (String::new(), "X-Codex-Turn-State: A B\r\n".into()),
            (
                String::new(),
                "X-Codex-Turn-State: ".to_string() + &"x".repeat(4097) + "\r\n",
            ),
        ];
        for (interim, field) in cases {
            let mut d = Decoder::new();
            let wire = format!("{interim}HTTP/1.1 200 OK\r\n{field}Content-Length: 0\r\n\r\n");
            let _ = d.push(wire.as_bytes());
            assert!(d.codex_turn_state().is_none());
        }
    }
}
