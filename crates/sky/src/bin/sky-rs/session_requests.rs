//! Durable routing for the session MCP facade. The per-request lease spans
//! registration, submission, and the lifetime of the fixed-policy server.
use super::{scope, util};
use sky::json::{self, JsonValue};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

fn digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(super) struct Request {
    base: PathBuf,
    id: String,
    record: PathBuf,
    lease: File,
}

impl Request {
    pub fn open(base: &Path, id: &str) -> Result<Self, String> {
        let root = base.join("runs/session-requests");
        util::ensure_dir(&root, 0o700)?;
        let key = sky::sha256::hex(id.as_bytes());
        let path = root.join(format!("{key}.lock"));
        util::reject_symlink_components(&path)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        let lease = options.open(path).map_err(|e| e.to_string())?;
        if !lease.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("Invalid session request lock".into());
        }
        Ok(Self {
            base: base.to_owned(),
            id: id.into(),
            record: root.join(format!("{key}.json")),
            lease,
        })
    }

    pub fn try_lock(&self) -> Result<bool, String> {
        match self.lease.try_lock() {
            Ok(()) => Ok(true),
            Err(fs::TryLockError::WouldBlock) => Ok(false),
            Err(fs::TryLockError::Error(e)) => Err(format!("Cannot lock session request: {e}")),
        }
    }

    fn registration(&self, sha: &str) -> Result<JsonValue, String> {
        if !digest(sha) {
            return Err("Invalid saved session policy digest".into());
        }
        let path = self.base.join("policies").join(format!("{sha}.json"));
        Ok(util::obj(vec![
            (
                "policy",
                util::s(path.to_str().ok_or("Non-Unicode policy path")?),
            ),
            ("policy_sha256", util::s(sha)),
        ]))
    }

    pub fn save(&self, registration: &JsonValue, args: &JsonValue) -> Result<(), String> {
        let sha = util::get_str(registration, "policy_sha256").ok_or("Missing policy digest")?;
        self.registration(sha)?;
        util::save_json(
            &self.record,
            &util::obj(vec![
                ("request_id", util::s(&self.id)),
                ("policy_sha256", util::s(sha)),
                (
                    "args_sha256",
                    util::s(sky::sha256::hex(json::stringify(args).as_bytes())),
                ),
            ]),
        )?;
        #[cfg(unix)]
        {
            // The mapping must survive a crash before any child can be submitted.
            let folder = self.record.parent().ok_or("Invalid request directory")?;
            for dir in [folder, folder.parent().ok_or("Invalid runs directory")?] {
                File::open(dir)
                    .and_then(|fd| fd.sync_all())
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn lookup(&self, args: Option<&JsonValue>) -> Result<Option<JsonValue>, String> {
        match fs::symlink_metadata(&self.record) {
            Ok(_) => {
                let row = json::parse_control(&sky::contract::read_control_file(&self.record)?)?;
                let expected = util::get_str(&row, "args_sha256")
                    .filter(|sha| digest(sha))
                    .ok_or("Invalid saved request fingerprint")?;
                if util::get_str(&row, "request_id") != Some(&self.id) {
                    return Err("Invalid saved session request identity".into());
                }
                if args.is_some_and(|args| {
                    sky::sha256::hex(json::stringify(args).as_bytes()) != expected
                }) {
                    return Err("Request ID reused with different scope or task".into());
                }
                let sha =
                    util::get_str(&row, "policy_sha256").ok_or("Missing saved policy digest")?;
                self.registration(sha).map(Some)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.legacy(args),
            Err(e) => Err(e.to_string()),
        }
    }

    // Before the index existed, the only link was REQUEST.json plus its policy.
    // More than one match is possible on installations affected by the bug.
    fn legacy(&self, args: Option<&JsonValue>) -> Result<Option<JsonValue>, String> {
        let mut found = None;
        for dir in fs::read_dir(self.base.join("runs")).map_err(|e| e.to_string())? {
            let dir = dir.map_err(|e| e.to_string())?;
            let name = dir.file_name();
            if !name
                .to_str()
                .and_then(|n| n.strip_prefix("agent-"))
                .is_some_and(|sha| {
                    sha.len() == 24
                        && sha
                            .bytes()
                            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                })
            {
                continue;
            }
            util::reject_symlink_components(&dir.path())?;
            for job in fs::read_dir(dir.path()).map_err(|e| e.to_string())? {
                let job = job.map_err(|e| e.to_string())?;
                if !job.file_name().to_string_lossy().starts_with("job-") {
                    continue;
                }
                let path = job.path().join("REQUEST.json");
                // Fixed workers cannot start until REQUEST has been published.
                match fs::symlink_metadata(&path) {
                    Ok(_) => (),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.to_string()),
                }
                let req = json::parse_control(&sky::contract::read_control_file(&path)?)?;
                if util::get_str(&req, "request_id").ok_or("Invalid saved job identity")? != self.id
                {
                    continue;
                }
                let sha = util::get_str(&req, "policy_sha256").ok_or("Missing saved job policy")?;
                let reg = self.registration(sha)?;
                if dir.file_name().to_str() != Some(&format!("agent-{}", &sha[..24])) {
                    return Err("Saved request is in the wrong policy directory".into());
                }
                let bytes = sky::contract::read_control_file(Path::new(
                    util::get_str(&reg, "policy").unwrap(),
                ))?;
                if sky::sha256::hex(bytes.as_bytes()) != sha {
                    return Err("Saved policy digest mismatch".into());
                }
                let policy = json::parse_control(&bytes)?;
                if policy.get("session").is_none() {
                    continue;
                }
                if found.is_some() {
                    return Err(
                        "Ambiguous saved session request: multiple matching policies".into(),
                    );
                }
                if let Some(args) = args {
                    if util::get_str(&req, "task") != util::get_str(args, "task")
                        || !legacy_scope_matches(&self.base, args, &policy)?
                    {
                        return Err("Request ID reused with different scope or task".into());
                    }
                }
                found = Some(reg);
            }
        }
        Ok(found)
    }
}

fn legacy_scope_matches(base: &Path, args: &JsonValue, policy: &JsonValue) -> Result<bool, String> {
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
    fn ambiguous_legacy_and_damaged_reservations_cannot_be_submitted_again() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-session-index-{}", super::super::unique_id()));
        util::ensure_dir(&base.join("policies"), 0o700).unwrap();
        let request = Request::open(&base, "same").unwrap();
        assert!(request.try_lock().unwrap());
        let peer = Request::open(&base, "same").unwrap();
        assert!(!peer.try_lock().unwrap());
        let args = util::obj(vec![
            ("request_id", util::s("same")),
            ("task", util::s("job")),
        ]);
        let mut last = None;
        for nonce in ["one", "two"] {
            let bytes = json::stringify(&util::obj(vec![("session", util::s(nonce))]));
            let sha = sky::sha256::hex(bytes.as_bytes());
            let reg = request.registration(&sha).unwrap();
            let folder = base
                .join("runs")
                .join(format!("agent-{}", &sha[..24]))
                .join("job-1");
            util::ensure_dir(&folder, 0o700).unwrap();
            util::write_new(
                Path::new(util::get_str(&reg, "policy").unwrap()),
                bytes.as_bytes(),
                0o600,
            )
            .unwrap();
            util::save_json(
                &folder.join("REQUEST.json"),
                &util::obj(vec![
                    ("request_id", util::s("same")),
                    ("task", util::s("job")),
                    ("policy_sha256", util::s(&sha)),
                ]),
            )
            .unwrap();
            last = Some(reg);
        }
        assert!(request.lookup(None).unwrap_err().contains("Ambiguous"));
        request.save(&last.unwrap(), &args).unwrap();
        assert!(request.lookup(Some(&args)).unwrap().is_some());
        assert!(request.lookup(Some(&util::obj(vec![]))).is_err());
        fs::write(&request.record, b"{").unwrap();
        assert!(request.lookup(None).is_err());
        drop(request);
        assert!(peer.try_lock().unwrap());
        drop(peer);
        fs::remove_dir_all(base).unwrap();
    }
}
