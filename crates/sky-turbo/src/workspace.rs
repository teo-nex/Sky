use crate::contract::{
    blake3_hex, is_create_allowed, is_read_allowed, is_write_allowed, sha256_hex, validate_rel_path,
};
use crate::types::{
    Contract, MAX_FILE_BYTES, MAX_RETURN_ARTIFACT_BYTES, MAX_TOTAL_SNAPSHOT_BYTES, SkyError,
    SkyResult, VerifiedArtifact,
};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Workspace {
    pub project_dir: PathBuf,
    pub candidate_dir: PathBuf,
    pub contract: Contract,
}

fn map_io(op: &str, path: &Path, err: std::io::Error) -> SkyError {
    SkyError::Io(format!("{op} '{}': {err}", path.display()))
}

fn ensure_parent_dir(full_path: &Path) -> SkyResult<()> {
    if let Some(parent) = full_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| map_io("mkdir", parent, e))?;
    }
    Ok(())
}

fn copy_declared_file(
    project_dir: &Path,
    candidate_dir: &Path,
    rel: &str,
    total_bytes: &mut usize,
) -> SkyResult<()> {
    let src = project_dir.join(rel);
    let dst = candidate_dir.join(rel);
    let data = fs::read(&src).map_err(|e| map_io("read", &src, e))?;
    if data.len() > MAX_FILE_BYTES {
        return Err(SkyError::InvalidContract(format!(
            "input file '{rel}' exceeds 4 MiB bound ({} bytes)",
            data.len()
        )));
    }
    *total_bytes += data.len();
    if *total_bytes > MAX_TOTAL_SNAPSHOT_BYTES {
        return Err(SkyError::InvalidContract(
            "total workspace snapshot exceeds 32 MiB bound".into(),
        ));
    }
    ensure_parent_dir(&dst)?;
    fs::write(&dst, data).map_err(|e| map_io("write", &dst, e))
}

#[cfg(unix)]
fn overlay_readonly_siblings(
    project_dir: &Path,
    candidate_dir: &Path,
    cur_rel: &Path,
    write_set: &HashSet<String>,
    write_ancestors: &HashSet<String>,
) {
    const OVERLAY_SKIP: &[&str] = &[
        ".git",
        ".hg",
        ".svn",
        "target",
        "node_modules",
        "__pycache__",
        ".venv",
        "venv",
        ".sky-turbo",
        ".sky",
        ".blood",
    ];
    let src_dir = if cur_rel.as_os_str().is_empty() {
        project_dir.to_path_buf()
    } else {
        project_dir.join(cur_rel)
    };
    let dst_dir = if cur_rel.as_os_str().is_empty() {
        candidate_dir.to_path_buf()
    } else {
        candidate_dir.join(cur_rel)
    };
    let Ok(entries) = fs::read_dir(&src_dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if OVERLAY_SKIP.contains(&name_str)
            || name_str.starts_with(".env")
            || name_str.starts_with(".sky")
        {
            continue;
        }
        let child_rel = if cur_rel.as_os_str().is_empty() {
            PathBuf::from(name_str)
        } else {
            cur_rel.join(name_str)
        };
        let child_rel_str = child_rel.to_string_lossy().replace('\\', "/");
        if write_set.contains(&child_rel_str) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst_dir.join(name_str);
        if write_ancestors.contains(&child_rel_str) && src_path.is_dir() {
            let _ = fs::create_dir_all(&dst_path);
            overlay_readonly_siblings(
                project_dir,
                candidate_dir,
                &child_rel,
                write_set,
                write_ancestors,
            );
        } else if !dst_path.exists() && dst_path.symlink_metadata().is_err() {
            let _ = std::os::unix::fs::symlink(&src_path, &dst_path);
        }
    }
}

fn should_enable_project_overlay(project_dir: &Path, contract: &Contract) -> bool {
    if contract.scope_dir.is_some() {
        return true;
    }
    const MARKERS: &[&str] = &[
        "pyproject.toml",
        "setup.py",
        "Cargo.toml",
        "go.mod",
        "package.json",
        "Makefile",
    ];
    if MARKERS.iter().any(|m| project_dir.join(m).is_file()) {
        return true;
    }
    // Also detect Python packages (__init__.py in parent dir of any write path)
    for rel in &contract.write_paths {
        if let Some(parent) = Path::new(rel).parent()
            && !parent.as_os_str().is_empty()
            && project_dir.join(parent).join("__init__.py").is_file()
        {
            return true;
        }
    }
    false
}

pub fn prepare_workspace(contract: &Contract, runs_root: &Path) -> SkyResult<Workspace> {
    let candidate_dir = runs_root.join(&contract.request_id).join("candidate");
    if candidate_dir.exists() {
        fs::remove_dir_all(&candidate_dir).map_err(|e| map_io("remove_tree", &candidate_dir, e))?;
    }
    fs::create_dir_all(&candidate_dir).map_err(|e| map_io("mkdir", &candidate_dir, e))?;

    let project_dir = PathBuf::from(&contract.project);
    let mut copied = HashSet::new();
    let mut total_bytes = 0usize;

    for rel in contract
        .read_paths
        .iter()
        .chain(contract.check_inputs.iter())
        .chain(contract.write_paths.iter())
    {
        if copied.insert(rel.as_str()) {
            copy_declared_file(&project_dir, &candidate_dir, rel, &mut total_bytes)?;
        }
    }
    for rel in &contract.create_paths {
        ensure_parent_dir(&candidate_dir.join(rel))?;
    }

    // Sparse O(depth) read-only symlink overlay for real multi-file repos so checks
    // (pytest/python imports/cargo/go/npm) can import untouched sibling modules with
    // zero copy overhead while write/create paths remain 100% isolated copies.
    #[cfg(unix)]
    if should_enable_project_overlay(&project_dir, contract) {
        let mut write_set = HashSet::new();
        let mut write_ancestors = HashSet::new();
        for rel in contract
            .write_paths
            .iter()
            .chain(contract.create_paths.iter())
            .chain(contract.read_paths.iter())
            .chain(contract.check_inputs.iter())
        {
            write_set.insert(rel.clone());
            let mut cur = Path::new(rel).parent();
            while let Some(p) = cur {
                if p.as_os_str().is_empty() {
                    break;
                }
                write_ancestors.insert(p.to_string_lossy().replace('\\', "/"));
                cur = p.parent();
            }
        }
        overlay_readonly_siblings(
            &project_dir,
            &candidate_dir,
            Path::new(""),
            &write_set,
            &write_ancestors,
        );
    }

    Ok(Workspace {
        project_dir,
        candidate_dir,
        contract: contract.clone(),
    })
}

pub fn format_binary_hex_page(data: &[u8], start_row: usize, end_row: usize) -> String {
    let total_rows = data.len().div_ceil(16);
    let first = start_row.saturating_sub(1);
    let last = if end_row == 0 || end_row > total_rows {
        total_rows
    } else {
        end_row
    };
    let mut out = format!(
        "[binary {} bytes, rows {}..{} of {}]\n",
        data.len(),
        if first < last { first + 1 } else { 0 },
        last,
        total_rows
    );
    for row in first..last {
        if out.len() >= 1024 {
            out.push_str(&format!("next={}\n", row + 1));
            break;
        }
        let off = row * 16;
        let row_end = (off + 16).min(data.len());
        out.push_str(&format!("{}: ", row + 1));
        for (idx, b) in data[off..row_end].iter().enumerate() {
            if idx > 0 {
                out.push(' ');
            }
            out.push_str(&format!("{b:02x}"));
        }
        out.push('\n');
    }
    out
}

pub fn read_scoped(
    ws: &Workspace,
    rel: &str,
    start_line: usize,
    end_line: usize,
) -> SkyResult<String> {
    validate_rel_path(rel)?;
    if !is_read_allowed(&ws.contract, rel) {
        return Err(SkyError::ScopeViolation {
            path: rel.into(),
            message: "path is outside read scope".into(),
        });
    }
    let full = ws.candidate_dir.join(rel);
    let raw = fs::read(&full).map_err(|e| map_io("read", &full, e))?;
    if raw.contains(&0) {
        return Ok(format_binary_hex_page(&raw, start_line, end_line));
    }
    let Ok(text) = std::str::from_utf8(&raw) else {
        return Ok(format_binary_hex_page(&raw, start_line, end_line));
    };
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let s = if start_line == 0 { 1 } else { start_line };
    let e = if end_line == 0 || end_line > total {
        total
    } else {
        end_line
    };
    let mut out = String::new();
    if s <= e && total > 0 {
        for idx in (s - 1)..e {
            out.push_str(&format!("{}| {}\n", idx + 1, lines[idx]));
        }
    }
    Ok(out)
}

pub fn write_scoped(ws: &Workspace, rel: &str, content: &str) -> SkyResult<usize> {
    validate_rel_path(rel)?;
    if !(is_write_allowed(&ws.contract, rel) || is_create_allowed(&ws.contract, rel)) {
        return Err(SkyError::ScopeViolation {
            path: rel.into(),
            message: "path is outside write/create scope".into(),
        });
    }
    let bytes = content.as_bytes();
    if bytes.len() > MAX_FILE_BYTES {
        return Err(SkyError::BudgetExceeded(format!(
            "write to '{rel}' exceeds 4 MiB file limit"
        )));
    }
    let full = ws.candidate_dir.join(rel);
    ensure_parent_dir(&full)?;
    fs::write(&full, bytes).map_err(|e| map_io("write", &full, e))?;
    Ok(bytes.len())
}

fn try_unique_trimmed_replace(existing: &str, target: &str, replacement: &str) -> Option<String> {
    let target_lines: Vec<&str> = target.lines().map(str::trim).collect();
    if target_lines.is_empty() {
        return None;
    }
    let orig_lines: Vec<&str> = existing.lines().collect();
    if target_lines.len() > orig_lines.len() {
        return None;
    }
    let mut match_pos: Option<usize> = None;
    for i in 0..=orig_lines.len() - target_lines.len() {
        let all_match = target_lines
            .iter()
            .enumerate()
            .all(|(k, tl)| orig_lines[i + k].trim() == *tl);
        if all_match {
            if match_pos.is_some() {
                return None; // Ambiguous (>=2 matches): fail closed
            }
            match_pos = Some(i);
        }
    }
    let pos = match_pos?;
    let mut out_lines: Vec<String> = Vec::with_capacity(orig_lines.len());
    for line in &orig_lines[..pos] {
        out_lines.push((*line).to_string());
    }
    for line in replacement.lines() {
        out_lines.push(line.to_string());
    }
    for line in &orig_lines[pos + target_lines.len()..] {
        out_lines.push((*line).to_string());
    }
    let mut joined = out_lines.join("\n");
    if existing.ends_with('\n') {
        joined.push('\n');
    }
    Some(joined)
}

pub fn edit_scoped(ws: &Workspace, rel: &str, target: &str, replacement: &str) -> SkyResult<usize> {
    validate_rel_path(rel)?;
    if !(is_write_allowed(&ws.contract, rel) || is_create_allowed(&ws.contract, rel)) {
        return Err(SkyError::ScopeViolation {
            path: rel.into(),
            message: "path is outside write/create scope".into(),
        });
    }
    if target.is_empty() {
        return Err(SkyError::InvalidContract(
            "edit target cannot be empty".into(),
        ));
    }
    let full = ws.candidate_dir.join(rel);
    let existing = fs::read_to_string(&full).map_err(|e| map_io("read_text", &full, e))?;
    let updated = if existing.contains(target) {
        existing.replace(target, replacement)
    } else if let Some(fuzzy) = try_unique_trimmed_replace(&existing, target, replacement) {
        fuzzy
    } else {
        return Err(SkyError::NotFound(format!(
            "edit target not found in '{rel}'"
        )));
    };
    write_scoped(ws, rel, &updated)
}

pub fn edit_symbol_scoped(
    ws: &Workspace,
    rel: &str,
    symbol: &str,
    replacement: &str,
) -> SkyResult<usize> {
    validate_rel_path(rel)?;
    if !(is_write_allowed(&ws.contract, rel) || is_create_allowed(&ws.contract, rel)) {
        return Err(SkyError::ScopeViolation {
            path: rel.into(),
            message: "path is outside write/create scope".into(),
        });
    }
    let full = ws.candidate_dir.join(rel);
    let existing = fs::read_to_string(&full).map_err(|e| map_io("read_text", &full, e))?;
    let updated = crate::ast_edit::replace_symbol_block(rel, &existing, symbol, replacement)?;
    write_scoped(ws, rel, &updated)
}

pub fn edit_lines_scoped(
    ws: &Workspace,
    rel: &str,
    line_start: usize,
    line_end: usize,
    replacement: &str,
) -> SkyResult<usize> {
    validate_rel_path(rel)?;
    if !(is_write_allowed(&ws.contract, rel) || is_create_allowed(&ws.contract, rel)) {
        return Err(SkyError::ScopeViolation {
            path: rel.into(),
            message: "path is outside write/create scope".into(),
        });
    }
    let full = ws.candidate_dir.join(rel);
    let existing = fs::read_to_string(&full).map_err(|e| map_io("read_text", &full, e))?;
    let updated =
        crate::ast_edit::replace_line_range(&existing, line_start, line_end, replacement)?;
    write_scoped(ws, rel, &updated)
}

pub fn collect_changed_files(ws: &Workspace) -> SkyResult<Vec<String>> {
    let mut changed = Vec::new();
    for rel in &ws.contract.write_paths {
        let orig = fs::read(ws.project_dir.join(rel)).unwrap_or_default();
        let cand = fs::read(ws.candidate_dir.join(rel)).unwrap_or_default();
        if orig != cand {
            changed.push(rel.clone());
        }
    }
    for rel in &ws.contract.create_paths {
        if ws.candidate_dir.join(rel).exists() {
            changed.push(rel.clone());
        }
    }
    Ok(changed)
}

pub fn build_verified_artifact(ws: &Workspace) -> SkyResult<Option<VerifiedArtifact>> {
    let Some(rel) = &ws.contract.return_file else {
        return Ok(None);
    };
    let full = ws.candidate_dir.join(rel);
    if !full.exists() {
        return Ok(None);
    }
    let raw = fs::read(&full).map_err(|e| map_io("read", &full, e))?;
    if raw.len() > MAX_RETURN_ARTIFACT_BYTES || raw.contains(&0) {
        return Ok(None);
    }
    let Ok(content) = String::from_utf8(raw.clone()) else {
        return Ok(None);
    };
    Ok(Some(VerifiedArtifact {
        path: rel.clone(),
        bytes: raw.len(),
        sha256: sha256_hex(&raw),
        untrusted_content: content,
    }))
}

pub fn apply_candidate(ws: &Workspace) -> SkyResult<Vec<String>> {
    let changed = collect_changed_files(ws)?;
    let mut applied = Vec::new();
    for rel in changed {
        validate_rel_path(&rel)?;
        if !(is_write_allowed(&ws.contract, &rel) || is_create_allowed(&ws.contract, &rel)) {
            return Err(SkyError::ScopeViolation {
                path: rel,
                message: "refusing to apply out-of-scope file".into(),
            });
        }
        let src = ws.candidate_dir.join(&rel);
        let dst = ws.project_dir.join(&rel);
        let data = fs::read(&src).map_err(|e| map_io("read", &src, e))?;
        ensure_parent_dir(&dst)?;
        fs::write(&dst, data).map_err(|e| map_io("write", &dst, e))?;
        applied.push(rel);
    }
    Ok(applied)
}

pub fn fingerprint_scope_files(c: &Contract, dir: &Path) -> String {
    let mut h = blake3::Hasher::new();
    for rel in c
        .read_paths
        .iter()
        .chain(c.check_inputs.iter())
        .chain(c.write_paths.iter())
        .chain(c.create_paths.iter())
    {
        h.update(rel.as_bytes());
        h.update(&[0u8]);
        if let Ok(data) = fs::read(dir.join(rel)) {
            h.update(&data);
        }
        h.update(&[0xffu8]);
    }
    h.finalize().to_hex().to_string()
}

pub fn task_cache_key(c: &Contract, input_fp: &str) -> String {
    let mut s = format!(
        "{}\nfp:{}\nchecks:{}",
        c.task,
        input_fp,
        c.checks.join("\x1f")
    );
    if let Some(rf) = &c.return_file {
        s.push_str("\nrf:");
        s.push_str(rf);
    }
    blake3_hex(s.as_bytes())
}

pub fn check_cache_key(command: &str, workspace_fp: &str) -> String {
    blake3_hex(format!("{command}\nfp:{workspace_fp}").as_bytes())
}

/// Computes a tamper-evident BLAKE3 apply token binding `(project, request_id, changed_files bytes)`.
pub fn compute_apply_token(
    project: &str,
    request_id: &str,
    candidate_dir: &Path,
    changed_files: &[String],
) -> String {
    let mut h = blake3::Hasher::new();
    h.update(project.as_bytes());
    h.update(&[0u8]);
    h.update(request_id.as_bytes());
    h.update(&[0u8]);
    for rel in changed_files {
        h.update(rel.as_bytes());
        h.update(&[0u8]);
        if let Ok(data) = fs::read(candidate_dir.join(rel)) {
            h.update(&data);
        }
        h.update(&[0xffu8]);
    }
    h.finalize().to_hex()[..32].to_string()
}

/// Builds a compact unified diff across all changed/created files (capped to `max_bytes`)
/// so the parent agent can review changes inline with 0 extra read turns.
pub fn build_unified_diff(ws: &Workspace, changed_files: &[String], max_bytes: usize) -> String {
    let mut out = String::new();
    for rel in changed_files {
        let orig = fs::read_to_string(ws.project_dir.join(rel)).unwrap_or_default();
        let cand = fs::read_to_string(ws.candidate_dir.join(rel)).unwrap_or_default();
        let old_lines: Vec<&str> = orig.lines().collect();
        let new_lines: Vec<&str> = cand.lines().collect();

        let mut prefix = 0;
        while prefix < old_lines.len()
            && prefix < new_lines.len()
            && old_lines[prefix] == new_lines[prefix]
        {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix + prefix < old_lines.len()
            && suffix + prefix < new_lines.len()
            && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
        {
            suffix += 1;
        }

        let ctx_start = prefix.saturating_sub(2);
        let old_end = (old_lines.len() - suffix + 2).min(old_lines.len());
        let new_end = (new_lines.len() - suffix + 2).min(new_lines.len());

        let header = format!(
            "--- a/{rel}\n+++ b/{rel}\n@@ -{},{} +{},{} @@\n",
            ctx_start + 1,
            old_end.saturating_sub(ctx_start),
            ctx_start + 1,
            new_end.saturating_sub(ctx_start),
        );
        if out.len() + header.len() > max_bytes {
            out.push_str("...[diff truncated]\n");
            break;
        }
        out.push_str(&header);

        for line in &old_lines[ctx_start..prefix] {
            if out.len() + line.len() + 2 > max_bytes {
                out.push_str("...[diff truncated]\n");
                return out;
            }
            out.push(' ');
            out.push_str(line);
            out.push('\n');
        }
        for line in &old_lines[prefix..old_lines.len() - suffix] {
            if out.len() + line.len() + 2 > max_bytes {
                out.push_str("...[diff truncated]\n");
                return out;
            }
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        for line in &new_lines[prefix..new_lines.len() - suffix] {
            if out.len() + line.len() + 2 > max_bytes {
                out.push_str("...[diff truncated]\n");
                return out;
            }
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        let tail_start = new_lines.len() - suffix;
        for line in &new_lines[tail_start..new_end] {
            if out.len() + line.len() + 2 > max_bytes {
                out.push_str("...[diff truncated]\n");
                return out;
            }
            out.push(' ');
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Applies a verified receipt's candidate files back to `project` after checking `apply_token`.
pub fn apply_verified_receipt(
    receipt: &crate::types::Receipt,
    expected_token: &str,
) -> SkyResult<Vec<String>> {
    if receipt.state != "SUCCEEDED" {
        return Err(SkyError::InvalidContract(format!(
            "cannot apply receipt in state '{}'",
            receipt.state
        )));
    }
    let cand_dir = Path::new(&receipt.candidate_dir);
    let actual_token = compute_apply_token(
        &receipt.project,
        &receipt.request_id,
        cand_dir,
        &receipt.changed_files,
    );
    if actual_token != expected_token {
        return Err(SkyError::InvalidContract(
            "apply_token mismatch (candidate changed or wrong token)".into(),
        ));
    }
    let proj_dir = Path::new(&receipt.project);
    let mut applied = Vec::new();
    for rel in &receipt.changed_files {
        validate_rel_path(rel)?;
        let src = cand_dir.join(rel);
        let dst = proj_dir.join(rel);
        let data = fs::read(&src).map_err(|e| map_io("read", &src, e))?;
        ensure_parent_dir(&dst)?;
        fs::write(&dst, data).map_err(|e| map_io("write", &dst, e))?;
        applied.push(rel.clone());
    }
    Ok(applied)
}
