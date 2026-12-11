// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const GUEST_BOUNDS: &str = "GUEST_BOUNDS";
pub const INVALID_GUEST: &str = "INVALID_GUEST";

pub struct GuestExpected<'a> {
    pub share_tag: &'a str,
    pub guest_uid: u32,
    pub guest_gid: u32,
}

pub struct GuestSnapshot {
    boot_id: [u8; 36],
    share_tag: [u8; 36],
    guest_uid: u32,
    guest_gid: u32,
    stage_dev: u64,
    stage_ino: u64,
}

impl GuestSnapshot {
    pub fn same_boundary(&self, other: &Self) -> bool {
        self.boot_id == other.boot_id
            && self.share_tag == other.share_tag
            && self.guest_uid == other.guest_uid
            && self.guest_gid == other.guest_gid
            && self.stage_dev == other.stage_dev
            && self.stage_ino == other.stage_ino
    }

    pub fn execution_authority(&self) -> bool {
        false
    }
}

fn guest_is_ascii_printable_no_space(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    for b in s.as_bytes() {
        if *b < 0x21 || *b > 0x7E {
            return false;
        }
    }
    true
}

fn guest_parse_canonical_u64(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    for b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
    }
    s.parse::<u64>().ok()
}

fn guest_parse_canonical_u32(s: &str) -> Option<u32> {
    let val = guest_parse_canonical_u64(s)?;
    if val > u32::MAX as u64 {
        None
    } else {
        Some(val as u32)
    }
}

fn guest_strip_single_trailing_lf(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.contains(&b'\r') || bytes.contains(&0) {
        return None;
    }
    let s = if let Some(stripped) = bytes.strip_suffix(b"\n") {
        stripped
    } else {
        bytes
    };
    if s.contains(&b'\n') {
        return None;
    }
    Some(s)
}

fn guest_validate_boot_id(bytes: &[u8]) -> Option<[u8; 36]> {
    let s = guest_strip_single_trailing_lf(bytes)?;
    if s.len() != 36 {
        return None;
    }
    let mut all_zero = true;
    for (i, &b) in s.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if b != b'-' {
                return None;
            }
        } else {
            if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
                return None;
            }
            if b != b'0' {
                all_zero = false;
            }
        }
    }
    if all_zero {
        return None;
    }
    let mut arr = [0u8; 36];
    arr.copy_from_slice(s);
    Some(arr)
}

fn guest_validate_stat(bytes: &[u8], exp_uid: u32, exp_gid: u32) -> Option<(u64, u64)> {
    if bytes.contains(&b'\r') || bytes.contains(&0) {
        return None;
    }
    let s = if let Some(stripped) = bytes.strip_suffix(b"\n") {
        stripped
    } else {
        bytes
    };
    let text = std::str::from_utf8(s).ok()?;
    let mut lines = text.split('\n');
    let line1 = lines.next()?;
    let line2 = lines.next()?;
    if lines.next().is_some() || line1.is_empty() || line1 != line2 {
        return None;
    }
    let mut parts = line1.split(':');
    let dev_s = parts.next()?;
    let ino_s = parts.next()?;
    let uid_s = parts.next()?;
    let gid_s = parts.next()?;
    let mode_s = parts.next()?;
    let type_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if mode_s != "700" || type_s != "directory" {
        return None;
    }
    let dev = guest_parse_canonical_u64(dev_s)?;
    let ino = guest_parse_canonical_u64(ino_s)?;
    if dev == 0 || ino == 0 {
        return None;
    }
    let uid = guest_parse_canonical_u32(uid_s)?;
    let gid = guest_parse_canonical_u32(gid_s)?;
    if uid != exp_uid || gid != exp_gid {
        return None;
    }
    Some((dev, ino))
}

fn guest_validate_path(path: &str) -> bool {
    if !path.starts_with('/') || path.contains('\\') {
        return false;
    }
    for c in path.chars() {
        if c.is_control() {
            return false;
        }
    }
    if path == "/" {
        return true;
    }
    if path.ends_with('/') {
        return false;
    }
    for comp in path[1..].split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return false;
        }
    }
    true
}

fn guest_is_disallowed_mountpoint(mp: &str) -> bool {
    let prefixes = ["/Users", "/private", "/var/folders"];
    for &p in &prefixes {
        if mp == p || (mp.starts_with(p) && mp.as_bytes().get(p.len()) == Some(&b'/')) {
            return true;
        }
    }
    false
}

fn guest_validate_mountinfo(bytes: &[u8], expected_tag: &str) -> bool {
    if bytes.is_empty() || bytes.contains(&b'\r') || bytes.contains(&b'\t') || bytes.contains(&0) {
        return false;
    }
    let text = if let Some(stripped) = bytes.strip_suffix(b"\n") {
        match std::str::from_utf8(stripped) {
            Ok(s) => s,
            Err(_) => return false,
        }
    } else {
        match std::str::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => return false,
        }
    };
    if text.is_empty() {
        return false;
    }

    let mut virtiofs_count = 0usize;

    for line in text.split('\n') {
        if line.is_empty() || line.starts_with(' ') || line.ends_with(' ') || line.contains("  ") {
            return false;
        }
        for c in line.chars() {
            if c.is_control() {
                return false;
            }
        }
        let mut dash_count = 0usize;
        for field in line.split(' ') {
            if field == "-" {
                dash_count += 1;
            }
        }
        if dash_count != 1 {
            return false;
        }

        let mut line_fields = line.split(' ');
        let mount_id = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        let parent_id = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        let maj_min = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        let root = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        let mount_point = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        let mount_opts = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };

        let m_id = match guest_parse_canonical_u64(mount_id) {
            Some(v) => v,
            None => return false,
        };
        let p_id = match guest_parse_canonical_u64(parent_id) {
            Some(v) => v,
            None => return false,
        };
        if m_id == 0 || p_id == 0 {
            return false;
        }

        let mut mm_parts = maj_min.split(':');
        let maj_str = match mm_parts.next() {
            Some(s) => s,
            None => return false,
        };
        let min_str = match mm_parts.next() {
            Some(s) => s,
            None => return false,
        };
        if mm_parts.next().is_some() {
            return false;
        }
        if guest_parse_canonical_u64(maj_str).is_none()
            || guest_parse_canonical_u64(min_str).is_none()
        {
            return false;
        }

        if !guest_validate_path(root) || !guest_validate_path(mount_point) {
            return false;
        }
        if guest_is_disallowed_mountpoint(mount_point) {
            return false;
        }

        if !guest_is_ascii_printable_no_space(mount_opts) {
            return false;
        }

        let mut opt_count = 0usize;
        let mut found_separator = false;
        for token in line_fields.by_ref() {
            if token == "-" {
                found_separator = true;
                break;
            }
            if !guest_is_ascii_printable_no_space(token) {
                return false;
            }
            opt_count += 1;
            if opt_count > 64 {
                return false;
            }
        }
        if !found_separator {
            return false;
        }

        let fstype = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        let source = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        let super_opts = match line_fields.next() {
            Some(f) => f,
            None => return false,
        };
        if line_fields.next().is_some() {
            return false;
        }

        if !guest_is_ascii_printable_no_space(fstype)
            || !guest_is_ascii_printable_no_space(source)
            || !guest_is_ascii_printable_no_space(super_opts)
        {
            return false;
        }

        if fstype == "9p" {
            return false;
        }

        if fstype == "virtiofs" {
            virtiofs_count += 1;
            if mount_point != "/var/home/core/sky-stage" || source != expected_tag {
                return false;
            }
        }
    }

    virtiofs_count == 1
}

pub fn validate_guest_constraints(
    observations: &[crate::oci_probe::Capture],
    expected: &GuestExpected<'_>,
) -> Result<GuestSnapshot, &'static str> {
    if observations.len() != 11 {
        return Err(GUEST_BOUNDS);
    }
    let tag_len = expected.share_tag.as_bytes().len();
    if tag_len < 1 || tag_len > 64 {
        return Err(GUEST_BOUNDS);
    }
    for obs in observations {
        if obs.stdout.len() > 65536 || obs.stderr.len() > 65536 {
            return Err(GUEST_BOUNDS);
        }
    }

    let m_bytes = &observations[9].stdout;
    let mut phys_lines = 0usize;
    for &b in m_bytes {
        if b == b'\n' {
            phys_lines += 1;
        }
    }
    if !m_bytes.is_empty() && m_bytes[m_bytes.len() - 1] != b'\n' {
        phys_lines += 1;
    }
    if phys_lines > 512 {
        return Err(GUEST_BOUNDS);
    }

    let mut line_start = 0usize;
    for i in 0..m_bytes.len() {
        if m_bytes[i] == b'\n' {
            let line = &m_bytes[line_start..i];
            line_start = i + 1;
            let field_count = line.split(|&b| b == b' ').count();
            if field_count > 128 {
                return Err(GUEST_BOUNDS);
            }
        }
    }
    if line_start < m_bytes.len() {
        let line = &m_bytes[line_start..];
        let field_count = line.split(|&b| b == b' ').count();
        if field_count > 128 {
            return Err(GUEST_BOUNDS);
        }
    }

    if expected.share_tag.len() != 36 {
        return Err(INVALID_GUEST);
    }
    let mut tag_arr = [0u8; 36];
    for (i, &b) in expected.share_tag.as_bytes().iter().enumerate() {
        if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
            return Err(INVALID_GUEST);
        }
        tag_arr[i] = b;
    }

    if expected.guest_uid < 1 || expected.guest_uid > 2147483647 {
        return Err(INVALID_GUEST);
    }
    if expected.guest_gid < 1 || expected.guest_gid > 2147483647 {
        return Err(INVALID_GUEST);
    }

    for obs in observations {
        if obs.status != crate::oci_probe::CaptureStatus::Completed {
            return Err(INVALID_GUEST);
        }
        if obs.exit_code != Some(0) {
            return Err(INVALID_GUEST);
        }
        if !obs.child_reaped || !obs.pipes_closed || !obs.output_complete {
            return Err(INVALID_GUEST);
        }
        if obs.unreaped_child.is_some() {
            return Err(INVALID_GUEST);
        }
        if obs.signals_before_reap != 0 || obs.signals_after_reap != 0 {
            return Err(INVALID_GUEST);
        }
        if obs.scope_cleanup_verified {
            return Err(INVALID_GUEST);
        }
        if !obs.wall_seconds.is_finite() || obs.wall_seconds < 0.0 || obs.wall_seconds > 10.0 {
            return Err(INVALID_GUEST);
        }
        if !obs.stderr.is_empty() {
            return Err(INVALID_GUEST);
        }
    }

    let boot_before = guest_validate_boot_id(&observations[0].stdout).ok_or(INVALID_GUEST)?;
    let boot_after = guest_validate_boot_id(&observations[10].stdout).ok_or(INVALID_GUEST)?;
    if boot_before != boot_after {
        return Err(INVALID_GUEST);
    }

    let uid_raw = guest_strip_single_trailing_lf(&observations[1].stdout).ok_or(INVALID_GUEST)?;
    let uid_str = std::str::from_utf8(uid_raw).map_err(|_| INVALID_GUEST)?;
    let uid_val = guest_parse_canonical_u32(uid_str).ok_or(INVALID_GUEST)?;
    if uid_val != expected.guest_uid {
        return Err(INVALID_GUEST);
    }

    let gid_raw = guest_strip_single_trailing_lf(&observations[2].stdout).ok_or(INVALID_GUEST)?;
    let gid_str = std::str::from_utf8(gid_raw).map_err(|_| INVALID_GUEST)?;
    let gid_val = guest_parse_canonical_u32(gid_str).ok_or(INVALID_GUEST)?;
    if gid_val != expected.guest_gid {
        return Err(INVALID_GUEST);
    }

    let findmnt_raw =
        guest_strip_single_trailing_lf(&observations[3].stdout).ok_or(INVALID_GUEST)?;
    let findmnt_str = std::str::from_utf8(findmnt_raw).map_err(|_| INVALID_GUEST)?;
    let mut findmnt_tokens = findmnt_str.split(' ');
    let f_tok1 = findmnt_tokens.next().ok_or(INVALID_GUEST)?;
    let f_tok2 = findmnt_tokens.next().ok_or(INVALID_GUEST)?;
    let f_tok3 = findmnt_tokens.next().ok_or(INVALID_GUEST)?;
    if findmnt_tokens.next().is_some() {
        return Err(INVALID_GUEST);
    }
    if f_tok1 != expected.share_tag || f_tok2 != "/var/home/core/sky-stage" || f_tok3 != "virtiofs"
    {
        return Err(INVALID_GUEST);
    }

    let readlink_raw =
        guest_strip_single_trailing_lf(&observations[4].stdout).ok_or(INVALID_GUEST)?;
    let readlink_str = std::str::from_utf8(readlink_raw).map_err(|_| INVALID_GUEST)?;
    if readlink_str != "/var/home/core/sky-stage" {
        return Err(INVALID_GUEST);
    }

    let (stage_dev, stage_ino) = guest_validate_stat(
        &observations[5].stdout,
        expected.guest_uid,
        expected.guest_gid,
    )
    .ok_or(INVALID_GUEST)?;

    if !observations[6].stdout.is_empty() {
        return Err(INVALID_GUEST);
    }
    if !observations[7].stdout.is_empty() {
        return Err(INVALID_GUEST);
    }
    if !observations[8].stdout.is_empty() {
        return Err(INVALID_GUEST);
    }

    if !guest_validate_mountinfo(&observations[9].stdout, expected.share_tag) {
        return Err(INVALID_GUEST);
    }

    Ok(GuestSnapshot {
        boot_id: boot_before,
        share_tag: tag_arr,
        guest_uid: expected.guest_uid,
        guest_gid: expected.guest_gid,
        stage_dev,
        stage_ino,
    })
}
