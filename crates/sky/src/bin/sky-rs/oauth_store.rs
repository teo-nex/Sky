//! Serialized session updates. Never return contents of a credential file in an error.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sky::json::{self, JsonValue};

pub struct Session {
    dir: PathBuf,
    _lock: File,
}

#[cfg(unix)]
fn owner_only(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == rustix::process::getuid().as_raw()
        && meta.mode() & 0o077 == 0
        && (meta.is_dir() || meta.nlink() == 1)
}

#[cfg(windows)]
fn owner_only(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 == 0
}

#[cfg(windows)]
fn restrict_directory(dir: &Path) -> Result<(), String> {
    use std::process::Command;
    let system =
        PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?).join("System32");
    let user = Command::new(system.join("whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .map_err(|_| "Cannot identify credential owner")?;
    let text = std::str::from_utf8(&user.stdout).map_err(|_| "Invalid credential owner")?;
    let sid = text
        .trim()
        .rsplit(',')
        .next()
        .unwrap_or("")
        .trim_matches('"');
    if !user.status.success()
        || !sid.starts_with("S-1-")
        || !sid[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
    {
        return Err("Invalid credential owner".into());
    }
    let status = Command::new(system.join("icacls.exe"))
        .arg(dir)
        .args([
            "/inheritance:r",
            "/grant:r",
            &format!("*{sid}:(OI)(CI)F"),
            "/Q",
        ])
        .output()
        .map_err(|_| "Cannot restrict credential directory")?;
    if !status.status.success() {
        return Err("Cannot restrict credential directory".into());
    }
    Ok(())
}

#[cfg(unix)]
fn try_lock_exclusive(file: &File) -> Result<(), ()> {
    use std::os::fd::AsFd;
    rustix::fs::flock(
        file.as_fd(),
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )
    .map_err(|_| ())
}

#[cfg(windows)]
fn try_lock_exclusive(file: &File) -> Result<(), ()> {
    use std::os::windows::io::AsRawHandle;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: usize,
    }
    unsafe {
        extern "system" {
            fn LockFileEx(
                file: usize,
                flags: u32,
                reserved: u32,
                low: u32,
                high: u32,
                overlapped: *mut Overlapped,
            ) -> i32;
        }
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event: 0,
        };
        if LockFileEx(
            file.as_raw_handle() as usize,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        ) == 0
        {
            return Err(());
        }
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn try_lock_exclusive(_file: &File) -> Result<(), ()> {
    // Platforms without a locking primitive serialize on the create_new
    // staging discipline inside write(); the beta targets only unix/windows.
    Ok(())
}

impl Session {
    pub fn open(base: &Path) -> Result<Self, String> {
        let dir = base
            .canonicalize()
            .map_err(|_| "Missing installation")?
            .join("auth");
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err("Cannot create credential directory".into()),
        }
        let meta = fs::symlink_metadata(&dir).map_err(|_| "Cannot inspect credential directory")?;
        if !meta.is_dir() || !owner_only(&meta) {
            return Err("Credential directory is not private".into());
        }
        #[cfg(windows)]
        restrict_directory(&dir)?;
        let path = dir.join("session.lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        if let Ok(info) = fs::symlink_metadata(&path) {
            if !info.is_file() || !owner_only(&info) {
                return Err("Unsafe credential lock".into());
            }
        }
        let lock = options
            .open(path)
            .map_err(|_| "Cannot open credential lock")?;
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            match try_lock_exclusive(&lock) {
                Ok(()) => break,
                Err(()) if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(()) => return Err("Another Sky process is updating the session".into()),
            }
        }
        Ok(Self { dir, _lock: lock })
    }

    fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.dir.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("Cannot inspect credentials".into()),
        };
        if !meta.is_file() || !owner_only(&meta) {
            return Err("Credentials are not owner-only".into());
        }
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|f| f.take(1_000_001).read_to_end(&mut bytes))
            .map_err(|_| "Cannot read credentials")?;
        if bytes.len() > 1_000_000 {
            return Err("Oversized credential file".into());
        }
        Ok(Some(bytes))
    }

    fn write(&self, name: &str, data: &[u8]) -> Result<(), String> {
        let mut random = [0u8; 8];
        sky::secutil::fill_random(&mut random).map_err(|_| "Cannot stage credentials")?;
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let staging = self.dir.join(format!(".stage-{suffix}"));
        let result = (|| -> Result<(), String> {
            {
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options
                    .open(&staging)
                    .map_err(|_| "Cannot stage credentials")?;
                file.write_all(data)
                    .and_then(|_| file.sync_all())
                    .map_err(|_| "Cannot save credentials")?;
            }
            super::util::atomic_rename(&staging, &self.dir.join(name))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&staging);
        }
        result
    }

    pub fn load(&self) -> Result<JsonValue, String> {
        match self.read("chatgpt.json")? {
            Some(data) => {
                let text = std::str::from_utf8(&data).map_err(|_| "Invalid credential document")?;
                json::parse_control(text).map_err(|_| "Invalid credential document".into())
            }
            None => Ok(JsonValue::Object(vec![])),
        }
    }

    pub fn save(&self, value: &JsonValue) -> Result<(), String> {
        self.write("chatgpt.json", json::stringify(value).as_bytes())
    }

    pub fn host_id(&self) -> Result<String, String> {
        if let Some(bytes) = self.read("host-id")? {
            let id = String::from_utf8(bytes).map_err(|_| "Invalid host identity")?;
            let uuid = id
                .strip_prefix("urn:uuid:")
                .ok_or("Invalid host identity")?;
            if uuid.len() != 36
                || !uuid.bytes().enumerate().all(|(i, b)| {
                    if [8, 13, 18, 23].contains(&i) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
            {
                return Err("Invalid host identity".into());
            }
            return Ok(id);
        }
        let mut bytes = [0u8; 16];
        sky::secutil::fill_random(&mut bytes).map_err(|_| "Cannot generate host identity")?;
        bytes[6] = (bytes[6] & 15) | 64;
        bytes[8] = (bytes[8] & 63) | 128;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let id = format!(
            "urn:uuid:{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        );
        self.write("host-id", id.as_bytes())?;
        Ok(id)
    }
}
