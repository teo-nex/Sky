// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Commands deliberately left out of this draft.

pub fn not_ported(command: &str, hint: &str) -> Result<(), String> {
    Err(format!(
        "The '{command}' command is not ported yet in sky-rs. {hint}"
    ))
}
