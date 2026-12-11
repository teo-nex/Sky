// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{INVALID_ARGUMENTS, Ipv4Addr, Ipv6Addr, UiKind};

pub(super) fn valid_id(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    s.bytes()
        .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b':'))
}

pub(super) fn validate_destination(kind: UiKind, d: &str) -> Result<(), &'static str> {
    if d.is_empty() || d.len() > 2048 {
        return Err(INVALID_ARGUMENTS);
    }
    match kind {
        UiKind::Computer => {
            for b in d.bytes() {
                if b <= 0x20 || b == 0x7f || b == b'*' || b == b'?' || b == b'/' || b == b'\\' {
                    return Err(INVALID_ARGUMENTS);
                }
            }
            if d.contains("://") {
                return Err(INVALID_ARGUMENTS);
            }
            Ok(())
        }
        UiKind::Browser => validate_browser_url(d),
    }
}

fn validate_browser_url(u: &str) -> Result<(), &'static str> {
    for b in u.bytes() {
        if b <= 0x20 || b == 0x7f || b == b'\\' || b == b'*' || b == b'?' || b == b'#' {
            return Err(INVALID_ARGUMENTS);
        }
    }
    let rest = if let Some(r) = u.strip_prefix("http://") {
        r
    } else if let Some(r) = u.strip_prefix("https://") {
        r
    } else {
        return Err(INVALID_ARGUMENTS);
    };
    let (authority, _path) = match rest.split_once('/') {
        Some((auth, path)) => (auth, Some(path)),
        None => match rest.split_once('?') {
            Some((auth, _)) => (auth, None),
            None => (rest, None),
        },
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(INVALID_ARGUMENTS);
    }
    let (host_str, port_opt) = if authority.starts_with('[') {
        let close = authority.find(']').ok_or(INVALID_ARGUMENTS)?;
        let ip_inner = &authority[1..close];
        let after_bracket = &authority[close + 1..];
        if after_bracket.is_empty() {
            (ip_inner, None)
        } else if let Some(port_s) = after_bracket.strip_prefix(':') {
            (ip_inner, Some(port_s))
        } else {
            return Err(INVALID_ARGUMENTS);
        }
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if let Some(p) = port_opt {
        if p.is_empty() || p.len() > 10 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(INVALID_ARGUMENTS);
        }
        match p.parse::<u32>() {
            Ok(v) if (1..=65535).contains(&v) => {}
            _ => return Err(INVALID_ARGUMENTS),
        }
    }
    if authority.starts_with('[') {
        if host_str.parse::<Ipv6Addr>().is_err() {
            return Err(INVALID_ARGUMENTS);
        }
    } else if host_str.parse::<Ipv4Addr>().is_ok() {
        // Valid IPv4
    } else {
        if host_str.is_empty() {
            return Err(INVALID_ARGUMENTS);
        }
        for label in host_str.split('.') {
            if label.is_empty() {
                return Err(INVALID_ARGUMENTS);
            }
            let bytes = label.as_bytes();
            if bytes.first() == Some(&b'-') || bytes.last() == Some(&b'-') {
                return Err(INVALID_ARGUMENTS);
            }
            if !bytes
                .iter()
                .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-'))
            {
                return Err(INVALID_ARGUMENTS);
            }
        }
    }
    Ok(())
}

pub(super) fn parse_lexical_u64(s: &str) -> Result<u64, &'static str> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID_ARGUMENTS);
    }
    if s.len() > 1 && s.starts_with('0') {
        return Err(INVALID_ARGUMENTS);
    }
    let val: u64 = s.parse().map_err(|_| INVALID_ARGUMENTS)?;
    if val == 0 {
        return Err(INVALID_ARGUMENTS);
    }
    Ok(val)
}
