// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

/// How far an atomic mutation primitive progressed before it failed, and
/// therefore what reversal state the destination is actually in.
///
/// A non-`Ok` return NEVER implies "nothing was mutated": the atomic exchange
/// may already have been performed and then only partially reversed. Callers
/// that apply and roll back several destinations (the verified-source launcher)
/// must use this classification to fail closed instead of assuming a clean
/// rollback. `LeftMutated` always means manual recovery is required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationProgress {
    /// The atomic exchange never happened; the destination is untouched.
    NotExchanged,
    /// The exchange happened but the primitive verifiably reversed it: after the
    /// inverse exchange the restored destination was re-read and matched the
    /// original content hash, permission mode and dev/inode identity.
    Reversed,
    /// The exchange happened and could not be verifiably reversed; the
    /// destination is left mutated (or its reversal could not be proven) and
    /// requires manual recovery.
    LeftMutated,
}

/// Structured error for the mode-fenced mutation primitives. Carries how far the
/// primitive got so callers never mistake a partial mutation for a clean no-op.
#[derive(Debug, Clone)]
pub struct MutationError {
    pub message: String,
    pub progress: MutationProgress,
    /// Hidden in-place recovery file name (`.sky_replace_tmp*` / `.sky_remove_tmp*`)
    /// that survives inside the destination directory when one is preserved.
    pub recovery: Option<String>,
}

impl MutationError {
    pub fn not_exchanged(message: String) -> Self {
        Self {
            message,
            progress: MutationProgress::NotExchanged,
            recovery: None,
        }
    }

    pub fn reversed(message: String) -> Self {
        Self {
            message,
            progress: MutationProgress::Reversed,
            recovery: None,
        }
    }

    pub fn left_mutated(message: String, recovery: Option<String>) -> Self {
        Self {
            message,
            progress: MutationProgress::LeftMutated,
            recovery,
        }
    }

    /// True when the destination is left mutated and requires manual recovery.
    pub fn is_left_mutated(&self) -> bool {
        self.progress == MutationProgress::LeftMutated
    }

    /// Flatten to the legacy plain-text error for callers that only propagate a
    /// message. The recovery location is already embedded in the text.
    pub fn into_message(self) -> String {
        self.message
    }
}

impl std::fmt::Display for MutationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
