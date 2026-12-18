// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Enumerate a single package. Registration selects the edit target from
//! the same bounded snapshots that validate explicit paths and check inputs.
use super::{JsonValue, Opts, Path, selection, util};

const EXTENSIONS: &[&str] = &[
    "py", "rs", "go", "js", "jsx", "ts", "tsx", "java", "kt", "swift", "c", "h", "cc", "cpp",
    "hpp", "rb", "php", "cs",
];

pub(super) fn schema() -> JsonValue {
    let text = || util::obj(vec![("type", util::s("string"))]);
    util::obj(vec![
        ("type", util::s("object")),
        (
            "description",
            util::s(
                "Skip listing: replace read/write/create with one package (files: src/*.py, nonrecursive). With edit_contains (case-sensitive literal, e.g. 'def parse('), only its unique file is writable. Without it, up to 64 package files are candidates and the worker may edit at most one.",
            ),
        ),
        (
            "properties",
            util::obj(vec![("files", text()), ("edit_contains", text())]),
        ),
        ("required", JsonValue::Array(vec![util::s("files")])),
        ("additionalProperties", JsonValue::Bool(false)),
    ])
}

pub(super) fn discover(project: &Path, set: &JsonValue, opts: &mut Opts) -> Result<(), String> {
    if ["read", "write", "create"]
        .iter()
        .any(|&key| opts.values.contains_key(key))
    {
        return Err("Use source_set instead of read, write and create".into());
    }
    let fields = set.as_object().ok_or("Invalid source_set")?;
    if fields
        .iter()
        .any(|(key, _)| !matches!(key.as_str(), "files" | "edit_contains"))
    {
        return Err("Unexpected source_set fields".into());
    }
    let files = util::get_str(set, "files").ok_or("Missing source_set.files")?;
    let needle = match set.get("edit_contains") {
        Some(value) => Some(
            value
                .as_str()
                .filter(|s| {
                    s.len() <= 256 && s.trim().len() >= 3 && !s.contains(['\0', '\n', '\r'])
                })
                .ok_or("Use a single-line literal for source_set.edit_contains")?,
        ),
        None => None,
    };
    if fields.len() != 1 + usize::from(needle.is_some()) {
        return Err("Unexpected source_set fields".into());
    }
    let (dir, pattern) = if let Some((parent, leaf)) = files.rsplit_once('/') {
        selection::validate_relative(parent)?;
        if parent.contains(['*', '?', '[', ']']) {
            return Err("Use a literal directory in source_set.files".into());
        }
        (parent, leaf)
    } else {
        ("", files)
    };
    let suffix = pattern
        .strip_prefix("*.")
        .filter(|ext| EXTENSIONS.contains(ext))
        .ok_or("Use a single source extension such as src/*.rs or *.py")?;
    let folder = project.join(dir);
    util::reject_symlink_components(&folder)?;
    let mut names = Vec::new();
    for (index, item) in std::fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .enumerate()
    {
        if index >= selection::MAX_FILES {
            return Err("Too many directory entries; pass exact paths".into());
        }
        let item = item.map_err(|e| e.to_string())?;
        let leaf = item
            .file_name()
            .into_string()
            .map_err(|_| "Non-UTF-8 source name")?;
        if leaf.starts_with('.')
            || Path::new(&leaf).extension().and_then(|v| v.to_str()) != Some(suffix)
        {
            continue;
        }
        let path = if dir.is_empty() {
            leaf
        } else {
            format!("{dir}/{leaf}")
        };
        selection::validate_relative(&path)?;
        super::validate_edit_path(&path)?;
        names.push(path);
    }
    if names.is_empty() {
        return Err("No files match source_set.files".into());
    }
    names.sort();
    if let Some(needle) = needle {
        opts.values.insert("read".into(), names);
        opts.values
            .insert("session-edit-contains".into(), vec![needle.into()]);
    } else {
        opts.values.insert("read".into(), names.clone());
        opts.values.insert("write".into(), names);
        opts.values
            .insert("max-changed-files".into(), vec!["1".into()]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn resolve(
        project: &Path,
        pattern: &str,
        needle: &str,
    ) -> Result<(Vec<String>, String), String> {
        let set = util::obj(vec![
            ("files", util::s(pattern)),
            ("edit_contains", util::s(needle)),
        ]);
        let mut opts = Opts::default();
        discover(project, &set, &mut opts)?;
        let names = opts.all("read");
        let snapshot = selection::select(project, Some(&names))?;
        Ok((
            snapshot.names(),
            snapshot.unique_match(&names, opts.one("session-edit-contains").unwrap())?,
        ))
    }

    #[test]
    fn omitted_literal_allows_one_edit_in_the_package() {
        let tmp = util::TempDir::new().unwrap();
        let dir = tmp.path().join("lib");
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::write(dir.join("a.py"), "a").unwrap();
        fs::write(dir.join("b.py"), "b").unwrap();
        fs::write(dir.join("nested/c.py"), "c").unwrap();
        fs::write(dir.join("notes.md"), "d").unwrap();
        let set = util::obj(vec![("files", util::s("lib/*.py"))]);
        let mut opts = Opts::default();
        discover(tmp.path(), &set, &mut opts).unwrap();
        assert_eq!(opts.all("read"), ["lib/a.py", "lib/b.py"]);
        assert_eq!(opts.all("write"), ["lib/a.py", "lib/b.py"]);
        assert_eq!(opts.one("max-changed-files"), Some("1"));
        assert_eq!(opts.one("session-edit-contains"), None);
        let unknown = util::obj(vec![
            ("files", util::s("lib/*.py")),
            ("other", util::s("x")),
        ]);
        assert!(discover(tmp.path(), &unknown, &mut opts).is_err());
    }

    #[test]
    fn only_the_unique_matching_file_is_writable() {
        let tmp = util::TempDir::new().unwrap();
        let dir = tmp.path().join("lib");
        fs::create_dir_all(dir.join("nested")).unwrap();
        for path in ["nested/other.py", "docs.md", ".hidden.py"] {
            fs::write(dir.join(path), "def parse(").unwrap();
        }
        fs::write(
            dir.join("worker.py"),
            format!("{}def parse(", " ".repeat(100_000)),
        )
        .unwrap();
        fs::write(dir.join("z.py"), "parse()").unwrap();
        fs::write(dir.join("a.py"), "parse()").unwrap();
        let (names, target) = resolve(tmp.path(), "lib/*.py", "def parse(").unwrap();
        assert_eq!(target, "lib/worker.py");
        assert_eq!(names, ["lib/a.py", "lib/worker.py", "lib/z.py"]);
        assert!(resolve(tmp.path(), "lib/*.py", "parse(").is_err());
        assert!(resolve(tmp.path(), "lib/*.py", "def Parse(").is_err());
    }

    #[test]
    fn no_broad_or_combined_grants() {
        let tmp = util::TempDir::new().unwrap();
        fs::write(tmp.path().join("app.rs"), "fn main() {}").unwrap();
        assert!(resolve(tmp.path(), "*.rs", "fn main").is_ok());
        for pattern in [
            "*.env",
            "/*.rs",
            "../*.rs",
            "**/*.rs",
            ".git/*.rs",
            "app.rs",
        ] {
            assert!(resolve(tmp.path(), pattern, "fn main").is_err());
        }
        for needle in ["", "  ", "fn", "fn\nmain"] {
            assert!(resolve(tmp.path(), "*.rs", needle).is_err());
        }
        let set = util::obj(vec![
            ("files", util::s("*.rs")),
            ("edit_contains", util::s("fn main")),
        ]);
        for key in ["read", "write", "create"] {
            let mut opts = Opts::default();
            opts.values.insert(key.into(), vec!["other.rs".into()]);
            assert!(discover(tmp.path(), &set, &mut opts).is_err());
        }
    }

    #[test]
    #[cfg(unix)]
    fn rejects_symlinks_in_the_folder_and_file() {
        use std::os::unix::fs::symlink;
        let tmp = util::TempDir::new().unwrap();
        let dir = tmp.path().join("src");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("app.rs"), "fn main() {}").unwrap();
        symlink(&dir, tmp.path().join("alias")).unwrap();
        assert!(resolve(tmp.path(), "alias/*.rs", "fn main").is_err());
        symlink(dir.join("app.rs"), tmp.path().join("alias.rs")).unwrap();
        assert!(resolve(tmp.path(), "*.rs", "fn main").is_err());
    }
}
