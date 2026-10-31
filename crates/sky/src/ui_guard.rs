// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::json::JsonValue;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use crate::model_client::Deadline;

pub const UI_BOUNDS_EXCEEDED: &str = "UI_BOUNDS_EXCEEDED";
pub const INVALID_ARGUMENTS: &str = "INVALID_ARGUMENTS";
pub const UI_DENIED: &str = "UI_DENIED";
pub const UI_PERMISSION_DENIED: &str = "UI_PERMISSION_DENIED";
pub const UI_STALE: &str = "UI_STALE";
pub const UI_EXPIRED: &str = "UI_EXPIRED";
pub const UI_VERIFIED: &str = "UI_VERIFIED";
pub const UI_POSTCONDITION_UNVERIFIED: &str = "UI_POSTCONDITION_UNVERIFIED";

static GLOBAL_PERMIT_SEQ: AtomicU64 = AtomicU64::new(1);
static NEVER_CANCELLED: AtomicBool = AtomicBool::new(false);

fn check_execution(cancel: &AtomicBool, deadline: Deadline) -> Result<(), &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED");
    }
    if std::time::Instant::now() >= deadline {
        return Err("BUDGET_EXHAUSTED");
    }
    Ok(())
}

fn next_global_permit_id() -> Result<u64, &'static str> {
    let mut curr = GLOBAL_PERMIT_SEQ.load(Ordering::Acquire);
    loop {
        if curr == 0 || curr == u64::MAX {
            let _ = GLOBAL_PERMIT_SEQ.compare_exchange(curr, u64::MAX, Ordering::AcqRel, Ordering::Acquire);
            return Err(UI_DENIED);
        }
        let next = curr + 1;
        match GLOBAL_PERMIT_SEQ.compare_exchange_weak(curr, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(prev) => return Ok(prev),
            Err(actual) => curr = actual,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiKind {
    Browser,
    Computer,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    kind: UiKind,
    host: String,
    surface: String,
    destination: String,
    revision: u64,
    marker: String,
    refs: Vec<String>,
}

impl Snapshot {
    pub fn new(
        kind: UiKind,
        host: &str,
        surface: &str,
        destination: &str,
        revision: u64,
        marker: &str,
        refs: &[&str],
    ) -> Result<Snapshot, &'static str> {
        if refs.len() > 128 {
            return Err(UI_BOUNDS_EXCEEDED);
        }
        if host.len() > 128 || surface.len() > 128 || destination.len() > 2048 || marker.len() > 512 {
            return Err(UI_BOUNDS_EXCEEDED);
        }
        let mut total: usize = host.len().saturating_add(surface.len())
            .saturating_add(destination.len())
            .saturating_add(marker.len());
        for r in refs {
            if r.len() > 128 {
                return Err(UI_BOUNDS_EXCEEDED);
            }
            total = total.saturating_add(r.len());
        }
        if total > 16384 {
            return Err(UI_BOUNDS_EXCEEDED);
        }
        if revision == 0 {
            return Err(INVALID_ARGUMENTS);
        }
        if !valid_id(host) || !valid_id(surface) {
            return Err(INVALID_ARGUMENTS);
        }
        validate_destination(kind, destination)?;
        for i in 0..refs.len() {
            if !valid_id(refs[i]) {
                return Err(INVALID_ARGUMENTS);
            }
            for j in 0..i {
                if refs[i] == refs[j] {
                    return Err(INVALID_ARGUMENTS);
                }
            }
        }
        Ok(Snapshot {
            kind,
            host: host.to_string(),
            surface: surface.to_string(),
            destination: destination.to_string(),
            revision,
            marker: marker.to_string(),
            refs: refs.iter().map(|s| s.to_string()).collect(),
        })
    }

    pub fn kind(&self) -> UiKind { self.kind }
    pub fn host(&self) -> &str { &self.host }
    pub fn surface(&self) -> &str { &self.surface }
    pub fn destination(&self) -> &str { &self.destination }
    pub fn revision(&self) -> u64 { self.revision }
    pub fn marker(&self) -> &str { &self.marker }
    pub fn contains_ref(&self, r: &str) -> bool {
        self.refs.iter().any(|item| item.as_str() == r)
    }
}

fn valid_id(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    s.bytes().all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b':'))
}

fn validate_destination(kind: UiKind, d: &str) -> Result<(), &'static str> {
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
            Ok(v) if (1..=65535).contains(&v) => {},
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
            if !bytes.iter().all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-')) {
                return Err(INVALID_ARGUMENTS);
            }
        }
    }
    Ok(())
}

fn parse_lexical_u64(s: &str) -> Result<u64, &'static str> {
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

#[derive(Debug, Clone)]
pub struct OperatorGrant {
    kind: UiKind,
    host: String,
    surface: String,
    destinations: Vec<String>,
    actions: Vec<String>,
    marker: String,
    expires_at: u64,
}

impl OperatorGrant {
    pub fn parse(val: &JsonValue) -> Result<Self, &'static str> {
        let pairs = match val {
            JsonValue::Object(p) => p,
            _ => return Err(INVALID_ARGUMENTS),
        };
        if pairs.len() != 7 {
            return Err(if pairs.len() > 7 { UI_BOUNDS_EXCEEDED } else { INVALID_ARGUMENTS });
        }
        let mut total_str_bytes: usize = 0;
        let mut key_mask: u8 = 0;
        for (k, v) in pairs {
            if k.len() > 64 {
                return Err(UI_BOUNDS_EXCEEDED);
            }
            match k.as_str() {
                "kind" => {
                    if (key_mask & 1) != 0 { return Err(INVALID_ARGUMENTS); }
                    key_mask |= 1;
                    match v {
                        JsonValue::String(s) => {
                            if s.len() > 64 { return Err(UI_BOUNDS_EXCEEDED); }
                            total_str_bytes = total_str_bytes.saturating_add(s.len());
                        }
                        _ => return Err(INVALID_ARGUMENTS),
                    }
                }
                "host" => {
                    if (key_mask & 2) != 0 { return Err(INVALID_ARGUMENTS); }
                    key_mask |= 2;
                    match v {
                        JsonValue::String(s) => {
                            if s.len() > 128 { return Err(UI_BOUNDS_EXCEEDED); }
                            total_str_bytes = total_str_bytes.saturating_add(s.len());
                        }
                        _ => return Err(INVALID_ARGUMENTS),
                    }
                }
                "surface" => {
                    if (key_mask & 4) != 0 { return Err(INVALID_ARGUMENTS); }
                    key_mask |= 4;
                    match v {
                        JsonValue::String(s) => {
                            if s.len() > 128 { return Err(UI_BOUNDS_EXCEEDED); }
                            total_str_bytes = total_str_bytes.saturating_add(s.len());
                        }
                        _ => return Err(INVALID_ARGUMENTS),
                    }
                }
                "destinations" => {
                    if (key_mask & 8) != 0 { return Err(INVALID_ARGUMENTS); }
                    key_mask |= 8;
                    match v {
                        JsonValue::Array(arr) => {
                            if arr.is_empty() { return Err(INVALID_ARGUMENTS); }
                            if arr.len() > 16 { return Err(UI_BOUNDS_EXCEEDED); }
                            for item in arr {
                                match item {
                                    JsonValue::String(s) => {
                                        if s.len() > 2048 { return Err(UI_BOUNDS_EXCEEDED); }
                                        total_str_bytes = total_str_bytes.saturating_add(s.len());
                                    }
                                    _ => return Err(INVALID_ARGUMENTS),
                                }
                            }
                        }
                        _ => return Err(INVALID_ARGUMENTS),
                    }
                }
                "actions" => {
                    if (key_mask & 16) != 0 { return Err(INVALID_ARGUMENTS); }
                    key_mask |= 16;
                    match v {
                        JsonValue::Array(arr) => {
                            if arr.is_empty() { return Err(INVALID_ARGUMENTS); }
                            if arr.len() > 2 { return Err(UI_BOUNDS_EXCEEDED); }
                            for item in arr {
                                match item {
                                    JsonValue::String(s) => {
                                        if s.len() > 64 { return Err(UI_BOUNDS_EXCEEDED); }
                                        total_str_bytes = total_str_bytes.saturating_add(s.len());
                                    }
                                    _ => return Err(INVALID_ARGUMENTS),
                                }
                            }
                        }
                        _ => return Err(INVALID_ARGUMENTS),
                    }
                }
                "marker" => {
                    if (key_mask & 32) != 0 { return Err(INVALID_ARGUMENTS); }
                    key_mask |= 32;
                    match v {
                        JsonValue::String(s) => {
                            if s.len() > 512 { return Err(UI_BOUNDS_EXCEEDED); }
                            total_str_bytes = total_str_bytes.saturating_add(s.len());
                        }
                        _ => return Err(INVALID_ARGUMENTS),
                    }
                }
                "expires_at" => {
                    if (key_mask & 64) != 0 { return Err(INVALID_ARGUMENTS); }
                    key_mask |= 64;
                    match v {
                        JsonValue::Number(s) => {
                            if s.len() > 20 { return Err(UI_BOUNDS_EXCEEDED); }
                        }
                        _ => return Err(INVALID_ARGUMENTS),
                    }
                }
                _ => return Err(INVALID_ARGUMENTS),
            }
        }
        if key_mask != 127 {
            return Err(INVALID_ARGUMENTS);
        }
        if total_str_bytes > 16384 {
            return Err(UI_BOUNDS_EXCEEDED);
        }

        let mut kind_opt = None;
        let mut host_opt = None;
        let mut surface_opt = None;
        let mut dests_opt = None;
        let mut acts_opt = None;
        let mut marker_opt = None;
        let mut exp_opt = None;

        for (k, v) in pairs {
            match k.as_str() {
                "kind" => {
                    let s = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
                    let k_val = match s {
                        "browser" => UiKind::Browser,
                        "computer" => UiKind::Computer,
                        _ => return Err(INVALID_ARGUMENTS),
                    };
                    kind_opt = Some(k_val);
                }
                "host" => {
                    let s = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
                    if !valid_id(s) { return Err(INVALID_ARGUMENTS); }
                    host_opt = Some(s);
                }
                "surface" => {
                    let s = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
                    if !valid_id(s) { return Err(INVALID_ARGUMENTS); }
                    surface_opt = Some(s);
                }
                "destinations" => {
                    let arr = match v { JsonValue::Array(a) => a, _ => unreachable!() };
                    dests_opt = Some(arr);
                }
                "actions" => {
                    let arr = match v { JsonValue::Array(a) => a, _ => unreachable!() };
                    acts_opt = Some(arr);
                }
                "marker" => {
                    let s = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
                    marker_opt = Some(s);
                }
                "expires_at" => {
                    let s = match v { JsonValue::Number(s) => s.as_str(), _ => unreachable!() };
                    let exp = parse_lexical_u64(s)?;
                    exp_opt = Some(exp);
                }
                _ => unreachable!(),
            }
        }

        let kind = kind_opt.unwrap();
        let host = host_opt.unwrap();
        let surface = surface_opt.unwrap();
        let dests_arr = dests_opt.unwrap();
        let acts_arr = acts_opt.unwrap();
        let marker = marker_opt.unwrap();
        let expires_at = exp_opt.unwrap();

        for i in 0..dests_arr.len() {
            let d = match &dests_arr[i] { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
            validate_destination(kind, d)?;
            for j in 0..i {
                let prev = match &dests_arr[j] { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
                if d == prev {
                    return Err(INVALID_ARGUMENTS);
                }
            }
        }

        for i in 0..acts_arr.len() {
            let a = match &acts_arr[i] { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
            if a != "click" && a != "set_value" {
                return Err(INVALID_ARGUMENTS);
            }
            for j in 0..i {
                let prev = match &acts_arr[j] { JsonValue::String(s) => s.as_str(), _ => unreachable!() };
                if a == prev {
                    return Err(INVALID_ARGUMENTS);
                }
            }
        }

        Ok(OperatorGrant {
            kind,
            host: host.to_string(),
            surface: surface.to_string(),
            destinations: dests_arr.iter().map(|item| match item { JsonValue::String(s) => s.clone(), _ => unreachable!() }).collect(),
            actions: acts_arr.iter().map(|item| match item { JsonValue::String(s) => s.clone(), _ => unreachable!() }).collect(),
            marker: marker.to_string(),
            expires_at,
        })
    }
}

pub trait Adapter {
    fn observe(&mut self, kind: UiKind, host: &str, surface: &str) -> Result<Snapshot, &'static str>;
    fn act(&mut self, kind: UiKind, host: &str, surface: &str, reference: &str, action: &str, value: Option<&str>) -> Result<bool, &'static str>;

    // Existing adapters remain source-compatible. A blocking backend must override
    // these methods to observe cancellation during its own IO, as BridgeAdapter does.
    fn observe_until(&mut self, kind: UiKind, host: &str, surface: &str,
        cancel: &AtomicBool, deadline: Deadline) -> Result<Snapshot, &'static str> {
        check_execution(cancel, deadline)?;
        let result = self.observe(kind, host, surface);
        check_execution(cancel, deadline)?;
        result
    }

    fn act_until(&mut self, kind: UiKind, host: &str, surface: &str, reference: &str,
        action: &str, value: Option<&str>, cancel: &AtomicBool, deadline: Deadline) -> Result<bool, &'static str> {
        check_execution(cancel, deadline)?;
        let result = self.act(kind, host, surface, reference, action, value);
        check_execution(cancel, deadline)?;
        result
    }
}

struct BoundedAdapter<'a> {
    inner: &'a mut dyn Adapter,
    cancel: &'a AtomicBool,
    deadline: Deadline,
}

impl Adapter for BoundedAdapter<'_> {
    fn observe(&mut self, kind: UiKind, host: &str, surface: &str) -> Result<Snapshot, &'static str> {
        self.inner.observe_until(kind, host, surface, self.cancel, self.deadline)
    }
    fn act(&mut self, kind: UiKind, host: &str, surface: &str, reference: &str,
        action: &str, value: Option<&str>) -> Result<bool, &'static str> {
        self.inner.act_until(kind, host, surface, reference, action, value, self.cancel, self.deadline)
    }
}

pub struct Outcome {
    pub clicked: bool,
    pub verified: bool,
    pub code: &'static str,
}

struct ParsedArgs<'a> {
    host: &'a str,
    surface: &'a str,
    revision: u64,
    reference: &'a str,
    action: &'a str,
    destination: &'a str,
    value: Option<&'a str>,
}

fn parse_validate_args<'a>(args: &'a JsonValue) -> Result<ParsedArgs<'a>, &'static str> {
    let pairs = match args {
        JsonValue::Object(p) => p,
        _ => return Err(INVALID_ARGUMENTS),
    };
    if pairs.len() < 6 {
        return Err(INVALID_ARGUMENTS);
    }
    if pairs.len() > 7 {
        return Err(UI_BOUNDS_EXCEEDED);
    }

    let mut key_mask: u8 = 0;
    for (k, v) in pairs {
        if k.len() > 64 {
            return Err(UI_BOUNDS_EXCEEDED);
        }
        match k.as_str() {
            "host" => {
                if (key_mask & 1) != 0 { return Err(INVALID_ARGUMENTS); }
                key_mask |= 1;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 { return Err(UI_BOUNDS_EXCEEDED); }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "surface" => {
                if (key_mask & 2) != 0 { return Err(INVALID_ARGUMENTS); }
                key_mask |= 2;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 { return Err(UI_BOUNDS_EXCEEDED); }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "revision" => {
                if (key_mask & 4) != 0 { return Err(INVALID_ARGUMENTS); }
                key_mask |= 4;
                match v {
                    JsonValue::Number(s) => {
                        if s.len() > 20 { return Err(UI_BOUNDS_EXCEEDED); }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "ref" => {
                if (key_mask & 8) != 0 { return Err(INVALID_ARGUMENTS); }
                key_mask |= 8;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 { return Err(UI_BOUNDS_EXCEEDED); }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "action" => {
                if (key_mask & 16) != 0 { return Err(INVALID_ARGUMENTS); }
                key_mask |= 16;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 64 { return Err(UI_BOUNDS_EXCEEDED); }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "destination" => {
                if (key_mask & 32) != 0 { return Err(INVALID_ARGUMENTS); }
                key_mask |= 32;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 2048 { return Err(UI_BOUNDS_EXCEEDED); }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "value" => {
                if (key_mask & 64) != 0 { return Err(INVALID_ARGUMENTS); }
                key_mask |= 64;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 4096 { return Err(UI_BOUNDS_EXCEEDED); }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            _ => return Err(INVALID_ARGUMENTS),
        }
    }

    if (key_mask & 63) != 63 {
        return Err(INVALID_ARGUMENTS);
    }

    let mut host = "";
    let mut surface = "";
    let mut rev_str = "";
    let mut reference = "";
    let mut action = "";
    let mut destination = "";
    let mut value = None;

    for (k, v) in pairs {
        match k.as_str() {
            "host" => host = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() },
            "surface" => surface = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() },
            "revision" => rev_str = match v { JsonValue::Number(s) => s.as_str(), _ => unreachable!() },
            "ref" => reference = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() },
            "action" => action = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() },
            "destination" => destination = match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() },
            "value" => value = Some(match v { JsonValue::String(s) => s.as_str(), _ => unreachable!() }),
            _ => unreachable!(),
        }
    }

    if !valid_id(host) || !valid_id(surface) || !valid_id(reference) {
        return Err(INVALID_ARGUMENTS);
    }
    let revision = parse_lexical_u64(rev_str)?;

    if action == "click" {
        if value.is_some() {
            return Err(INVALID_ARGUMENTS);
        }
    } else if action == "set_value" {
        match value {
            Some(v) if !v.is_empty() => {},
            _ => return Err(INVALID_ARGUMENTS),
        }
    } else {
        return Err(INVALID_ARGUMENTS);
    }

    Ok(ParsedArgs {
        host,
        surface,
        revision,
        reference,
        action,
        destination,
        value,
    })
}

#[derive(Clone)]
struct BoundPermit {
    id: u64,
    kind: UiKind,
    host: String,
    surface: String,
    initial_destination: String,
    initial_revision: u64,
    initial_marker: String,
    target_destination: String,
    reference: String,
    action: String,
    value: Option<String>,
    post_marker: String,
    expires_at: u64,
}

pub struct Guard {
    grant: Option<OperatorGrant>,
    snapshot: Option<Snapshot>,
    permits: Vec<BoundPermit>,
}

impl Guard {
    pub fn new(grant: Option<OperatorGrant>) -> Self {
        Guard {
            grant,
            snapshot: None,
            permits: Vec::new(),
        }
    }

    pub fn observe(&mut self, snapshot: Snapshot) -> Result<(), &'static str> {
        let grant = match &self.grant {
            Some(g) => g,
            None => return Err(UI_DENIED),
        };
        if snapshot.kind != grant.kind || snapshot.host != grant.host || snapshot.surface != grant.surface {
            return Err(UI_DENIED);
        }
        self.permits.clear();
        self.snapshot = Some(snapshot);
        Ok(())
    }

    pub fn authorize(&mut self, kind: UiKind, args: &JsonValue, now: u64) -> Result<u64, &'static str> {
        let parsed = parse_validate_args(args)?;
        validate_destination(kind, parsed.destination)?;

        if self.permits.len() >= 16 {
            return Err(UI_BOUNDS_EXCEEDED);
        }

        let grant = match &self.grant {
            Some(g) => g,
            None => return Err(UI_DENIED),
        };

        if now >= grant.expires_at {
            return Err(UI_EXPIRED);
        }

        let snap = match &self.snapshot {
            Some(s) => s,
            None => return Err(UI_DENIED),
        };

        if snap.kind != kind || snap.host != parsed.host || snap.surface != parsed.surface {
            return Err(UI_DENIED);
        }
        if grant.kind != kind || grant.host != parsed.host || grant.surface != parsed.surface {
            return Err(UI_DENIED);
        }
        if !grant.actions.iter().any(|a| a == parsed.action) {
            return Err(UI_DENIED);
        }
        if !grant.destinations.iter().any(|d| d == parsed.destination) {
            return Err(UI_DENIED);
        }
        if !snap.contains_ref(parsed.reference) {
            return Err(UI_DENIED);
        }
        if parsed.revision != snap.revision {
            return Err(UI_STALE);
        }

        let permit_id = next_global_permit_id()?;

        self.permits.push(BoundPermit {
            id: permit_id,
            kind,
            host: parsed.host.to_string(),
            surface: parsed.surface.to_string(),
            initial_destination: snap.destination.clone(),
            initial_revision: snap.revision,
            initial_marker: snap.marker.clone(),
            target_destination: parsed.destination.to_string(),
            reference: parsed.reference.to_string(),
            action: parsed.action.to_string(),
            value: parsed.value.map(|v| v.to_string()),
            post_marker: grant.marker.clone(),
            expires_at: grant.expires_at,
        });

        Ok(permit_id)
    }

    pub fn execute(
        &mut self,
        permit: u64,
        kind: UiKind,
        args: &JsonValue,
        now: u64,
        adapter: &mut dyn Adapter,
    ) -> Result<Outcome, &'static str> {
        let parsed = parse_validate_args(args)?;
        validate_destination(kind, parsed.destination)?;

        let permit_idx = self.permits.iter().position(|p| p.id == permit).ok_or(UI_PERMISSION_DENIED)?;
        let bound = &self.permits[permit_idx];

        if now >= bound.expires_at {
            return Err(UI_EXPIRED);
        }

        if bound.kind != kind
            || bound.host != parsed.host
            || bound.surface != parsed.surface
            || bound.initial_revision != parsed.revision
            || bound.reference != parsed.reference
            || bound.action != parsed.action
            || bound.target_destination != parsed.destination
            || bound.value.as_deref() != parsed.value
        {
            return Err(UI_DENIED);
        }

        let snap = match &self.snapshot {
            Some(s) => s,
            None => return Err(UI_DENIED),
        };

        if snap.kind != bound.kind
            || snap.host != bound.host
            || snap.surface != bound.surface
            || snap.destination != bound.initial_destination
            || snap.revision != bound.initial_revision
            || snap.marker != bound.initial_marker
        {
            return Err(UI_DENIED);
        }

        let bound = self.permits.swap_remove(permit_idx);

        let pre_snap = adapter.observe(bound.kind, &bound.host, &bound.surface)?;
        if pre_snap.kind != bound.kind || pre_snap.host != bound.host || pre_snap.surface != bound.surface {
            return Err(UI_DENIED);
        }
        if pre_snap.revision != bound.initial_revision {
            return Err(UI_STALE);
        }
        if pre_snap.destination != bound.initial_destination
            || pre_snap.marker != bound.initial_marker
            || !pre_snap.contains_ref(&bound.reference)
        {
            return Err(UI_DENIED);
        }

        let act_res = adapter.act(
            bound.kind,
            &bound.host,
            &bound.surface,
            &bound.reference,
            &bound.action,
            bound.value.as_deref(),
        );

        let act_bool = match act_res {
            Ok(b) => b,
            Err(e) => return Err(e),
        };

        let post_res = adapter.observe(bound.kind, &bound.host, &bound.surface);

        if !act_bool {
            return Ok(Outcome {
                clicked: false,
                verified: false,
                code: UI_POSTCONDITION_UNVERIFIED,
            });
        }

        match post_res {
            Ok(post_snap) => {
                if post_snap.kind == bound.kind
                    && post_snap.host == bound.host
                    && post_snap.surface == bound.surface
                    && post_snap.revision > bound.initial_revision
                    && post_snap.destination == bound.target_destination
                    && post_snap.marker == bound.post_marker
                {
                    Ok(Outcome {
                        clicked: true,
                        verified: true,
                        code: UI_VERIFIED,
                    })
                } else {
                    Ok(Outcome {
                        clicked: true,
                        verified: false,
                        code: UI_POSTCONDITION_UNVERIFIED,
                    })
                }
            }
            Err(_) => {
                Ok(Outcome {
                    clicked: true,
                    verified: false,
                    code: UI_POSTCONDITION_UNVERIFIED,
                })
            }
        }
    }

    pub fn execute_until(&mut self, permit: u64, kind: UiKind, args: &JsonValue,
        now: u64, adapter: &mut dyn Adapter, cancel: &AtomicBool, deadline: Deadline) -> Result<Outcome, &'static str> {
        check_execution(cancel, deadline)?;
        let result = self.execute(permit, kind, args, now,
            &mut BoundedAdapter { inner: adapter, cancel, deadline });
        check_execution(cancel, deadline)?;
        result
    }
}

pub fn dispatch_unavailable(id: &str, kind: UiKind, args: &crate::json::JsonValue) -> crate::json::JsonValue {
    let parsed = match parse_validate_args(args) {
        Ok(p) => p,
        Err(code) => return crate::tool_protocol::error_response(Some(id), code),
    };
    if let Err(code) = validate_destination(kind, parsed.destination) {
        return crate::tool_protocol::error_response(Some(id), code);
    }
    crate::tool_protocol::error_response(Some(id), "UI_BACKEND_UNAVAILABLE")
}

pub const UI_OBSERVED: &str = "UI_OBSERVED";

pub struct UiSlot {
    grant: OperatorGrant,
    guard: Guard,
    adapter: Box<dyn Adapter>,
}

pub struct UiTools {
    browser: Option<UiSlot>,
    computer: Option<UiSlot>,
}

fn whitelist_code(code: &'static str) -> &'static str {
    match code {
        UI_BOUNDS_EXCEEDED | INVALID_ARGUMENTS | UI_DENIED | UI_PERMISSION_DENIED | UI_STALE | UI_EXPIRED | UI_VERIFIED | UI_POSTCONDITION_UNVERIFIED | UI_OBSERVED | "UI_BACKEND_UNAVAILABLE" | "CANCELLED" | "BUDGET_EXHAUSTED" => code,
        _ => UI_PERMISSION_DENIED,
    }
}

pub fn validate_tool_arguments(kind: UiKind, args: &JsonValue) -> Result<(), &'static str> {
    if let JsonValue::Object(pairs) = args {
        let is_observe = pairs.iter().any(|(k, v)| k == "action" && v.as_str() == Some("observe"));
        if is_observe {
            if pairs.len() != 3 {
                return Err(INVALID_ARGUMENTS);
            }
            let mut seen_action = false;
            let mut seen_host = false;
            let mut seen_surface = false;
            for (k, v) in pairs {
                match k.as_str() {
                    "action" => {
                        if seen_action || v.as_str() != Some("observe") {
                            return Err(INVALID_ARGUMENTS);
                        }
                        seen_action = true;
                    }
                    "host" => {
                        if seen_host {
                            return Err(INVALID_ARGUMENTS);
                        }
                        let s = v.as_str().ok_or(INVALID_ARGUMENTS)?;
                        if !valid_id(s) {
                            return Err(INVALID_ARGUMENTS);
                        }
                        seen_host = true;
                    }
                    "surface" => {
                        if seen_surface {
                            return Err(INVALID_ARGUMENTS);
                        }
                        let s = v.as_str().ok_or(INVALID_ARGUMENTS)?;
                        if !valid_id(s) {
                            return Err(INVALID_ARGUMENTS);
                        }
                        seen_surface = true;
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            if seen_action && seen_host && seen_surface {
                return Ok(());
            } else {
                return Err(INVALID_ARGUMENTS);
            }
        }
    }
    let parsed = parse_validate_args(args)?;
    validate_destination(kind, parsed.destination)?;
    Ok(())
}

impl UiTools {
    pub fn new() -> Self {
        Self {
            browser: None,
            computer: None,
        }
    }

    pub fn enabled(&self, kind: UiKind) -> bool {
        match kind {
            UiKind::Browser => self.browser.is_some(),
            UiKind::Computer => self.computer.is_some(),
        }
    }

    pub fn attach(&mut self, kind: UiKind, grant: OperatorGrant, adapter: Box<dyn Adapter>) -> Result<(), &'static str> {
        if grant.kind != kind {
            return Err(UI_DENIED);
        }
        match kind {
            UiKind::Browser => {
                if self.browser.is_some() {
                    return Err(UI_DENIED);
                }
                let guard = Guard::new(Some(grant.clone()));
                self.browser = Some(UiSlot { grant, guard, adapter });
            }
            UiKind::Computer => {
                if self.computer.is_some() {
                    return Err(UI_DENIED);
                }
                let guard = Guard::new(Some(grant.clone()));
                self.computer = Some(UiSlot { grant, guard, adapter });
            }
        }
        Ok(())
    }

    pub fn dispatch(&mut self, id: &str, kind: UiKind, args: &JsonValue, now: u64) -> JsonValue {
        self.dispatch_until(id, kind, args, now, &NEVER_CANCELLED, Deadline::Unlimited)
    }

    pub fn dispatch_until(&mut self, id: &str, kind: UiKind, args: &JsonValue, now: u64,
        cancel: &AtomicBool, deadline: Deadline) -> JsonValue {
        if let Err(code) = crate::tool_call_id::validate(id) {
            return crate::tool_protocol::error_response(Some(id), whitelist_code(code));
        }
        if let Err(code) = validate_tool_arguments(kind, args) {
            return crate::tool_protocol::error_response(Some(id), whitelist_code(code));
        }
        if let Err(code) = check_execution(cancel, deadline) {
            return crate::tool_protocol::error_response(Some(id), code);
        }

        let slot = match kind {
            UiKind::Browser => match &mut self.browser {
                Some(s) => s,
                None => return crate::tool_protocol::error_response(Some(id), "UI_BACKEND_UNAVAILABLE"),
            },
            UiKind::Computer => match &mut self.computer {
                Some(s) => s,
                None => return crate::tool_protocol::error_response(Some(id), "UI_BACKEND_UNAVAILABLE"),
            },
        };

        let action = args.get("action").and_then(|v| v.as_str());
        if action == Some("observe") {
            let host = match args.get("host").and_then(|v| v.as_str()) {
                Some(h) => h,
                None => return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
            };
            let surface = match args.get("surface").and_then(|v| v.as_str()) {
                Some(s) => s,
                None => return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
            };

            if now >= slot.grant.expires_at {
                return crate::tool_protocol::error_response(Some(id), UI_EXPIRED);
            }
            if slot.grant.host != host || slot.grant.surface != surface {
                return crate::tool_protocol::error_response(Some(id), UI_PERMISSION_DENIED);
            }

            let snapshot = match slot.adapter.observe_until(kind, host, surface, cancel, deadline) {
                Ok(s) => s,
                Err(code) => return crate::tool_protocol::error_response(Some(id), whitelist_code(code)),
            };

            if let Err(code) = slot.guard.observe(snapshot.clone()) {
                return crate::tool_protocol::error_response(Some(id), whitelist_code(code));
            }

            let kind_str = match snapshot.kind {
                UiKind::Browser => "browser",
                UiKind::Computer => "computer",
            };
            let refs_json: Vec<JsonValue> = snapshot.refs.iter().map(|r| JsonValue::String(r.clone())).collect();
            let snapshot_obj = JsonValue::Object(vec![
                ("kind".to_string(), JsonValue::String(kind_str.to_string())),
                ("host".to_string(), JsonValue::String(snapshot.host)),
                ("surface".to_string(), JsonValue::String(snapshot.surface)),
                ("destination".to_string(), JsonValue::String(snapshot.destination)),
                ("revision".to_string(), JsonValue::Number(snapshot.revision.to_string())),
                ("marker".to_string(), JsonValue::String(snapshot.marker)),
                ("refs".to_string(), JsonValue::Array(refs_json)),
            ]);

            JsonValue::Object(vec![
                ("id".to_string(), JsonValue::String(id.to_string())),
                ("ok".to_string(), JsonValue::Bool(true)),
                ("code".to_string(), JsonValue::String(UI_OBSERVED.to_string())),
                ("snapshot".to_string(), snapshot_obj),
            ])
        } else {
            let permit = match slot.guard.authorize(kind, args, now) {
                Ok(p) => p,
                Err(code) => return crate::tool_protocol::error_response(Some(id), whitelist_code(code)),
            };

            let outcome = match slot.guard.execute_until(permit, kind, args, now, &mut *slot.adapter, cancel, deadline) {
                Ok(o) => o,
                Err(code) => return crate::tool_protocol::error_response(Some(id), whitelist_code(code)),
            };

            if outcome.clicked && outcome.verified && outcome.code == UI_VERIFIED {
                let outcome_obj = JsonValue::Object(vec![
                    ("clicked".to_string(), JsonValue::Bool(true)),
                    ("verified".to_string(), JsonValue::Bool(true)),
                ]);
                JsonValue::Object(vec![
                    ("id".to_string(), JsonValue::String(id.to_string())),
                    ("ok".to_string(), JsonValue::Bool(true)),
                    ("code".to_string(), JsonValue::String(UI_VERIFIED.to_string())),
                    ("outcome".to_string(), outcome_obj),
                ])
            } else {
                crate::tool_protocol::error_response(Some(id), whitelist_code(outcome.code))
            }
        }
    }
}

pub fn validate_tool_result(id: &str, kind: UiKind, result: &JsonValue) -> Result<(), &'static str> {
    crate::tool_call_id::validate(id)?;

    let entries = match result.as_object() {
        Some(e) => e,
        None => return Err(INVALID_ARGUMENTS),
    };

    if entries.len() != 4 {
        return Err(INVALID_ARGUMENTS);
    }

    let mut res_id: Option<&str> = None;
    let mut res_ok: Option<bool> = None;
    let mut res_code: Option<&str> = None;
    let mut res_snapshot: Option<&JsonValue> = None;
    let mut res_outcome: Option<&JsonValue> = None;
    let mut res_message: Option<&str> = None;

    for (k, v) in entries {
        match k.as_str() {
            "id" => {
                if res_id.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                match v.as_str() {
                    Some(s) => res_id = Some(s),
                    None => return Err(INVALID_ARGUMENTS),
                }
            }
            "ok" => {
                if res_ok.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                match v.as_bool() {
                    Some(b) => res_ok = Some(b),
                    None => return Err(INVALID_ARGUMENTS),
                }
            }
            "code" => {
                if res_code.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                match v.as_str() {
                    Some(s) => res_code = Some(s),
                    None => return Err(INVALID_ARGUMENTS),
                }
            }
            "snapshot" => {
                if res_snapshot.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                res_snapshot = Some(v);
            }
            "outcome" => {
                if res_outcome.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                res_outcome = Some(v);
            }
            "message" => {
                if res_message.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                match v.as_str() {
                    Some(s) => res_message = Some(s),
                    None => return Err(INVALID_ARGUMENTS),
                }
            }
            _ => return Err(INVALID_ARGUMENTS),
        }
    }

    let r_id = res_id.ok_or(INVALID_ARGUMENTS)?;
    if r_id != id {
        return Err(INVALID_ARGUMENTS);
    }
    let r_ok = res_ok.ok_or(INVALID_ARGUMENTS)?;
    let r_code = res_code.ok_or(INVALID_ARGUMENTS)?;

    if r_ok {
        if res_message.is_some() {
            return Err(INVALID_ARGUMENTS);
        }
        if r_code == UI_OBSERVED {
            let snap_val = res_snapshot.ok_or(INVALID_ARGUMENTS)?;
            if res_outcome.is_some() {
                return Err(INVALID_ARGUMENTS);
            }
            validate_snapshot_val(kind, snap_val)?;
        } else if r_code == UI_VERIFIED {
            let out_val = res_outcome.ok_or(INVALID_ARGUMENTS)?;
            if res_snapshot.is_some() {
                return Err(INVALID_ARGUMENTS);
            }
            validate_outcome_val(out_val)?;
        } else {
            return Err(INVALID_ARGUMENTS);
        }
    } else {
        if res_snapshot.is_some() || res_outcome.is_some() {
            return Err(INVALID_ARGUMENTS);
        }
        let msg = res_message.ok_or(INVALID_ARGUMENTS)?;
        if msg.len() > 512 {
            return Err(UI_BOUNDS_EXCEEDED);
        }
        match r_code {
            UI_BOUNDS_EXCEEDED
            | INVALID_ARGUMENTS
            | UI_DENIED
            | UI_PERMISSION_DENIED
            | UI_STALE
            | UI_EXPIRED
            | UI_POSTCONDITION_UNVERIFIED
            | "CANCELLED"
            | "BUDGET_EXHAUSTED"
            | "UI_BACKEND_UNAVAILABLE" => {}
            _ => return Err(INVALID_ARGUMENTS),
        }
        let expected_resp = crate::tool_protocol::error_response(Some(id), r_code);
        let expected_msg = match expected_resp.get("message").and_then(|v| v.as_str()) {
            Some(m) => m,
            None => return Err(INVALID_ARGUMENTS),
        };
        if msg != expected_msg {
            return Err(INVALID_ARGUMENTS);
        }
    }

    Ok(())
}

fn validate_outcome_val(val: &JsonValue) -> Result<(), &'static str> {
    let entries = val.as_object().ok_or(INVALID_ARGUMENTS)?;
    if entries.len() != 2 {
        return Err(INVALID_ARGUMENTS);
    }
    let mut clicked: Option<bool> = None;
    let mut verified: Option<bool> = None;
    for (k, v) in entries {
        match k.as_str() {
            "clicked" => {
                if clicked.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                match v.as_bool() {
                    Some(b) => clicked = Some(b),
                    None => return Err(INVALID_ARGUMENTS),
                }
            }
            "verified" => {
                if verified.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                match v.as_bool() {
                    Some(b) => verified = Some(b),
                    None => return Err(INVALID_ARGUMENTS),
                }
            }
            _ => return Err(INVALID_ARGUMENTS),
        }
    }
    if clicked != Some(true) || verified != Some(true) {
        return Err(INVALID_ARGUMENTS);
    }
    Ok(())
}

fn validate_snapshot_val(expected_kind: UiKind, val: &JsonValue) -> Result<(), &'static str> {
    let entries = val.as_object().ok_or(INVALID_ARGUMENTS)?;
    if entries.len() != 7 {
        return Err(INVALID_ARGUMENTS);
    }
    let mut kind_str: Option<&str> = None;
    let mut host: Option<&str> = None;
    let mut surface: Option<&str> = None;
    let mut destination: Option<&str> = None;
    let mut revision_str: Option<&str> = None;
    let mut marker: Option<&str> = None;
    let mut refs_arr: Option<&Vec<JsonValue>> = None;

    for (k, v) in entries {
        match k.as_str() {
            "kind" => {
                if kind_str.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                kind_str = v.as_str();
                if kind_str.is_none() {
                    return Err(INVALID_ARGUMENTS);
                }
            }
            "host" => {
                if host.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                host = v.as_str();
                if host.is_none() {
                    return Err(INVALID_ARGUMENTS);
                }
            }
            "surface" => {
                if surface.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                surface = v.as_str();
                if surface.is_none() {
                    return Err(INVALID_ARGUMENTS);
                }
            }
            "destination" => {
                if destination.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                destination = v.as_str();
                if destination.is_none() {
                    return Err(INVALID_ARGUMENTS);
                }
            }
            "revision" => {
                if revision_str.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                match v {
                    JsonValue::Number(s) => revision_str = Some(s.as_str()),
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "marker" => {
                if marker.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                marker = v.as_str();
                if marker.is_none() {
                    return Err(INVALID_ARGUMENTS);
                }
            }
            "refs" => {
                if refs_arr.is_some() {
                    return Err(INVALID_ARGUMENTS);
                }
                refs_arr = v.as_array();
                if refs_arr.is_none() {
                    return Err(INVALID_ARGUMENTS);
                }
            }
            _ => return Err(INVALID_ARGUMENTS),
        }
    }

    let k_str = kind_str.ok_or(INVALID_ARGUMENTS)?;
    let parsed_kind = match k_str {
        "browser" => UiKind::Browser,
        "computer" => UiKind::Computer,
        _ => return Err(INVALID_ARGUMENTS),
    };
    if parsed_kind != expected_kind {
        return Err(INVALID_ARGUMENTS);
    }

    let host_s = host.ok_or(INVALID_ARGUMENTS)?;
    let surface_s = surface.ok_or(INVALID_ARGUMENTS)?;
    let destination_s = destination.ok_or(INVALID_ARGUMENTS)?;
    let rev_s = revision_str.ok_or(INVALID_ARGUMENTS)?;
    let marker_s = marker.ok_or(INVALID_ARGUMENTS)?;
    let refs_v = refs_arr.ok_or(INVALID_ARGUMENTS)?;

    if rev_s.len() > 20 {
        return Err(INVALID_ARGUMENTS);
    }
    let rev = parse_lexical_u64(rev_s)?;

    if refs_v.len() > 128 {
        return Err(UI_BOUNDS_EXCEEDED);
    }

    let mut refs_slice: Vec<&str> = Vec::with_capacity(refs_v.len());
    for item in refs_v {
        match item.as_str() {
            Some(s) => refs_slice.push(s),
            None => return Err(INVALID_ARGUMENTS),
        }
    }

    let _snap = Snapshot::new(
        parsed_kind,
        host_s,
        surface_s,
        destination_s,
        rev,
        marker_s,
        &refs_slice,
    )?;

    Ok(())
}
pub struct UiBridgeProfile {
    kind: UiKind,
    host: String,
    surface: String,
    port: u16,
    timeout_ms: u64,
    auth_env: String,
    grant: OperatorGrant,
}

impl UiBridgeProfile {
    pub fn parse(val: &JsonValue) -> Result<Self, &'static str> {
        let entries = val.as_object().ok_or(INVALID_ARGUMENTS)?;
        if entries.len() != 7 {
            return Err(INVALID_ARGUMENTS);
        }

        let mut kind_raw: Option<&str> = None;
        let mut host_raw: Option<&str> = None;
        let mut surface_raw: Option<&str> = None;
        let mut endpoint_raw: Option<&str> = None;
        let mut timeout_ms_raw: Option<&str> = None;
        let mut auth_env_raw: Option<&str> = None;
        let mut grant_val: Option<&JsonValue> = None;

        for (k, v) in entries {
            match k.as_str() {
                "kind" => {
                    if kind_raw.is_some() {
                        return Err(INVALID_ARGUMENTS);
                    }
                    kind_raw = Some(v.as_str().ok_or(INVALID_ARGUMENTS)?);
                }
                "host" => {
                    if host_raw.is_some() {
                        return Err(INVALID_ARGUMENTS);
                    }
                    host_raw = Some(v.as_str().ok_or(INVALID_ARGUMENTS)?);
                }
                "surface" => {
                    if surface_raw.is_some() {
                        return Err(INVALID_ARGUMENTS);
                    }
                    surface_raw = Some(v.as_str().ok_or(INVALID_ARGUMENTS)?);
                }
                "endpoint" => {
                    if endpoint_raw.is_some() {
                        return Err(INVALID_ARGUMENTS);
                    }
                    endpoint_raw = Some(v.as_str().ok_or(INVALID_ARGUMENTS)?);
                }
                "timeout_ms" => {
                    if timeout_ms_raw.is_some() {
                        return Err(INVALID_ARGUMENTS);
                    }
                    timeout_ms_raw = Some(v.as_integer_lexeme().ok_or(INVALID_ARGUMENTS)?);
                }
                "auth_env" => {
                    if auth_env_raw.is_some() {
                        return Err(INVALID_ARGUMENTS);
                    }
                    auth_env_raw = Some(v.as_str().ok_or(INVALID_ARGUMENTS)?);
                }
                "grant" => {
                    if grant_val.is_some() {
                        return Err(INVALID_ARGUMENTS);
                    }
                    grant_val = Some(v);
                }
                _ => return Err(INVALID_ARGUMENTS),
            }
        }

        let kind_str = kind_raw.ok_or(INVALID_ARGUMENTS)?;
        let kind = match kind_str {
            "browser" => UiKind::Browser,
            "computer" => UiKind::Computer,
            _ => return Err(INVALID_ARGUMENTS),
        };

        let host = host_raw.ok_or(INVALID_ARGUMENTS)?;
        if !valid_id(host) {
            return Err(INVALID_ARGUMENTS);
        }

        let surface = surface_raw.ok_or(INVALID_ARGUMENTS)?;
        if !valid_id(surface) {
            return Err(INVALID_ARGUMENTS);
        }

        let endpoint = endpoint_raw.ok_or(INVALID_ARGUMENTS)?;
        let prefix = "http://127.0.0.1:";
        let suffix = "/sky-ui";
        if !endpoint.starts_with(prefix) || !endpoint.ends_with(suffix) {
            return Err(INVALID_ARGUMENTS);
        }
        let port_str = &endpoint[prefix.len()..endpoint.len() - suffix.len()];
        let port_u64 = parse_lexical_u64(port_str).map_err(|_| INVALID_ARGUMENTS)?;
        if port_u64 < 1024 || port_u64 > 65535 {
            return Err(UI_BOUNDS_EXCEEDED);
        }
        let port = port_u64 as u16;

        let timeout_str = timeout_ms_raw.ok_or(INVALID_ARGUMENTS)?;
        let timeout_ms = parse_lexical_u64(timeout_str).map_err(|_| INVALID_ARGUMENTS)?;
        if timeout_ms < 100 || timeout_ms > ui_timeout_limit(kind) {
            return Err(UI_BOUNDS_EXCEEDED);
        }

        let auth_env = auth_env_raw.ok_or(INVALID_ARGUMENTS)?;
        if auth_env.len() < 5 || auth_env.len() > 32 {
            return Err(INVALID_ARGUMENTS);
        }
        if !auth_env.starts_with("SKY_") {
            return Err(INVALID_ARGUMENTS);
        }
        let rest = &auth_env[4..];
        let mut chars = rest.chars();
        let first = chars.next().ok_or(INVALID_ARGUMENTS)?;
        if !matches!(first, 'A'..='Z' | '_') {
            return Err(INVALID_ARGUMENTS);
        }
        for c in chars {
            if !matches!(c, 'A'..='Z' | '0'..='9' | '_') {
                return Err(INVALID_ARGUMENTS);
            }
        }

        let grant = OperatorGrant::parse(grant_val.ok_or(INVALID_ARGUMENTS)?)?;
        if grant.kind != kind || grant.host != host || grant.surface != surface {
            return Err(INVALID_ARGUMENTS);
        }

        Ok(UiBridgeProfile {
            kind,
            host: host.to_string(),
            surface: surface.to_string(),
            port,
            timeout_ms,
            auth_env: auth_env.to_string(),
            grant,
        })
    }

    pub fn auth_environment(&self) -> &str {
        &self.auth_env
    }

    pub fn kind(&self) -> UiKind {
        self.kind
    }
}

const UI_BACKEND_UNAVAILABLE: &str = "UI_BACKEND_UNAVAILABLE";

// Match the already bounded native host. Browser profiles retain their old cap.
fn ui_timeout_limit(kind: UiKind) -> u64 {
    match kind { UiKind::Browser => 10000, UiKind::Computer => 30000 }
}

pub fn local_ui_exchange(
    port: u16,
    token: &str,
    body: &str,
    timeout_ms: u64,
    expires_at: u64,
) -> Result<crate::json::JsonValue, &'static str> {
    local_ui_exchange_until(port, token, body, timeout_ms, expires_at,
        &NEVER_CANCELLED, Deadline::Unlimited)
}

pub fn local_ui_exchange_until(
    port: u16, token: &str, body: &str, timeout_ms: u64, expires_at: u64,
    cancel: &AtomicBool, deadline: Deadline,
) -> Result<crate::json::JsonValue, &'static str> {
    // Preserve the public low-level API's existing 10-second bound.
    local_ui_exchange_with_timeout_limit(port, token, body, timeout_ms, expires_at,
        cancel, deadline, 10000)
}

fn local_ui_exchange_with_timeout_limit(
    port: u16, token: &str, body: &str, timeout_ms: u64, expires_at: u64,
    cancel: &AtomicBool, deadline: Deadline, timeout_limit: u64,
) -> Result<crate::json::JsonValue, &'static str> {
    let start_instant = std::time::Instant::now();
    let total_timeout = std::time::Duration::from_millis(timeout_ms);
    let poll_interval = std::time::Duration::from_millis(25);

    let check_time = || -> Result<std::time::Duration, &'static str> {
        check_execution(cancel, deadline)?;
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| UI_EXPIRED)?;
        let grant_remaining = std::time::Duration::from_secs(expires_at)
            .checked_sub(now_unix).filter(|left| !left.is_zero()).ok_or(UI_EXPIRED)?;
        let elapsed = start_instant.elapsed();
        if elapsed >= total_timeout {
            return Err(UI_BACKEND_UNAVAILABLE);
        }
        let remaining = total_timeout - elapsed;
        if remaining.is_zero() {
            return Err(UI_BACKEND_UNAVAILABLE);
        }
        let remaining = remaining.min(grant_remaining);
        Ok(match deadline {
            Deadline::Unlimited => remaining,
            Deadline::At(at) => {
                let task_remaining = at.saturating_duration_since(std::time::Instant::now());
                if task_remaining.is_zero() { return Err("BUDGET_EXHAUSTED"); }
                remaining.min(task_remaining)
            }
        })
    };

    // Validation
    if !(1024..=65535).contains(&port)
        || !(16..=128).contains(&token.len())
        || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
        || !(100..=timeout_limit).contains(&timeout_ms)
        || body.is_empty()
        || body.len() > 16384
        || expires_at == 0
        || crate::json::parse(body).is_err()
    {
        return Err(INVALID_ARGUMENTS);
    }

    let addr = std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::new(127, 0, 0, 1),
        port,
    ));

    // Poll only an unconnected socket. Once connected, request bytes are sent
    // exactly once; cancellation never reconnects or replays an action.
    let mut stream = loop {
        let remaining = check_time()?.min(poll_interval);
        match std::net::TcpStream::connect_timeout(&addr, remaining) {
            Ok(stream) => break stream,
            Err(error) if matches!(error.kind(), std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
            Err(_) => return Err(UI_BACKEND_UNAVAILABLE),
        }
    };

    let request = format!(
        "POST /sky-ui HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        port,
        token,
        body.len(),
        body
    );

    let mut req_bytes = request.as_bytes();
    while !req_bytes.is_empty() {
        let rem = check_time()?;
        stream
            .set_write_timeout(Some(rem.min(poll_interval)))
            .map_err(|_| UI_BACKEND_UNAVAILABLE)?;
        use std::io::Write;
        match stream.write(req_bytes) {
            Ok(0) => return Err(UI_BACKEND_UNAVAILABLE),
            Ok(n) => req_bytes = &req_bytes[n..],
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
            Err(_) => return Err(UI_BACKEND_UNAVAILABLE),
        }
    }

    let mut decoder = crate::http_body::Decoder::new();
    let mut header_buf = Vec::new();
    let mut policy_passed = false;
    let mut full_body = Vec::new();
    let mut read_buf = [0u8; 4096];

    while !decoder.is_complete() {
        let rem = check_time()?;
        stream
            .set_read_timeout(Some(rem.min(poll_interval)))
            .map_err(|_| UI_BACKEND_UNAVAILABLE)?;
        use std::io::Read;
        let n = match stream.read(&mut read_buf) {
            Ok(0) => return Err(UI_PERMISSION_DENIED),
            Ok(n) => n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
            Err(_) => return Err(UI_BACKEND_UNAVAILABLE),
        };

        let chunk = &read_buf[..n];

        if !policy_passed {
            header_buf.extend_from_slice(chunk);
            if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let header_len = pos + 4;
                if header_len > 8192 {
                    return Err(UI_BOUNDS_EXCEEDED);
                }
                let header_str = std::str::from_utf8(&header_buf[..pos])
                    .map_err(|_| UI_PERMISSION_DENIED)?;
                let mut lines = header_str.split("\r\n");
                let status_line = lines.next().ok_or(UI_PERMISSION_DENIED)?;
                if status_line != "HTTP/1.1 200 OK" {
                    return Err(UI_PERMISSION_DENIED);
                }

                let mut ct_count = 0usize;
                let mut cl_count = 0usize;

                for line in lines {
                    let (name, raw_val) = line.split_once(':').ok_or(UI_PERMISSION_DENIED)?;
                    if name.is_empty()
                        || !name.bytes().all(|b| {
                            matches!(b, b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z')
                        })
                    {
                        return Err(UI_PERMISSION_DENIED);
                    }
                    let val = raw_val.trim_matches(|c| c == ' ' || c == '\t');
                    if val.bytes().any(|b| b == b'\t' || b < 0x20 || b == 0x7f) {
                        return Err(UI_PERMISSION_DENIED);
                    }

                    if name.eq_ignore_ascii_case("Transfer-Encoding") {
                        return Err(UI_PERMISSION_DENIED);
                    } else if name.eq_ignore_ascii_case("Content-Type") {
                        ct_count += 1;
                        if ct_count > 1 {
                            return Err(UI_PERMISSION_DENIED);
                        }
                        if !val.eq_ignore_ascii_case("application/json")
                            && !val.eq_ignore_ascii_case("application/json; charset=utf-8")
                        {
                            return Err(UI_PERMISSION_DENIED);
                        }
                    } else if name.eq_ignore_ascii_case("Content-Length") {
                        cl_count += 1;
                        if cl_count > 1 {
                            return Err(UI_PERMISSION_DENIED);
                        }
                        if val.is_empty()
                            || !val.bytes().all(|b| b.is_ascii_digit())
                            || (val.len() > 1 && val.starts_with('0'))
                        {
                            return Err(UI_PERMISSION_DENIED);
                        }
                        let parsed: usize = val.parse().map_err(|_| UI_PERMISSION_DENIED)?;
                        if parsed > 65536 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
                    }
                }

                if ct_count != 1 || cl_count != 1 {
                    return Err(UI_PERMISSION_DENIED);
                }

                policy_passed = true;
                let push_res = decoder.push(&header_buf).map_err(|e| {
                    if e == crate::http_body::HTTP_OVERSIZE {
                        UI_BOUNDS_EXCEEDED
                    } else {
                        UI_PERMISSION_DENIED
                    }
                })?;
                full_body.extend_from_slice(&push_res);
                if full_body.len() > 65536 {
                    return Err(UI_BOUNDS_EXCEEDED);
                }
                header_buf.clear();
            } else if header_buf.len() >= 8192 {
                return Err(UI_BOUNDS_EXCEEDED);
            }
        } else {
            let push_res = decoder.push(chunk).map_err(|e| {
                if e == crate::http_body::HTTP_OVERSIZE {
                    UI_BOUNDS_EXCEEDED
                } else {
                    UI_PERMISSION_DENIED
                }
            })?;
            full_body.extend_from_slice(&push_res);
            if full_body.len() > 65536 {
                return Err(UI_BOUNDS_EXCEEDED);
            }
        }
    }

    check_time()?;
    if decoder.status() != Some(200) {
        return Err(UI_PERMISSION_DENIED);
    }

    let body_str = std::str::from_utf8(&full_body).map_err(|_| UI_PERMISSION_DENIED)?;
    let parsed_json = crate::json::parse(body_str).map_err(|_| UI_PERMISSION_DENIED)?;

    fn check_token(v: &crate::json::JsonValue, token: &str) -> bool {
        match v {
            crate::json::JsonValue::Null | crate::json::JsonValue::Bool(_) => false,
            crate::json::JsonValue::Number(s) | crate::json::JsonValue::String(s) => s.contains(token),
            crate::json::JsonValue::Array(arr) => arr.iter().any(|item| check_token(item, token)),
            crate::json::JsonValue::Object(obj) => {
                obj.iter().any(|(k, val)| k.contains(token) || check_token(val, token))
            }
        }
    }

    if check_token(&parsed_json, token) {
        return Err(UI_PERMISSION_DENIED);
    }

    let _ = check_time()?;

    Ok(parsed_json)
}

fn is_valid_token(t: &str) -> bool {
    (16..=128).contains(&t.len()) && t.bytes().all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
}

fn parse_bridge_error(r: &JsonValue) -> &'static str {
    if r.as_object().map_or(0, |o| o.len()) != 2 {
        return UI_PERMISSION_DENIED;
    }
    match (r.get("acted"), r.get("code")) {
        (Some(JsonValue::Bool(false)), Some(JsonValue::String(c))) => match c.as_str() {
            "UI_DENIED" => UI_DENIED,
            "UI_PERMISSION_DENIED" => UI_PERMISSION_DENIED,
            "UI_STALE" => UI_STALE,
            "UI_EXPIRED" => UI_EXPIRED,
            "UI_BOUNDS_EXCEEDED" => UI_BOUNDS_EXCEEDED,
            "UI_BACKEND_UNAVAILABLE" => UI_BACKEND_UNAVAILABLE,
            _ => UI_PERMISSION_DENIED,
        },
        _ => UI_PERMISSION_DENIED,
    }
}

fn curr_secs() -> Result<u64, &'static str> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| UI_EXPIRED)
}

struct BridgeAdapter {
    profile: UiBridgeProfile,
    token: String,
    last: Option<Snapshot>,
}

impl BridgeAdapter {
    fn check_binding(&self, kind: UiKind, host: &str, surface: &str) -> Result<(), &'static str> {
        if kind != self.profile.kind || host != self.profile.host || surface != self.profile.surface {
            return Err(UI_PERMISSION_DENIED);
        }
        if curr_secs()? >= self.profile.grant.expires_at {
            return Err(UI_EXPIRED);
        }
        Ok(())
    }
}

impl BridgeAdapter {
    fn observe_with_budget(&mut self, kind: UiKind, host: &str, surface: &str,
        cancel: &AtomicBool, deadline: Deadline) -> Result<Snapshot, &'static str> {
        self.last = None;
        check_execution(cancel, deadline)?;
        self.check_binding(kind, host, surface)?;
        let ks = match kind {
            UiKind::Browser => "browser",
            UiKind::Computer => "computer",
        };
        let req = JsonValue::Object(vec![
            ("action".to_string(), JsonValue::String("observe".to_string())),
            ("kind".to_string(), JsonValue::String(ks.to_string())),
            ("host".to_string(), JsonValue::String(host.to_string())),
            ("surface".to_string(), JsonValue::String(surface.to_string())),
        ]);
        let rep = local_ui_exchange_with_timeout_limit(self.profile.port, &self.token, &crate::json::stringify(&req),
            self.profile.timeout_ms, self.profile.grant.expires_at, cancel, deadline, ui_timeout_limit(self.profile.kind))?;
        if let Some(JsonValue::Bool(false)) = rep.get("acted") {
            return Err(parse_bridge_error(&rep));
        }
        match validate_snapshot_val(kind, &rep) {
            Ok(()) => (),
            Err(UI_BOUNDS_EXCEEDED) => return Err(UI_BOUNDS_EXCEEDED),
            Err(_) => return Err(UI_PERMISSION_DENIED),
        }
        let rh = rep.get("host").and_then(|v| v.as_str()).unwrap_or("");
        let rs = rep.get("surface").and_then(|v| v.as_str()).unwrap_or("");
        if rh != self.profile.host || rs != self.profile.surface {
            return Err(UI_PERMISSION_DENIED);
        }
        let dest = rep.get("destination").and_then(|v| v.as_str()).unwrap_or("");
        if !self.profile.grant.destinations.iter().any(|d| d == dest) {
            return Err(UI_PERMISSION_DENIED);
        }
        let rev = rep.get("revision").and_then(|v| v.as_integer_lexeme()).and_then(|s| parse_lexical_u64(s).ok()).ok_or(UI_PERMISSION_DENIED)?;
        let marker = rep.get("marker").and_then(|v| v.as_str()).unwrap_or("");
        let refs_arr = rep.get("refs").and_then(|v| v.as_array()).ok_or(UI_PERMISSION_DENIED)?;
        let mut refs_vec = Vec::with_capacity(refs_arr.len());
        for r in refs_arr {
            refs_vec.push(r.as_str().ok_or(UI_PERMISSION_DENIED)?);
        }
        let snap = match Snapshot::new(kind, rh, rs, dest, rev, marker, &refs_vec) {
            Ok(s) => s,
            Err(UI_BOUNDS_EXCEEDED) => return Err(UI_BOUNDS_EXCEEDED),
            Err(_) => return Err(UI_PERMISSION_DENIED),
        };
        self.last = Some(snap.clone());
        Ok(snap)
    }

    fn act_with_budget(&mut self, kind: UiKind, host: &str, surface: &str, reference: &str,
        action: &str, value: Option<&str>, cancel: &AtomicBool, deadline: Deadline) -> Result<bool, &'static str> {
        check_execution(cancel, deadline)?;
        if !valid_id(reference) {
            return Err(INVALID_ARGUMENTS);
        }
        if !self.profile.grant.actions.iter().any(|a| a == action) {
            return Err(UI_PERMISSION_DENIED);
        }
        match action {
            "click" => if value.is_some() { return Err(INVALID_ARGUMENTS); },
            "set_value" => match value {
                Some(v) if v.is_empty() => return Err(INVALID_ARGUMENTS),
                Some(v) if v.len() > 4096 => return Err(UI_BOUNDS_EXCEEDED),
                Some(_) => (),
                None => return Err(INVALID_ARGUMENTS),
            },
            _ => return Err(INVALID_ARGUMENTS),
        }
        self.check_binding(kind, host, surface)?;
        let snap = self.last.take().ok_or(UI_STALE)?;
        if !snap.contains_ref(reference) {
            return Err(UI_STALE);
        }
        let ks = match kind {
            UiKind::Browser => "browser",
            UiKind::Computer => "computer",
        };
        let mut fields = vec![
            ("action".to_string(), JsonValue::String(action.to_string())),
            ("kind".to_string(), JsonValue::String(ks.to_string())),
            ("host".to_string(), JsonValue::String(host.to_string())),
            ("surface".to_string(), JsonValue::String(surface.to_string())),
            ("revision".to_string(), JsonValue::Number(snap.revision().to_string())),
            ("ref".to_string(), JsonValue::String(reference.to_string())),
        ];
        if action == "set_value" {
            if let Some(v) = value {
                fields.push(("value".to_string(), JsonValue::String(v.to_string())));
            }
        }
        let rep = local_ui_exchange_with_timeout_limit(self.profile.port, &self.token, &crate::json::stringify(&JsonValue::Object(fields)),
            self.profile.timeout_ms, self.profile.grant.expires_at, cancel, deadline, ui_timeout_limit(self.profile.kind))?;
        if let Some(obj) = rep.as_object() {
            if obj.len() == 2 {
                if let (Some(JsonValue::Bool(true)), Some(JsonValue::String(code))) = (rep.get("acted"), rep.get("code")) {
                    if code == "UI_ACTED" {
                        return Ok(true);
                    }
                }
                if let (Some(JsonValue::Bool(false)), Some(JsonValue::String(_))) = (rep.get("acted"), rep.get("code")) {
                    return Err(parse_bridge_error(&rep));
                }
            }
        }
        Err(UI_PERMISSION_DENIED)
    }
}

impl Adapter for BridgeAdapter {
    fn observe(&mut self, kind: UiKind, host: &str, surface: &str) -> Result<Snapshot, &'static str> {
        self.observe_with_budget(kind, host, surface, &NEVER_CANCELLED, Deadline::Unlimited)
    }
    fn act(&mut self, kind: UiKind, host: &str, surface: &str, reference: &str,
        action: &str, value: Option<&str>) -> Result<bool, &'static str> {
        self.act_with_budget(kind, host, surface, reference, action, value, &NEVER_CANCELLED, Deadline::Unlimited)
    }
    fn observe_until(&mut self, kind: UiKind, host: &str, surface: &str,
        cancel: &AtomicBool, deadline: Deadline) -> Result<Snapshot, &'static str> {
        self.observe_with_budget(kind, host, surface, cancel, deadline)
    }
    fn act_until(&mut self, kind: UiKind, host: &str, surface: &str, reference: &str,
        action: &str, value: Option<&str>, cancel: &AtomicBool, deadline: Deadline) -> Result<bool, &'static str> {
        self.act_with_budget(kind, host, surface, reference, action, value, cancel, deadline)
    }
}

impl UiBridgeProfile {
    pub fn attach(self, token: &str) -> Result<(UiKind, OperatorGrant, Box<dyn Adapter>), &'static str> {
        if !is_valid_token(token) {
            return Err(INVALID_ARGUMENTS);
        }
        if curr_secs()? >= self.grant.expires_at {
            return Err(UI_EXPIRED);
        }
        let kind = self.kind;
        let grant = self.grant.clone();
        let adapter = Box::new(BridgeAdapter {
            profile: self,
            token: token.to_string(),
            last: None,
        });
        Ok((kind, grant, adapter))
    }
}

#[cfg(test)]
mod computer_timeout_profile_regression {
    use super::*;

    fn profile(kind: &str, timeout: u64) -> Result<UiBridgeProfile, &'static str> {
        let input = format!(r#"{{"kind":"{kind}","host":"sky.owned.fixture","surface":"public.window","endpoint":"http://127.0.0.1:4318/sky-ui","timeout_ms":{timeout},"auth_env":"SKY_UI_TOKEN","grant":{{"kind":"{kind}","host":"sky.owned.fixture","surface":"public.window","destinations":["{}"],"actions":["click"],"marker":"DONE_PUBLIC","expires_at":9999999999}}}}"#,
            if kind == "computer" { "exe-public" } else { "http://127.0.0.1:4318/start" });
        UiBridgeProfile::parse(&crate::json::parse(&input).unwrap())
    }

    #[test]
    fn computer_profiles_accept_only_explicit_bounded_host_budget() {
        assert!(matches!(profile("computer", 0), Err(INVALID_ARGUMENTS)));
        for timeout in [100, 10000, 10001, 30000] { assert!(profile("computer", timeout).is_ok()); }
        for timeout in [99, 30001] { assert!(matches!(profile("computer", timeout), Err(UI_BOUNDS_EXCEEDED))); }
    }

    #[test]
    fn browser_profiles_keep_original_ten_second_limit() {
        assert!(matches!(profile("browser", 0), Err(INVALID_ARGUMENTS)));
        for timeout in [100, 10000] { assert!(profile("browser", timeout).is_ok()); }
        for timeout in [99, 10001, 30000, 30001] { assert!(matches!(profile("browser", timeout), Err(UI_BOUNDS_EXCEEDED))); }
    }

    #[test]
    fn expanded_computer_budget_still_obeys_cancel_deadline_and_public_api_bound() {
        let expiry = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 60;
        let cancelled = AtomicBool::new(true);
        let active = AtomicBool::new(false);
        let past = Deadline::At(std::time::Instant::now());
        assert!(matches!(local_ui_exchange_with_timeout_limit(4318, "PUBLIC_TOKEN_123456", "{}", 30000, expiry, &cancelled, Deadline::Unlimited, ui_timeout_limit(UiKind::Computer)), Err("CANCELLED")));
        assert!(matches!(local_ui_exchange_with_timeout_limit(4318, "PUBLIC_TOKEN_123456", "{}", 30000, expiry, &active, past, ui_timeout_limit(UiKind::Computer)), Err("BUDGET_EXHAUSTED")));
        assert!(matches!(local_ui_exchange_until(4318, "PUBLIC_TOKEN_123456", "{}", 30000, expiry, &active, past), Err(INVALID_ARGUMENTS)));
        assert!(matches!(local_ui_exchange_with_timeout_limit(4318, "PUBLIC_TOKEN_123456", "{}", 30001, expiry, &active, past, ui_timeout_limit(UiKind::Computer)), Err(INVALID_ARGUMENTS)));
    }
}
