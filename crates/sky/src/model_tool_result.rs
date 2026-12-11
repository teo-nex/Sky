// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Model-facing tool results. Validate the complete result before projecting a bounded history entry.

mod budget;
mod diagnostics;
pub use budget::{
    CONTEXT_LIMIT, PROTOCOL_ERROR, canonical_len, counter, escaped_len, i32_exit, json_number,
    wall_seconds,
};
mod fields;
pub use fields::{pr_bool, pr_field, pr_hex, pr_id, pr_object, pr_public_checks, pr_string};
mod commands;
pub use commands::{pr_command, pr_receipts};
mod task;
pub use task::{rt_task_action, rt_task_shape};
mod validation;
pub(crate) use validation::rv_code;
pub use validation::validate;
mod projection;
pub use projection::project;
mod history;
pub use history::{ph_public_result, ph_wrapper, validate_public_history};

#[cfg(test)]
mod recovery_hint_tests;
