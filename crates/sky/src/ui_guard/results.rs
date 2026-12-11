// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{
    INVALID_ARGUMENTS, JsonValue, Snapshot, UI_BOUNDS_EXCEEDED, UI_DENIED, UI_EXPIRED, UI_OBSERVED,
    UI_PERMISSION_DENIED, UI_POSTCONDITION_UNVERIFIED, UI_STALE, UI_VERIFIED, UiKind,
    parse_lexical_u64,
};

pub fn validate_tool_result(
    id: &str,
    kind: UiKind,
    result: &JsonValue,
) -> Result<(), &'static str> {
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

pub(super) fn validate_snapshot_val(
    expected_kind: UiKind,
    val: &JsonValue,
) -> Result<(), &'static str> {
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
