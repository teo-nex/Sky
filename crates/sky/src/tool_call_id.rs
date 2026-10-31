// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub fn validate(id: &str) -> Result<(), &'static str> {
    let mut count = 0;
    for ch in id.chars().take(65) {
        if ch.is_control() {
            return Err("INVALID_TOOL_CALL_ID");
        }
        count += 1;
    }
    if (1..=64).contains(&count) {
        Ok(())
    } else {
        Err("INVALID_TOOL_CALL_ID")
    }
}
