//! Durable routing of a session request by its canonical project and ID.
use super::{scope, util};
use sky::json::{self, JsonValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn read_row(path: &Path) -> Result<JsonValue, String> {
    json::parse_control(&sky::contract::read_control_file(path)?)
}

fn exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

fn registration(base: &Path, sha: &str) -> Result<JsonValue, String> {
    if !hex(sha, 64) {
        return Err("Invalid saved session policy digest".into());
    }
    let path = base.join("policies").join(format!("{sha}.json"));
    Ok(util::obj(vec![
        (
            "policy",
            util::s(path.to_str().ok_or("Non-Unicode policy path")?),
        ),
        ("policy_sha256", util::s(sha)),
    ]))
}

#[derive(Default)]
struct History {
    rows: BTreeMap<String, Vec<JsonValue>>,
    // A damaged record has no reliable request ID. Use the policy digest
    // bound to its job directory to isolate the affected project.
    damaged: Vec<(PathBuf, String)>,
}

fn affected_project(base: &Path, prefix: &str) -> Option<String> {
    let dir = base.join("policies");
    util::reject_symlink_components(&dir).ok()?;
    let mut matching = Vec::new();
    for entry in fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(sha) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if hex(sha, 64) && sha.starts_with(prefix) {
            matching.push(path);
        }
    }
    let [path] = matching.as_slice() else {
        return None;
    };
    let bytes = sky::contract::read_control_file(path).ok()?;
    if sky::sha256::hex(bytes.as_bytes()) != path.file_stem()?.to_str()? {
        return None;
    }
    let policy = json::parse_control(&bytes).ok()?;
    let project = util::get_str(&policy, "project")?;
    Path::new(project).is_absolute().then(|| project.to_owned())
}

#[derive(Default)]
pub(super) struct Catalog {
    // Pre-index clients wrote only the fixed-policy REQUEST. Scan those once
    // per connection; new clients publish per-project bindings before submit.
    historical: OnceLock<History>,
}

impl Catalog {
    fn scan(base: &Path) -> Result<History, String> {
        let mut history = History::default();
        let runs = base.join("runs");
        if !exists(&runs)? {
            return Ok(history);
        }
        for dir in fs::read_dir(runs).map_err(|e| e.to_string())? {
            let dir = dir.map_err(|e| e.to_string())?;
            let dir_name = dir.file_name();
            let Some(prefix) = dir_name
                .to_str()
                .and_then(|n| n.strip_prefix("agent-"))
                .filter(|s| hex(s, 24))
            else {
                continue;
            };
            util::reject_symlink_components(&dir.path())?;
            for job in fs::read_dir(dir.path()).map_err(|e| e.to_string())? {
                let job = job.map_err(|e| e.to_string())?;
                if !job.file_name().to_string_lossy().starts_with("job-") {
                    continue;
                }
                let path = job.path().join("REQUEST.json");
                if !exists(&path)? {
                    continue;
                }
                let row = match read_row(&path) {
                    Ok(row)
                        if util::get_str(&row, "request_id").is_some()
                            && util::get_str(&row, "policy_sha256")
                                .is_some_and(|sha| hex(sha, 64) && sha.starts_with(prefix)) =>
                    {
                        row
                    }
                    _ => {
                        let owner = affected_project(base, prefix).ok_or_else(|| {
                            format!(
                                "Cannot identify damaged historical request: {}",
                                path.display()
                            )
                        })?;
                        history.damaged.push((path, owner));
                        continue;
                    }
                };
                if row.get("session_project") == Some(&JsonValue::Null) {
                    continue;
                }
                let id =
                    util::get_str(&row, "request_id").ok_or("Invalid historical request ID")?;
                history.rows.entry(id.to_owned()).or_default().push(row);
            }
        }
        Ok(history)
    }

    fn legacy(
        &self,
        base: &Path,
        id: &str,
        filter: Option<&str>,
    ) -> Result<BTreeMap<String, (JsonValue, JsonValue)>, String> {
        if self.historical.get().is_none() {
            let _ = self.historical.set(Self::scan(base)?);
        }
        let historical = self.historical.get().unwrap();
        let mut found = BTreeMap::new();
        if let Some((path, _)) = historical
            .damaged
            .iter()
            .find(|(_, owner)| filter.is_none_or(|project| project == owner))
        {
            return Err(format!(
                "Damaged historical request: {}. Restore it or specify an unaffected project.",
                path.display()
            ));
        }
        for row in historical.rows.get(id).into_iter().flatten() {
            if let Some(project) = util::get_str(row, "session_project")
                && filter.is_some_and(|f| f != project)
            {
                continue;
            }
            let sha = util::get_str(row, "policy_sha256").unwrap();
            let path = base.join("policies").join(format!("{sha}.json"));
            if !exists(&path)? {
                // A revoked policy cannot be reopened. A legacy record without
                // a project may belong to any caller, so never reassign its ID.
                return Err("Historical request policy was revoked; use a fresh request ID".into());
            }
            let bytes = sky::contract::read_control_file(&path)?;
            if sky::sha256::hex(bytes.as_bytes()) != sha {
                return Err("Historical policy digest mismatch".into());
            }
            let policy = json::parse_control(&bytes)?;
            if policy.get("session").is_none() {
                continue;
            }
            let project = util::get_str(&policy, "project")
                .ok_or("Missing historical project")?
                .to_owned();
            if filter.is_some_and(|f| f != project) {
                continue;
            }
            if found.insert(project, (row.clone(), policy)).is_some() {
                return Err("Ambiguous historical requests in this project".into());
            }
        }
        Ok(found)
    }

    pub fn request(
        &self,
        base: &Path,
        id: &str,
        explicit: Option<&str>,
        delegate: bool,
    ) -> Result<Request, String> {
        let dir = base
            .join("runs/session-requests")
            .join(sky::sha256::hex(id.as_bytes()));
        let project = if let Some(path) = explicit {
            if !Path::new(path).is_absolute() {
                return Err("Pass an absolute project directory".into());
            }
            Path::new(path)
                .canonicalize()
                .map_err(|_| "Missing project")?
                .to_str()
                .ok_or("Non-Unicode project")?
                .to_owned()
        } else {
            if delegate {
                return Err("Missing project".into());
            }
            let mut candidates: BTreeSet<String> =
                self.legacy(base, id, None)?.into_keys().collect();
            if exists(&dir)? {
                util::reject_symlink_components(&dir)?;
                for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                    let path = entry.map_err(|e| e.to_string())?.path();
                    if path.extension().and_then(|s| s.to_str()) != Some("json") {
                        continue;
                    }
                    let row = read_row(&path)?;
                    let project = util::get_str(&row, "project").ok_or("Invalid saved project")?;
                    if path.file_stem().and_then(|s| s.to_str())
                        != Some(&sky::sha256::hex(project.as_bytes()))
                        || util::get_str(&row, "request_id") != Some(id)
                    {
                        return Err("Invalid session request binding".into());
                    }
                    candidates.insert(project.to_owned());
                }
            }
            if candidates.len() > 1 {
                return Err("Ambiguous request ID; pass its project".into());
            }
            candidates.pop_first().ok_or("Unknown request ID")?
        };
        let key = sky::sha256::hex(project.as_bytes());
        let record = dir.join(format!("{key}.json"));
        let historical = if exists(&record)? {
            None
        } else {
            self.legacy(base, id, Some(&project))?.remove(&project)
        };
        if !exists(&record)? && historical.is_none() && exists(&record.with_extension("accepted"))?
        {
            return Err("Missing binding for an accepted request; inspect the saved job".into());
        }
        if !delegate && historical.is_none() && !exists(&record)? {
            return Err("Unknown request ID".into());
        }
        util::ensure_dir(&dir, 0o700)?;
        let path = dir.join(format!("{key}.lock"));
        util::reject_symlink_components(&path)?;
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        let lease = opts.open(path).map_err(|e| e.to_string())?;
        if !lease.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("Invalid session lock".into());
        }
        Ok(Request {
            base: base.to_owned(),
            id: id.to_owned(),
            project,
            record,
            lease,
            historical,
        })
    }
}

pub(super) struct Request {
    base: PathBuf,
    id: String,
    pub project: String,
    record: PathBuf,
    lease: File,
    historical: Option<(JsonValue, JsonValue)>,
}

impl Request {
    pub fn try_lock(&self) -> Result<bool, String> {
        match self.lease.try_lock() {
            Ok(()) => Ok(true),
            Err(fs::TryLockError::WouldBlock) => Ok(false),
            Err(fs::TryLockError::Error(e)) => Err(format!("Cannot lock session request: {e}")),
        }
    }

    fn fingerprint(&self, args: &JsonValue) -> String {
        let mut canonical = args.clone();
        util::set_field(&mut canonical, "project", util::s(&self.project));
        sky::sha256::hex(json::stringify(&canonical).as_bytes())
    }

    pub fn save(&self, reg: &JsonValue, args: &JsonValue) -> Result<(), String> {
        util::save_json(
            &self.record,
            &util::obj(vec![
                ("project", util::s(&self.project)),
                ("request_id", util::s(&self.id)),
                (
                    "policy_sha256",
                    reg.get("policy_sha256")
                        .cloned()
                        .ok_or("Missing policy digest")?,
                ),
                ("args_sha256", util::s(self.fingerprint(args))),
            ]),
        )?;
        #[cfg(unix)]
        for dir in self.record.ancestors().skip(1).take(3) {
            File::open(dir)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn lookup(&self, args: Option<&JsonValue>) -> Result<Option<JsonValue>, String> {
        if exists(&self.record)? {
            let row = read_row(&self.record)?;
            let expected = util::get_str(&row, "args_sha256")
                .filter(|sha| hex(sha, 64))
                .ok_or("Invalid saved request fingerprint")?;
            if util::get_str(&row, "project") != Some(&self.project)
                || util::get_str(&row, "request_id") != Some(&self.id)
            {
                return Err("Invalid saved session request identity".into());
            }
            if args.is_some_and(|args| self.fingerprint(args) != expected) {
                return Err("Request ID reused with different scope or task".into());
            }
            let sha = util::get_str(&row, "policy_sha256").ok_or("Invalid saved policy digest")?;
            let reg = registration(&self.base, sha)?;
            let bytes = sky::contract::read_control_file(Path::new(
                util::get_str(&reg, "policy").unwrap(),
            ))?;
            let policy = json::parse_control(&bytes)?;
            if sky::sha256::hex(bytes.as_bytes()) != sha
                || util::get_str(&policy, "project") != Some(&self.project)
                || util::get_str(&policy, "session") != Some(&format!("request-{expected}"))
            {
                return Err(
                    "Saved policy does not match the project and request fingerprint".into(),
                );
            }
            return Ok(Some(reg));
        }
        if let Some((row, policy)) = &self.historical {
            if let Some(args) = args {
                // A fixed job may outlive its index. Modern policies retain the
                // original request digest; old policies retain the effective scope.
                let matches = match util::get_str(policy, "session")
                    .and_then(|s| s.strip_prefix("request-"))
                {
                    Some(hash) if hex(hash, 64) => self.fingerprint(args) == hash,
                    _ => legacy_scope_matches(&self.base, args, policy)?,
                };
                if !matches || util::get_str(row, "task") != util::get_str(args, "task") {
                    return Err("Request ID reused with different scope or task".into());
                }
            }
            return registration(&self.base, util::get_str(row, "policy_sha256").unwrap())
                .map(Some);
        }
        Ok(None)
    }

    pub fn mark_accepted(&self) -> Result<(), String> {
        let marker = self.record.with_extension("accepted");
        util::write_new(&marker, b"1", 0o600)?;
        #[cfg(unix)]
        File::open(marker.parent().unwrap())
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // Called after the fixed server returned Unknown request under its own
    // policy lock. Only an unaccepted reservation with no job evidence at all
    // may submit again, always with the original immutable policy.
    pub fn may_submit(&self, reg: &JsonValue) -> Result<bool, String> {
        if self.historical.is_some()
            || !exists(&self.record)?
            || exists(&self.record.with_extension("accepted"))?
        {
            return Ok(false);
        }
        let sha = util::get_str(reg, "policy_sha256")
            .filter(|s| hex(s, 64))
            .ok_or("Invalid saved policy digest")?;
        let root = self.base.join("runs").join(format!("agent-{}", &sha[..24]));
        for item in fs::read_dir(&root).map_err(|e| e.to_string())? {
            if item
                .map_err(|e| e.to_string())?
                .file_name()
                .to_string_lossy()
                .starts_with("job-")
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
fn legacy_scope_matches(base: &Path, args: &JsonValue, policy: &JsonValue) -> Result<bool, String> {
    // Pre-fingerprint clients could only have requested explicit paths.
    if args.get("source_set").is_some() {
        return Ok(false);
    }
    let opts = scope(base, args)?;
    let reads = opts
        .all("read")
        .into_iter()
        .chain(opts.all("write"))
        .chain(opts.all("check-input"))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let pins = policy
        .get("check_inputs")
        .and_then(JsonValue::as_object)
        .ok_or("Invalid saved input pins")?
        .iter()
        .map(|(key, _)| key.to_owned())
        .collect::<BTreeSet<_>>();
    Ok(util::get_str(policy, "project") == opts.one("project")
        && args.get("model") == policy.get("model")
        && args.get("max_context_bytes") == policy.get("max_context_bytes")
        && args.get("return_file") == policy.get("return_file")
        && pins == opts.all("check-input").into_iter().collect()
        && policy.get("scoped_inputs") == Some(&util::strings(&reads))
        && [
            ("write", "write"),
            ("create", "create"),
            ("checks", "check"),
        ]
        .iter()
        .all(|(field, flag)| policy.get(field) == Some(&util::strings(&opts.all(flag)))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_replay_binds_model_budget_and_return_file() {
        let dir = util::TempDir::new().unwrap();
        let base = dir.path().join("install");
        let project = dir.path().join("project");
        util::ensure_dir(&base.join("runtime"), 0o700).unwrap();
        util::ensure_dir(&project, 0o700).unwrap();
        fs::write(base.join("runtime/engine.json"), r#"{"engine":"docker"}"#).unwrap();
        fs::write(base.join("config.json"), r#"{"base_url":"http://127.0.0.1:1/v1","model":"fixture","api_key_env":"SKY_KEY","max_output_tokens":32}"#).unwrap();
        let mut args = util::obj(vec![
            ("project", util::s(project.to_str().unwrap())),
            ("checks", util::strings(&["cat example".into()])),
            ("create", util::strings(&["answer.txt".into()])),
        ]);
        let mut policy = args.clone();
        for (key, value) in [
            ("scoped_inputs", util::strings(&[])),
            ("check_inputs", util::obj(vec![])),
            ("write", util::strings(&[])),
        ] {
            util::set_field(&mut policy, key, value);
        }
        assert!(legacy_scope_matches(&base, &args, &policy).unwrap());
        for (key, value) in [
            ("model", util::s("granted")),
            ("max_context_bytes", util::n(222_000)),
            ("return_file", util::s("answer.txt")),
        ] {
            util::set_field(&mut args, key, value.clone());
            assert!(!legacy_scope_matches(&base, &args, &policy).unwrap());
            util::set_field(&mut policy, key, value);
            assert!(legacy_scope_matches(&base, &args, &policy).unwrap());
        }
    }

    #[test]
    fn damaged_history_is_scoped_to_its_verified_policy_owner() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-history-{}", super::super::super::unique_id()));
        util::ensure_dir(&root.join("policies"), 0o700).unwrap();
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let bytes = json::stringify(&util::obj(vec![
            ("project", util::s(a.to_str().unwrap())),
            ("session", util::s("test")),
        ]));
        let sha = sky::sha256::hex(bytes.as_bytes());
        let policy = root.join("policies").join(format!("{sha}.json"));
        util::write_new(&policy, bytes.as_bytes(), 0o600).unwrap();
        let job = root
            .join("runs")
            .join(format!("agent-{}/job-1", &sha[..24]));
        util::ensure_dir(&job, 0o700).unwrap();
        fs::write(job.join("REQUEST.json"), "{").unwrap();
        let catalog = Catalog::default();
        assert!(catalog.request(&root, "new", b.to_str(), true).is_ok());
        assert!(catalog.request(&root, "same", a.to_str(), true).is_err());
        assert!(catalog.request(&root, "same", None, false).is_err());
        fs::write(policy, "invalid").unwrap();
        assert!(
            Catalog::default()
                .request(&root, "other", b.to_str(), true)
                .is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ambiguous_historical_or_corrupt_binding_fails_closed() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-legacy-{}", super::super::super::unique_id()));
        util::ensure_dir(&root.join("policies"), 0o700).unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let project = project.to_str().unwrap();
        for nonce in ["one", "two"] {
            let bytes = json::stringify(&util::obj(vec![
                ("session", util::s(nonce)),
                ("project", util::s(project)),
            ]));
            let sha = sky::sha256::hex(bytes.as_bytes());
            let path = root.join("policies").join(format!("{sha}.json"));
            util::write_new(&path, bytes.as_bytes(), 0o600).unwrap();
            let folder = root
                .join("runs")
                .join(format!("agent-{}", &sha[..24]))
                .join("job-1");
            util::ensure_dir(&folder, 0o700).unwrap();
            util::save_json(
                &folder.join("REQUEST.json"),
                &util::obj(vec![
                    ("request_id", util::s("same")),
                    ("policy_sha256", util::s(sha)),
                ]),
            )
            .unwrap();
        }
        let catalog = Catalog::default();
        assert!(
            catalog
                .request(&root, "same", Some(project), true)
                .err()
                .unwrap()
                .contains("Ambiguous")
        );
        assert!(catalog.request(&root, "unknown", None, false).is_err());
        assert!(!root.join("runs/session-requests").exists());
        let request = catalog
            .request(&root, "fresh", Some(project), true)
            .unwrap();
        assert!(request.try_lock().unwrap());
        let peer = catalog
            .request(&root, "fresh", Some(project), true)
            .unwrap();
        assert!(!peer.try_lock().unwrap());
        fs::write(&request.record, b"{").unwrap();
        assert!(request.lookup(None).is_err());
        drop((peer, request));
        fs::remove_dir_all(root).unwrap();
    }
}
