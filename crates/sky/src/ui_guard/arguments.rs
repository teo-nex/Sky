// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{
    INVALID_ARGUMENTS, JsonValue, UI_BOUNDS_EXCEEDED, UiKind, parse_lexical_u64, valid_id,
    validate_destination,
};

pub(super) struct ParsedArgs<'a> {
    pub(super) host: &'a str,
    pub(super) surface: &'a str,
    pub(super) revision: u64,
    pub(super) reference: &'a str,
    pub(super) action: &'a str,
    pub(super) destination: &'a str,
    pub(super) value: Option<&'a str>,
}

pub(super) fn parse_validate_args<'a>(args: &'a JsonValue) -> Result<ParsedArgs<'a>, &'static str> {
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
                if (key_mask & 1) != 0 {
                    return Err(INVALID_ARGUMENTS);
                }
                key_mask |= 1;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "surface" => {
                if (key_mask & 2) != 0 {
                    return Err(INVALID_ARGUMENTS);
                }
                key_mask |= 2;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "revision" => {
                if (key_mask & 4) != 0 {
                    return Err(INVALID_ARGUMENTS);
                }
                key_mask |= 4;
                match v {
                    JsonValue::Number(s) => {
                        if s.len() > 20 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "ref" => {
                if (key_mask & 8) != 0 {
                    return Err(INVALID_ARGUMENTS);
                }
                key_mask |= 8;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "action" => {
                if (key_mask & 16) != 0 {
                    return Err(INVALID_ARGUMENTS);
                }
                key_mask |= 16;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 64 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "destination" => {
                if (key_mask & 32) != 0 {
                    return Err(INVALID_ARGUMENTS);
                }
                key_mask |= 32;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 2048 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
                    }
                    _ => return Err(INVALID_ARGUMENTS),
                }
            }
            "value" => {
                if (key_mask & 64) != 0 {
                    return Err(INVALID_ARGUMENTS);
                }
                key_mask |= 64;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 4096 {
                            return Err(UI_BOUNDS_EXCEEDED);
                        }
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
            "host" => {
                host = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "surface" => {
                surface = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "revision" => {
                rev_str = match v {
                    JsonValue::Number(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "ref" => {
                reference = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "action" => {
                action = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "destination" => {
                destination = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "value" => {
                value = Some(match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                })
            }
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
            Some(v) if !v.is_empty() => {}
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

pub fn validate_tool_arguments(kind: UiKind, args: &JsonValue) -> Result<(), &'static str> {
    if let JsonValue::Object(pairs) = args {
        let is_observe = pairs
            .iter()
            .any(|(k, v)| k == "action" && v.as_str() == Some("observe"));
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
