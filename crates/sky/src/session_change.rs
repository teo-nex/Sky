// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::file_state::compute_revision;
use crate::json::JsonValue;
use crate::patch_text::{
    ERR_INVALID_ARGUMENTS, ERR_INVALID_UTF8, ERR_PATCH_NOT_UNIQUE, ERR_SIZE_LIMIT, create_bytes,
    delete_new, replace,
};
use crate::session::{DENIED, FILE_NOT_FOUND, INTEGRITY_ERROR, INVALID_ARGUMENTS, Session};
use crate::tool_protocol::{error_response, ok_response};

pub const FILE_EXISTS: &str = "FILE_EXISTS";
pub const MUTATION_ERROR: &str = "MUTATION_ERROR";
pub const STALE_READ: &str = "STALE_READ";
pub(crate) const WRITE_ARGUMENTS_MESSAGE: &str = "write requires exactly path (string) and content (string). Nothing was written; retry write with both fields before verification.";
pub(crate) const EMPTY_WRITE_MESSAGE: &str = "Empty write would erase an existing nonempty file. Nothing changed; the read receipt remains valid. Supply the complete replacement content. For intentional removal, use edit with an explicit replace or delete action.";
pub(crate) const MISSING_REPLACEMENT_MESSAGE: &str = r#"The replace call is missing the required "new" string. To remove the matched text, resend the same path and old with "new": "". To substitute text, set "new" to the replacement."#;
#[cfg(feature = "study-atomic-edits")]
pub(crate) const EDIT_ARGUMENTS_MESSAGE: &str = "Single edit requires action (create/replace/delete), path and new; replace also needs old; delete needs new=\"\". batch_replace requires action, path and edits:[{old,new}], with no top-level old; set top-level new to null or omit it. Omit sha256; Sky validates the current receipt itself. Nothing changed; correct the arguments in this session.";

fn invalid_write_arguments(id: &str) -> JsonValue {
    let mut response = error_response(Some(id), INVALID_ARGUMENTS);
    if let JsonValue::Object(fields) = &mut response
        && let Some((_, message)) = fields.iter_mut().find(|(key, _)| key == "message")
    {
        *message = JsonValue::String(WRITE_ARGUMENTS_MESSAGE.into());
    }
    response
}

pub fn dispatch(session: &mut Session, id: &str, args: &JsonValue) -> JsonValue {
    #[cfg(feature = "study-atomic-edits")]
    if args.get("action").and_then(JsonValue::as_str) == Some("batch_replace") {
        return dispatch_batch(session, id, args);
    }
    #[cfg(feature = "study-atomic-edits")]
    if args.get("sha256").is_some() {
        let (mutation, expected) = match crate::atomic_edits::single_with_hash(args) {
            Ok(value) => value,
            Err(code) => return error_response(Some(id), code),
        };
        return mutate(session, id, &mutation, MutationMode::Change(Some(expected)));
    }
    mutate(session, id, args, MutationMode::Change(None))
}

#[cfg(feature = "study-atomic-edits")]
fn dispatch_batch(session: &mut Session, id: &str, args: &JsonValue) -> JsonValue {
    let batch = match crate::atomic_edits::parse(args) {
        Ok(batch) => batch,
        Err(code) => return error_response(Some(id), code),
    };
    if !session.state.can_write(batch.path) {
        return error_response(Some(id), DENIED);
    }
    let snapshot = match session.state.read(batch.path) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return error_response(Some(id), FILE_NOT_FOUND),
        Err(_) => {
            session.gate.close();
            return error_response(Some(id), INTEGRITY_ERROR);
        }
    };
    if batch
        .sha256
        .is_some_and(|expected| expected != snapshot.sha256)
        || session.fresh_reads.get(batch.path) != Some(&snapshot.sha256)
    {
        return error_response(Some(id), STALE_READ);
    }
    let bytes = match crate::atomic_edits::apply_detailed(&snapshot.bytes, &batch) {
        Ok(bytes) => bytes,
        Err(failure) => {
            let mut response = error_response(Some(id), map_patch_error(&failure.code));
            if let (Some(message), JsonValue::Object(fields)) = (failure.message, &mut response)
                && let Some((_, value)) = fields.iter_mut().find(|(key, _)| key == "message")
            {
                *value = JsonValue::String(message);
            }
            return response;
        }
    };
    let content = match String::from_utf8(bytes) {
        Ok(content) => content,
        Err(_) => return error_response(Some(id), ERR_INVALID_UTF8),
    };
    // Reuse the existing write path: it rechecks live freshness, creates the
    // original backup, atomically writes and verifies the actual resulting SHA.
    let write = JsonValue::Object(vec![
        ("action".into(), JsonValue::String("write".into())),
        ("path".into(), JsonValue::String(batch.path.into())),
        ("new".into(), JsonValue::String(content)),
    ]);
    // A validated batch names each exact old fragment and deliberately may
    // replace the whole file with empty bytes. It is not a bare empty write.
    let mut receipt = mutate(session, id, &write, MutationMode::Batch(&snapshot.sha256));
    if receipt.get("ok").and_then(JsonValue::as_bool) == Some(true)
        && let JsonValue::Object(fields) = &mut receipt
        && let Some((_, action)) = fields.iter_mut().find(|(key, _)| key == "action")
    {
        *action = JsonValue::String("batch_replace".into());
    }
    receipt
}

pub fn dispatch_write(session: &mut Session, id: &str, args: &JsonValue) -> JsonValue {
    let fields = match args.as_object() {
        Some(fields) if fields.len() == 2 => fields,
        _ => return invalid_write_arguments(id),
    };
    let (mut path, mut content) = (None, None);
    for (key, value) in fields {
        match key.as_str() {
            "path" if path.is_none() => path = value.as_str(),
            "content" if content.is_none() => content = value.as_str(),
            _ => return invalid_write_arguments(id),
        }
    }
    let (Some(path), Some(content)) = (path, content) else {
        return invalid_write_arguments(id);
    };
    let mutation = JsonValue::Object(vec![
        ("action".into(), JsonValue::String("write".into())),
        ("path".into(), JsonValue::String(path.into())),
        ("new".into(), JsonValue::String(content.into())),
    ]);
    mutate(session, id, &mutation, MutationMode::Write)
}

#[derive(Clone, Copy)]
enum MutationMode<'a> {
    Change(Option<&'a str>),
    Write,
    #[cfg(feature = "study-atomic-edits")]
    Batch(&'a str),
}

impl MutationMode<'_> {
    // Check the same snapshot used to select create vs replace. Staged
    // replacements must never create a file if the original disappeared.
    fn check_snapshot(self, actual: Option<&str>) -> Result<(), &'static str> {
        let expected = match self {
            Self::Write | Self::Change(None) => return Ok(()),
            Self::Change(Some(hash)) => hash,
            #[cfg(feature = "study-atomic-edits")]
            Self::Batch(hash) => hash,
        };
        match actual {
            Some(hash) if hash == expected => Ok(()),
            Some(_) => Err(STALE_READ),
            None => Err(FILE_NOT_FOUND),
        }
    }
}

fn mutate(session: &mut Session, id: &str, args: &JsonValue, mode: MutationMode<'_>) -> JsonValue {
    let map = match args.as_object() {
        Some(m) => m,
        None => return error_response(Some(id), INVALID_ARGUMENTS),
    };

    let mut action_opt: Option<String> = None;
    let mut path_opt: Option<String> = None;
    let mut old_opt: Option<String> = None;
    let mut new_opt: Option<String> = None;

    for (k, v) in map {
        match k.as_str() {
            "action" => match v.as_str() {
                Some(s) => action_opt = Some(s.to_string()),
                None => return error_response(Some(id), INVALID_ARGUMENTS),
            },
            "path" => match v.as_str() {
                Some(s) => path_opt = Some(s.to_string()),
                None => return error_response(Some(id), INVALID_ARGUMENTS),
            },
            "old" => match v.as_str() {
                Some(s) => old_opt = Some(s.to_string()),
                None => return error_response(Some(id), INVALID_ARGUMENTS),
            },
            "new" => match v.as_str() {
                Some(s) => new_opt = Some(s.to_string()),
                None => return error_response(Some(id), INVALID_ARGUMENTS),
            },
            _ => return error_response(Some(id), INVALID_ARGUMENTS),
        }
    }

    let action = match action_opt {
        Some(a) => a,
        None => return error_response(Some(id), INVALID_ARGUMENTS),
    };

    let path = match path_opt {
        Some(p) => p,
        None => return error_response(Some(id), INVALID_ARGUMENTS),
    };

    let new_val = match new_opt {
        Some(n) => n,
        None if action == "replace" && old_opt.is_some() => {
            return crate::tool_protocol::error_response_with_message(
                Some(id),
                INVALID_ARGUMENTS,
                Some(MISSING_REPLACEMENT_MESSAGE),
            );
        }
        None => return error_response(Some(id), INVALID_ARGUMENTS),
    };

    // can_write EXACT validates authority before IO
    if !session.state.can_write(&path) {
        return error_response(Some(id), DENIED);
    }

    let current_snap_opt = match session.state.read(&path) {
        Ok(opt) => opt,
        Err(_) => {
            session.gate.close();
            return error_response(Some(id), INTEGRITY_ERROR);
        }
    };

    if let Err(code) =
        mode.check_snapshot(current_snap_opt.as_ref().map(|snap| snap.sha256.as_str()))
    {
        return error_response(Some(id), code);
    }

    enum CheckedMutation {
        Create(Vec<u8>),
        Replace(Vec<u8>, String),
        Delete(String),
    }

    let mutation = match action.as_str() {
        "write" if !matches!(mode, MutationMode::Change(_)) => {
            let bytes = match create_bytes(&new_val) {
                Ok(bytes) => bytes,
                Err(error) => return error_response(Some(id), map_patch_error(&error)),
            };
            match current_snap_opt {
                Some(snapshot) => {
                    match session.fresh_reads.get(&path) {
                        Some(hash) if hash == &snapshot.sha256 => {}
                        _ => return error_response(Some(id), STALE_READ),
                    }
                    if matches!(mode, MutationMode::Write)
                        && bytes.is_empty()
                        && !snapshot.bytes.is_empty()
                    {
                        let mut response = error_response(Some(id), INVALID_ARGUMENTS);
                        if let JsonValue::Object(fields) = &mut response
                            && let Some((_, message)) =
                                fields.iter_mut().find(|(key, _)| key == "message")
                        {
                            *message = JsonValue::String(EMPTY_WRITE_MESSAGE.into());
                        }
                        return response;
                    }
                    CheckedMutation::Replace(bytes, snapshot.sha256)
                }
                None => CheckedMutation::Create(bytes),
            }
        }
        "create" => {
            if current_snap_opt.is_some() {
                return error_response(Some(id), FILE_EXISTS);
            }
            let bytes = match create_bytes(&new_val) {
                Ok(b) => b,
                Err(e) => {
                    let code = map_patch_error(&e);
                    return error_response(Some(id), code);
                }
            };
            CheckedMutation::Create(bytes)
        }
        "zip" | "sha256sums" if old_opt.is_none() => {
            if let Some(snapshot) = &current_snap_opt
                && session.fresh_reads.get(&path) != Some(&snapshot.sha256)
            {
                return error_response(Some(id), STALE_READ);
            }
            let bytes = match crate::archive_edit::build(session, &action, &path, &new_val) {
                Ok(bytes) => bytes,
                Err(code) => return error_response(Some(id), code),
            };
            match current_snap_opt {
                Some(snapshot) => CheckedMutation::Replace(bytes, snapshot.sha256),
                None => CheckedMutation::Create(bytes),
            }
        }
        "gltf_track" if path.ends_with(".gltf") && old_opt.is_none() => {
            let Some(snap) = current_snap_opt else {
                return error_response(Some(id), FILE_NOT_FOUND);
            };
            if session.fresh_reads.get(&path) != Some(&snap.sha256) {
                return error_response(Some(id), STALE_READ);
            }
            let Some(bytes) = crate::gltf_track::apply(&snap.bytes, &new_val) else {
                return error_response(Some(id), INVALID_ARGUMENTS);
            };
            CheckedMutation::Replace(bytes, snap.sha256)
        }
        "replace" => {
            let snap = match current_snap_opt {
                Some(s) => s,
                None => return error_response(Some(id), FILE_NOT_FOUND),
            };

            let expected_sha = snap.sha256.clone();
            match session.fresh_reads.get(&path) {
                Some(fresh_sha) if fresh_sha == &expected_sha => {}
                _ => return error_response(Some(id), STALE_READ),
            }

            let old_val = match old_opt {
                Some(o) => o,
                None => return error_response(Some(id), INVALID_ARGUMENTS),
            };

            let bytes = match replace(&snap.bytes, &old_val, &new_val) {
                Ok(b) => b,
                Err(e) => {
                    let code = map_patch_error(&e);
                    let mut response = error_response(Some(id), code);
                    if code == ERR_PATCH_NOT_UNIQUE
                        && let JsonValue::Object(fields) = &mut response
                        && let Some((_, message)) =
                            fields.iter_mut().find(|(key, _)| key == "message")
                    {
                        *message = JsonValue::String(
                            crate::patch_text::replace_failure_message(&snap.bytes, &old_val)
                                .to_string(),
                        );
                    }
                    return response;
                }
            };
            CheckedMutation::Replace(bytes, expected_sha)
        }
        "delete" => {
            let snap = match current_snap_opt {
                Some(s) => s,
                None => return error_response(Some(id), FILE_NOT_FOUND),
            };

            let expected_sha = snap.sha256.clone();
            match session.fresh_reads.get(&path) {
                Some(fresh_sha) if fresh_sha == &expected_sha => {}
                _ => return error_response(Some(id), STALE_READ),
            }

            if let Err(e) = delete_new(&new_val) {
                let code = map_patch_error(&e);
                return error_response(Some(id), code);
            }
            CheckedMutation::Delete(expected_sha)
        }
        _ => return error_response(Some(id), INVALID_ARGUMENTS),
    };

    let original = match session.state.original(&path) {
        Ok(orig_opt) => orig_opt.cloned(),
        Err(_) => {
            session.gate.close();
            return error_response(Some(id), INTEGRITY_ERROR);
        }
    };

    if session
        .backups
        .ensure(&session.state.private, &path, original.as_ref())
        .is_err()
    {
        session.gate.close();
        session.state.poisoned = true;
        return error_response(Some(id), INTEGRITY_ERROR);
    }

    let actual_sha: Option<String> = match mutation {
        CheckedMutation::Create(bytes) => {
            // Recreating a selected original must preserve its sealed mode,
            // just like replacement. Delivery rejects metadata-only changes.
            let mode = original
                .as_ref()
                .map_or(session.new_file_mode, |snapshot| snapshot.mode);
            match session.state.source.create(&path, &bytes, mode) {
                Ok(snap) => Some(snap.sha256),
                Err(_) => {
                    session.gate.close();
                    session.state.poisoned = true;
                    return error_response(Some(id), MUTATION_ERROR);
                }
            }
        }
        CheckedMutation::Replace(bytes, expected_sha) => {
            match session.state.source.replace(&path, &expected_sha, &bytes) {
                Ok(snap) => Some(snap.sha256),
                Err(_) => {
                    session.gate.close();
                    session.state.poisoned = true;
                    return error_response(Some(id), MUTATION_ERROR);
                }
            }
        }
        CheckedMutation::Delete(expected_sha) => {
            match session.state.source.remove(&path, &expected_sha) {
                Ok(()) => None,
                Err(_) => {
                    session.gate.close();
                    session.state.poisoned = true;
                    return error_response(Some(id), MUTATION_ERROR);
                }
            }
        }
    };

    session
        .state
        .hashes
        .insert(path.clone(), actual_sha.clone());
    // The trusted filesystem has verified the exact bytes just written. Keep
    // that version as the caller's receipt; normal refresh still invalidates
    // it on an external change. Deletion never establishes a fresh file.
    if cfg!(feature = "study-post-write-receipt") {
        match actual_sha.as_ref() {
            Some(hash) => {
                session.fresh_reads.insert(path.clone(), hash.clone());
            }
            None => {
                session.fresh_reads.remove(&path);
            }
        }
    } else {
        session.fresh_reads.remove(&path);
    }

    session.state.revision = compute_revision(
        &session.state.hashes,
        &session.state.validated.snapshot.project_rules,
        &session.state.validated.digest,
        &session.state.validated.operator_sha256,
    );

    let sha_val = match actual_sha {
        Some(s) => JsonValue::String(s),
        None => JsonValue::Null,
    };

    let fields = vec![
        ("path".to_string(), JsonValue::String(path)),
        ("action".to_string(), JsonValue::String(action)),
        ("write_verified".to_string(), JsonValue::Bool(true)),
        ("sha256".to_string(), sha_val),
        (
            "revision".to_string(),
            JsonValue::String(session.state.revision.clone()),
        ),
    ];

    ok_response(id, fields)
}

fn map_patch_error(e: &str) -> &'static str {
    match e {
        ERR_SIZE_LIMIT => ERR_SIZE_LIMIT,
        ERR_INVALID_UTF8 => ERR_INVALID_UTF8,
        ERR_PATCH_NOT_UNIQUE => ERR_PATCH_NOT_UNIQUE,
        ERR_INVALID_ARGUMENTS => INVALID_ARGUMENTS,
        _ => INVALID_ARGUMENTS,
    }
}

#[cfg(all(test, feature = "study-atomic-edits"))]
#[test]
fn staged_edits_require_the_original_snapshot_at_commit() {
    for mode in [
        MutationMode::Batch("prior"),
        MutationMode::Change(Some("prior")),
    ] {
        assert_eq!(mode.check_snapshot(None), Err(FILE_NOT_FOUND));
        assert_eq!(mode.check_snapshot(Some("other")), Err(STALE_READ));
        assert_eq!(mode.check_snapshot(Some("prior")), Ok(()));
    }
    assert_eq!(MutationMode::Write.check_snapshot(None), Ok(()));
}
