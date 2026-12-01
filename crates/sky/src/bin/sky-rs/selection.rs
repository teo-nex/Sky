// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Public project selection and writable-scope admission.
//!
//! The launcher mirrors `beta/runtime/general_project.py` for the public
//! boundary, then relies on the core's `Root` for race-resistant reads. Check
//! argv stays raw; this module only splits it into an argv vector.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use sky::native_fs::{FileSnapshot, Root};

pub use sky::candidate_delivery::{MAX_FILE, MAX_FILES, MAX_TOTAL};
pub const MAX_WRITABLE: usize = 64;
pub const MAX_CHECKS: usize = 16;
pub const MAX_TASK_CHARS: usize = 1000;

const FORBIDDEN: &[&str] = &[
    "private",
    "reference",
    ".git",
    ".hg",
    ".svn",
    "__pycache__",
    ".env",
    "credentials",
    "secrets",
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".git-credentials",
];
const PUBLIC_DOT: &[&str] = &[
    ".github",
    ".cargo",
    ".gitignore",
    ".gitattributes",
    ".editorconfig",
    ".clippy.toml",
    ".eslintrc.json",
    ".eslintrc",
    ".prettierrc",
    ".prettierrc.json",
    ".npmignore",
];
const IGNORED: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    ".venv",
    "venv",
    ".next",
    ".cache",
    "dist",
    "build",
    ".tox",
    ".pytest_cache",
];

/// Launcher-local Unicode casefold completion for the security projection.
/// contract.rs already lowercases and handles the expansion characters used by
/// older callers. Python's str.casefold additionally folds the Greek sigma
/// class and several simple compatibility aliases; keep those aliases here
/// because contract.rs is owned by another change.
fn launcher_security_name_fold(name: &str) -> String {
    sky::contract::security_name_fold(name)
        .chars()
        .map(|ch| match ch {
            'µ' => 'μ',
            'ς' => 'σ',
            'ϐ' => 'β',
            'ϑ' => 'θ',
            'ϕ' => 'φ',
            'ϖ' => 'π',
            'ϰ' => 'κ',
            'ϱ' => 'ρ',
            'ϵ' => 'ε',
            other => other,
        })
        .collect()
}

pub struct Selection {
    pub files: BTreeMap<String, FileSnapshot>,
    scoped: bool,
    exclude_media: bool,
    build: Vec<String>,
}

impl Selection {
    pub fn verify_source(&self, project: &Path, root: &Root) -> Result<(), String> {
        if let Some(reason) = self.source_change(project, root, &[])? {
            return Err(format!("{reason}; refusing apply"));
        }
        Ok(())
    }

    /// A mismatch is observed drift. A read or traversal failure leaves drift unknown.
    pub fn source_change(
        &self,
        project: &Path,
        root: &Root,
        creates: &[String],
    ) -> Result<Option<String>, String> {
        if !self.tree_names_match(project, &[], &[])? {
            return Ok(Some("Selected source paths changed during run".into()));
        }
        for (name, before) in &self.files {
            let current = root.read(name, MAX_FILE as usize)?;
            if !current.is_some_and(|file| file.sha256 == before.sha256 && file.mode == before.mode)
            {
                return Ok(Some(format!("Source changed during run: {name}")));
            }
        }
        for name in creates {
            if root.read(name, MAX_FILE as usize)?.is_some() {
                return Ok(Some(format!("Create destination appeared during run: {name}")));
            }
        }
        Ok(None)
    }

    /// Late whole-source validation after an apply write loop. Existing files
    /// must retain their baseline mode; intentionally written files must have
    /// the candidate bytes, while read-only and unscoped files are unchanged.
    ///
    /// BUG 5 fix: a single pass over the tree can be bypassed by a mutation that
    /// lands after a file was checked but while the scan of the remaining tree is
    /// still in progress — the file is never revisited, so the corruption is
    /// adopted into the "verified" success. Run the pass twice back-to-back and
    /// require both passes to agree with the expected baseline AND with each
    /// other, so a mutation that persists (the realistic case) is caught on the
    /// second pass.
    ///
    /// Residual: the two passes are still not atomic with the live tree. A
    /// mutation that is applied and reverted entirely inside one pass's per-file
    /// gap, or timed to fall in the matching position of both passes, can still
    /// slip through. That window is irreducible without freezing the source tree.
    pub fn verify_applied_source(
        &self,
        project: &Path,
        root: &Root,
        writable: &[String],
        creates: &[String],
        candidates: &BTreeMap<String, FileSnapshot>,
    ) -> Result<(), String> {
        let first = self.applied_source_pass(project, root, writable, creates, candidates)?;
        let second = self.applied_source_pass(project, root, writable, creates, candidates)?;
        if first != second {
            return Err("Source changed during late validation; refusing success".into());
        }
        Ok(())
    }

    /// One whole-source consistency pass. Returns a per-file fingerprint
    /// (content hash, mode, dev/inode) so two passes can be compared for stability.
    fn applied_source_pass(
        &self,
        project: &Path,
        root: &Root,
        writable: &[String],
        creates: &[String],
        candidates: &BTreeMap<String, FileSnapshot>,
    ) -> Result<BTreeMap<String, (String, u32, u64, u64)>, String> {
        let created: Vec<_> = creates.iter().filter(|name| candidates.contains_key(*name)).cloned().collect();
        let deleted: Vec<_> = writable.iter().filter(|name| self.files.contains_key(*name) && !candidates.contains_key(*name)).cloned().collect();
        if !self.tree_names_match(project, &created, &deleted)? {
            return Err("Selected source paths changed during apply; refusing success".into());
        }
        let mut observed = BTreeMap::new();
        for (name, before) in &self.files {
            if deleted.contains(name) {
                if root.read(name, MAX_FILE as usize)?.is_some() {
                    return Err(format!("Deleted source file reappeared during apply: {name}"));
                }
                continue;
            }
            let expected_sha = candidates.get(name).map_or(&before.sha256, |candidate| &candidate.sha256);
            let current = root
                .read(name, MAX_FILE as usize)?
                .ok_or_else(|| format!("Source file disappeared during apply: {name}"))?;
            if &current.sha256 != expected_sha || current.mode != before.mode {
                return Err(format!("Source changed during apply; refusing success: {name}"));
            }
            observed.insert(
                name.clone(),
                (current.sha256.clone(), current.mode, current.dev, current.inode),
            );
        }
        for name in creates {
            let Some(candidate) = candidates.get(name) else {
                if root.read(name, MAX_FILE as usize)?.is_some() {
                    return Err(format!("Unused create destination appeared during apply: {name}"));
                }
                continue;
            };
            let current = root
                .read(name, MAX_FILE as usize)?
                .ok_or_else(|| format!("Created file disappeared during apply: {name}"))?;
            if current.sha256 != candidate.sha256 || current.mode != 0o644 {
                return Err(format!("Created file changed during apply; refusing success: {name}"));
            }
            observed.insert(
                name.clone(),
                (current.sha256.clone(), current.mode, current.dev, current.inode),
            );
        }
        Ok(observed)
    }

    fn tree_names_match(&self, project: &Path, created: &[String], deleted: &[String]) -> Result<bool, String> {
        if self.scoped {
            return Ok(true);
        }
        let mut names = Vec::new();
        walk_filtered(project, "", &mut names, 0, self.exclude_media)?;
        names.extend(self.build.iter().filter(|name| !deleted.contains(*name)).cloned());
        names.sort();
        let mut expected: Vec<String> = self.files.keys().filter(|name| !deleted.contains(*name)).cloned().collect();
        expected.extend(created.iter().filter(|name| !(self.exclude_media && is_media_file(name))).cloned());
        expected.sort();
        expected.dedup();
        Ok(names == expected)
    }

    pub fn snapshot_scope(&self) -> &'static str {
        if self.scoped {
            "explicit"
        } else if self.exclude_media {
            "project-without-media"
        } else {
            "project"
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }

    pub fn baselines(&self) -> BTreeMap<String, String> {
        self.files
            .iter()
            .map(|(k, v)| (k.clone(), v.sha256.clone()))
            .collect()
    }
}

pub struct Scope {
    pub creates: Vec<String>,
    pub writable: Vec<String>,
}

pub fn excluded_component(component: &str) -> bool {
    let lower = component.to_lowercase();
    (component.starts_with('.') && !PUBLIC_DOT.contains(&component))
        || IGNORED.contains(&lower.as_str())
        || FORBIDDEN.contains(&lower.as_str())
        || lower.starts_with(".env.")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
}

/// Mirrors the portable `relative()` boundary in `general_project.py`.
pub fn validate_relative(name: &str) -> Result<(), String> {
    validate_input(name, false)
}

pub(super) fn validate_input(name: &str, allow_build: bool) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 240
        || name.contains('\\')
        || name.contains(':')
        || name.chars().any(|c| (c as u32) < 32)
    {
        return Err(format!("Invalid portable relative path: {name}"));
    }
    if name.starts_with('/') {
        return Err(format!("Invalid portable relative path: {name}"));
    }
    let mut parts = name.split('/').peekable();
    while let Some(component) = parts.next() {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.trim_end_matches([' ', '.']) != component
            || (excluded_component(component)
                && !(allow_build
                    && component.eq_ignore_ascii_case("build")
                    && parts.peek().is_some()))
            || is_windows_reserved(component)
        {
            return Err(format!("Invalid portable relative path: {name}"));
        }
        if component.starts_with('.') && !PUBLIC_DOT.contains(&component) {
            return Err(format!("Invalid portable relative path: {name}"));
        }
        if FORBIDDEN.contains(&component.to_lowercase().as_str()) {
            return Err(format!("Unsafe/private/nonportable project path: {name}"));
        }
    }
    Ok(())
}

fn is_windows_reserved(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

pub(super) fn walk(
    project: &Path,
    relative: &str,
    out: &mut Vec<String>,
    depth: usize,
) -> Result<(), String> {
    walk_filtered(project, relative, out, depth, false)
}

fn is_media_file(name: &str) -> bool {
    Path::new(name).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
        matches!(ext.to_ascii_lowercase().as_str(),
            "aac" | "avif" | "bmp" | "flac" | "gif" | "ico" | "jpeg" | "jpg" |
            "m4a" | "m4v" | "mkv" | "mov" | "mp3" | "mp4" | "ogg" | "ogv" |
            "png" | "tif" | "tiff" | "wav" | "webm" | "webp")
    })
}

fn walk_filtered(
    project: &Path,
    relative: &str,
    out: &mut Vec<String>,
    depth: usize,
    media: bool,
) -> Result<(), String> {
    if depth > 64 {
        return Err("Project directory nesting exceeds 64 levels".into());
    }
    let dir = if relative.is_empty() {
        project.to_path_buf()
    } else {
        project.join(relative)
    };
    for entry in fs::read_dir(&dir).map_err(|e| format!("cannot list '{}': {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("cannot list '{}': {e}", dir.display()))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("non-UTF-8 path under '{}'", dir.display()))?;
        if excluded_component(&name) {
            continue;
        }
        let child_rel = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        validate_relative(&child_rel)?;
        let meta = fs::symlink_metadata(dir.join(&name))
            .map_err(|e| format!("cannot inspect '{child_rel}': {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("Symlink path forbidden: {child_rel}"));
        }
        if meta.is_dir() {
            walk_filtered(project, &child_rel, out, depth + 1, media)?;
        } else if meta.is_file() {
            if media && is_media_file(&name) {
                continue;
            }
            out.push(child_rel);
            if out.len() > MAX_FILES {
                return Err("Repository snapshot file-count limit exceeded".into());
            }
        } else {
            return Err(format!(
                "Only ordinary project files are supported: {child_rel}"
            ));
        }
    }
    Ok(())
}

pub fn select(project: &Path, input_names: Option<&[String]>) -> Result<Selection, String> {
    select_with(project, input_names, false, &[])
}

pub fn select_with(
    project: &Path,
    input_names: Option<&[String]>,
    media: bool,
    build: &[String],
) -> Result<Selection, String> {
    if media && input_names.is_some() {
        return Err("--exclude-media conflicts with --scoped".into());
    }
    let mut build = build.to_vec();
    build.sort();
    build.dedup();
    for name in &build {
        validate_input(name, true)?;
        if !name
            .rsplit_once('/')
            .is_some_and(|(parent, _)| parent.split('/').any(|s| s.eq_ignore_ascii_case("build")))
        {
            return Err("--include-build-file requires an exact path below build/".into());
        }
    }
    let project =
        fs::canonicalize(project).map_err(|e| format!("--project does not resolve: {e}"))?;
    if !project.is_dir() {
        return Err("--project must be a directory".into());
    }
    let mut names = Vec::new();
    match input_names {
        Some(names_in) => {
            let mut seen = BTreeSet::new();
            for name in names_in {
                validate_input(name, build.contains(name))?;
                if !seen.insert(name.clone()) {
                    continue;
                }
                let meta = fs::symlink_metadata(project.join(name))
                    .map_err(|_| format!("Scoped input file is missing: {name}"))?;
                if meta.file_type().is_symlink() {
                    return Err(format!("Scoped input is a symlink: {name}"));
                }
                if !meta.is_file() {
                    return Err(format!("Scoped input is not a regular file: {name}"));
                }
                names.push(name.clone());
            }
            names.sort();
        }
        None => walk_filtered(&project, "", &mut names, 0, media)?,
    }
    names.extend(build.iter().cloned());
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Err("No selected project files".into());
    }
    if names.len() > MAX_FILES {
        return Err(format!(
            "Repository snapshot file-count limit exceeded: at least {} selected files (limit: {}).",
            names.len(),
            MAX_FILES
        ));
    }

    let root = Root::open(&project)?;
    let mut files = BTreeMap::new();
    let mut folded = BTreeSet::new();
    let mut total: u64 = 0;
    for name in names {
        let meta = fs::symlink_metadata(project.join(&name))
            .map_err(|_| format!("cannot inspect scoped input '{name}'"))?;
        if meta.len() > MAX_FILE {
            return Err(format!(
                "Repository snapshot per-file limit exceeded: {name:?} is {} bytes (limit: {} bytes).",
                meta.len(),
                MAX_FILE
            ));
        }
        let fold = launcher_security_name_fold(&name);
        if !folded.insert(fold) {
            return Err("Case-colliding project paths".into());
        }
        let snapshot = root
            .read(&name, MAX_FILE as usize)?
            .ok_or_else(|| format!("Selected file disappeared: {name}"))?;
        if snapshot.mode & 0o7000 != 0 {
            return Err(format!("Special mode on selected file: {name}"));
        }
        total = total.saturating_add(snapshot.bytes.len() as u64);
        if total > MAX_TOTAL {
            return Err(format!(
                "Repository snapshot total-size limit exceeded: at least {total} bytes (limit: {} bytes).",
                MAX_TOTAL
            ));
        }
        files.insert(name, snapshot);
    }
    Ok(Selection {
        files,
        scoped: input_names.is_some(),
        exclude_media: media,
        build,
    })
}

/// Validates `--write`/`--create` against the selected snapshot.
pub fn validate_scope(
    project: &Path,
    selection: &Selection,
    writes_in: &[String],
    creates_in: &[String],
    scoped: bool,
) -> Result<Scope, String> {
    let mut writes = BTreeSet::new();
    for path in writes_in {
        validate_relative(path)?;
        if !selection.files.contains_key(path) {
            return Err(format!(
                "Writable paths must already exist and be selected: {path}"
            ));
        }
        writes.insert(path.clone());
    }
    let mut creates = BTreeSet::new();
    let mut occupied: BTreeSet<String> = selection
        .files
        .keys()
        .map(|name| launcher_security_name_fold(name))
        .collect();
    let input_dirs: BTreeSet<PathBuf> = if scoped {
        selection
            .files
            .keys()
            .flat_map(|name| Path::new(name).ancestors().skip(1))
            .map(|dir| project.join(dir))
            .collect()
    } else {
        BTreeSet::new()
    };
    for path in creates_in {
        if !creates.insert(path.clone()) {
            continue;
        }
        validate_relative(path)?;
        let fold = launcher_security_name_fold(path);
        if occupied.contains(&fold) {
            return Err(format!("Create paths must be absent: {path}"));
        }
        let target = project.join(path);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(format!("Create paths must be absent: {path}"));
        }
        let parent = target
            .parent()
            .ok_or_else(|| format!("Invalid create path: {path}"))?;
        let meta = fs::symlink_metadata(parent)
            .map_err(|_| format!("Create path parent must exist: {path}"))?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(format!(
                "Create path parent must be a real directory: {path}"
            ));
        }
        if scoped && !input_dirs.contains(parent) {
            return Err(format!(
                "Select an input under the create path parent directory: {path}"
            ));
        }
        occupied.insert(fold);
    }
    if writes.is_empty() && creates.is_empty() {
        return Err("Declare 1-64 distinct writable paths across --write and --create".into());
    }
    if writes.len() + creates.len() > MAX_WRITABLE {
        return Err(format!(
            "Declare 1-{MAX_WRITABLE} distinct writable paths across --write and --create"
        ));
    }
    if writes.iter().any(|w| creates.contains(w)) {
        return Err("A path cannot be both --write and --create".into());
    }
    let writes: Vec<String> = writes.into_iter().collect();
    let creates: Vec<String> = creates.into_iter().collect();
    let mut writable: Vec<String> = writes.iter().chain(creates.iter()).cloned().collect();
    writable.sort();
    Ok(Scope { creates, writable })
}

/// Splits a check with POSIX shell quoting rules, matching `shlex.split`.
pub fn parse_command(text: &str) -> Result<Vec<String>, String> {
    let mut argv = Vec::new();
    let mut token = String::new();
    let mut started = false;
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\0' {
            return Err("Check must be a bounded argv command".into());
        }
        if escaped {
            token.push(ch);
            started = true;
            escaped = false;
            continue;
        }
        if single {
            if ch == '\'' {
                single = false;
            } else {
                token.push(ch);
            }
            continue;
        }
        if double {
            match ch {
                '"' => double = false,
                '\\' if matches!(chars.peek(), Some('"' | '\\')) => escaped = true,
                _ => token.push(ch),
            }
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                started = true;
            }
            '\'' => {
                single = true;
                started = true;
            }
            '"' => {
                double = true;
                started = true;
            }
            ' ' | '\t' | '\r' | '\n' => {
                if started {
                    argv.push(std::mem::take(&mut token));
                    started = false;
                }
            }
            c => {
                token.push(c);
                started = true;
            }
        }
    }
    if escaped || single || double {
        return Err("Check has an unterminated quote or escape".into());
    }
    if started {
        argv.push(token);
    }
    if argv.is_empty() || argv.len() > 48 || argv.iter().map(String::len).sum::<usize>() > 2000 {
        return Err("Check must be a bounded argv command".into());
    }
    let bin = &mut argv[0];
    if bin.is_empty()
        || bin.contains('/')
        || bin.contains('\\')
        || !bin
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
    {
        return Err("Use a tool basename in the pinned image PATH".into());
    }
    if bin == "python" {
        *bin = "python3".to_string();
    }
    Ok(argv)
}

pub fn validate_task(task: &str) -> Result<(), String> {
    if task.trim().is_empty() || task.chars().count() > MAX_TASK_CHARS || task.contains('\0') {
        return Err(format!(
            "Task must contain 1-{MAX_TASK_CHARS} Unicode characters of nonblank text, without NUL"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_read_authorizes_creates_in_ancestors_only() {
        let temp = super::super::util::TempDir::new().unwrap();
        let project = temp.path();
        fs::create_dir_all(project.join("src/sub")).unwrap();
        fs::create_dir(project.join("other")).unwrap();
        fs::write(project.join("src/sub/data.txt"), b"hello").unwrap();
        let selection = select(project, Some(&["src/sub/data.txt".into()])).unwrap();
        for name in ["src/sub/new.txt", "src/out.txt", "out.txt"] {
            validate_scope(project, &selection, &[], &[name.into()], true).unwrap();
        }
        assert!(validate_scope(project, &selection, &[], &["other/out.txt".into()], true).is_err());
    }

    #[test]
    fn filtered_tree_still_verifies_explicitly_created_media() {
        let temp = super::super::util::TempDir::new().unwrap();
        let project = temp.path();
        fs::write(project.join("input.txt"), b"input").unwrap();
        fs::write(project.join("unselected.png"), b"old media").unwrap();
        let selection = select_with(project, None, true, &[]).unwrap();
        let names = vec!["chart.PNG".into()];
        fs::write(project.join("chart.PNG"), b"verified").unwrap();
        super::super::util::set_mode(&project.join("chart.PNG"), 0o644).unwrap();
        let root = Root::open(project).unwrap();
        let candidate = root.read("chart.PNG", MAX_FILE as usize).unwrap().unwrap();
        let candidates = BTreeMap::from([("chart.PNG".into(), candidate)]);
        selection.verify_applied_source(project, &root, &names, &names, &candidates).unwrap();
        fs::write(project.join("chart.PNG"), b"changed").unwrap();
        assert!(selection.verify_applied_source(project, &root, &names, &names, &candidates).is_err());
    }

    #[test]
    fn selection_metadata_records_scope_and_engine() {
        use super::super::engine::Engine;
        let temp = super::super::util::TempDir::new().unwrap();
        let project = temp.path();
        fs::write(project.join("data.txt"), b"input").unwrap();
        let names = ["data.txt".into()];
        for (explicit, filter, scope) in [(None, false, "project"), (None, true, "project-without-media"),
            (Some(names.as_slice()), false, "explicit")] {
            let selection = select_with(project, explicit, filter, &[]).unwrap();
            for (engine, dependencies) in [
                (Engine::Host, "local host toolchain"),
                (Engine::NativeMacos, "local macOS toolchain"),
                (Engine::Docker, "operator-pinned image; offline at runtime"),
                (Engine::Podman, "operator-pinned image; offline at runtime")
            ] {
                let row = super::super::contract::selection_document(project, &[], selection.snapshot_scope(), &[], engine);
                assert_eq!(row.get("snapshot_scope").unwrap().as_str(), Some(scope));
                assert_eq!(row.get("execution_engine").unwrap().as_str(), Some(engine.name()));
                assert_eq!(row.get("dependency_source").unwrap().as_str(), Some(dependencies));
            }
        }
    }

    #[test]
    fn relative_boundary_matches_public_rules() {
        assert!(validate_relative("answer.md").is_ok());
        assert!(validate_relative("src/main.rs").is_ok());
        assert!(validate_relative("../secret").is_err());
        assert!(validate_relative(".env").is_err());
        assert!(validate_relative("node_modules/x.js").is_err());
        assert!(validate_relative("C:evil.txt").is_err());
        assert!(validate_relative("trailing. ").is_err());
        assert!(validate_relative("trailing.").is_err());
        assert!(validate_relative("trailing ").is_err());
        assert!(validate_relative("CON").is_err());
        assert!(validate_relative("dir/lpt1.txt").is_err());
    }

    #[test]
    fn launcher_casefold_covers_sigma_and_compatibility_aliases() {
        assert_eq!(launcher_security_name_fold("Σςσ"), "σσσ");
        assert_eq!(launcher_security_name_fold("µ"), "μ");
        assert_eq!(launcher_security_name_fold("ϐ"), "β");
    }

    #[test]
    fn command_split_preserves_raw_argv() {
        let argv = parse_command(
            r#"python3 -I -B -c "from pathlib import Path; assert Path('answer.md').read_text().strip()=='OK'""#,
        )
        .unwrap();
        assert_eq!(&argv[..4], ["python3", "-I", "-B", "-c"]);
        assert!(argv[4].contains("answer.md"));
        assert_eq!(
            parse_command(r#"python3 -c "print('\n')""#).unwrap()[2],
            r"print('\n')"
        );
    }

    #[test]
    fn command_rejects_shell_metacharacter_basename() {
        assert!(parse_command("sh -c 'echo ok'").is_ok());
        assert!(parse_command("/bin/sh -c 'echo ok'").is_err());
        assert!(parse_command("'unterminated").is_err());
    }

    #[test]
    fn task_is_bounded() {
        assert!(validate_task("write OK").is_ok());
        assert!(validate_task("   ").is_err());
        assert!(validate_task(&"x".repeat(1001)).is_err());
    }
}
