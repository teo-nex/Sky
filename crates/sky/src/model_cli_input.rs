// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

const INVALID_INPUT: &str = "INVALID_INPUT";

pub fn read_public_input(
    root: &crate::native_fs::Root,
    name: &str,
    max_bytes: usize,
) -> Result<crate::native_fs::FileSnapshot, &'static str> {
    if !(1..=131072).contains(&max_bytes) {
        return Err(INVALID_INPUT);
    }

    let name_bytes = name.as_bytes();
    if !(1..=128).contains(&name_bytes.len()) {
        return Err(INVALID_INPUT);
    }

    if name_bytes[0] == b'.' {
        return Err(INVALID_INPUT);
    }

    for &b in name_bytes {
        let is_valid = b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.';
        if !is_valid {
            return Err(INVALID_INPUT);
        }
    }

    let first = match root.read(name, max_bytes) {
        Ok(Some(snap)) => {
            if snap.bytes.is_empty() {
                return Err(INVALID_INPUT);
            }
            snap
        }
        _ => return Err(INVALID_INPUT),
    };

    let second = match root.read(name, max_bytes) {
        Ok(Some(snap)) => snap,
        _ => return Err(INVALID_INPUT),
    };

    if first != second {
        return Err(INVALID_INPUT);
    }

    Ok(first)
}

pub struct Inputs {
    pub config: crate::model_client::Config,
    pub request: crate::json::JsonValue,
}

pub fn load(
    root: &crate::native_fs::Root,
    route_name: &str,
    request_name: &str,
    draft: &crate::sealed::Budgets,
    policy: &crate::sealed::Budgets,
) -> Result<Inputs, &'static str> {
    let route_len = route_name.as_bytes().len();
    let request_len = request_name.as_bytes().len();
    if !(1..=128).contains(&route_len) || !(1..=128).contains(&request_len) {
        return Err(INVALID_INPUT);
    }
    if route_name == request_name {
        return Err(INVALID_INPUT);
    }

    let route_snap1 = read_public_input(root, route_name, 16384)?;
    let req_snap1 = read_public_input(root, request_name, 131072)?;

    if (route_snap1.dev, route_snap1.inode) == (req_snap1.dev, req_snap1.inode) {
        return Err(INVALID_INPUT);
    }

    let route_snap2 = read_public_input(root, route_name, 16384)?;
    let req_snap2 = read_public_input(root, request_name, 131072)?;

    if route_snap1 != route_snap2 || req_snap1 != req_snap2 {
        return Err(INVALID_INPUT);
    }

    let route_text = std::str::from_utf8(&route_snap1.bytes).map_err(|_| INVALID_INPUT)?;
    let req_text = std::str::from_utf8(&req_snap1.bytes).map_err(|_| INVALID_INPUT)?;

    let config = crate::model_client::Config::parse(route_text).map_err(|_| INVALID_INPUT)?;
    let mut parser = crate::json::Parser::new(req_text).map_err(|_| INVALID_INPUT)?;
    let request = parser.parse().map_err(|_| INVALID_INPUT)?;

    crate::model_request::validate(&request, draft, policy).map_err(|_| INVALID_INPUT)?;

    Ok(Inputs { config, request })
}

pub fn select(
    catalog: &crate::model_catalog::Catalog,
    model: Option<&str>,
    reasoning: Option<&str>,
    request: crate::json::JsonValue,
    draft: &crate::sealed::Budgets,
    policy: &crate::sealed::Budgets,
) -> Result<Inputs, &'static str> {
    let config = catalog
        .select(model, reasoning)
        .map_err(|_| INVALID_INPUT)?;
    crate::model_request::validate(&request, draft, policy).map_err(|e| {
        if e == crate::model_loop::CONTEXT_LIMIT {
            crate::model_loop::CONTEXT_LIMIT
        } else {
            INVALID_INPUT
        }
    })?;
    Ok(Inputs { config, request })
}
