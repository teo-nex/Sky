// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::contract::validate_path_syntax;
use crate::native_fs::{FileSnapshot, Root};
use crate::sha256;
use std::collections::HashMap;

pub const ERR_BACKUP_INTEGRITY: &str = "BACKUP_INTEGRITY";
pub const ERR_INVALID_ARGUMENTS: &str = "INVALID_ARGUMENTS";
pub const ERR_SIZE_LIMIT: &str = "SIZE_LIMIT";

const MAX_BACKUP_BYTES: usize = 4_194_304;

#[derive(Debug, Clone, PartialEq, Eq)]
struct BackupRecord {
    relative_path: String,
    original: Option<OriginalBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OriginalBinding {
    sha256: String,
    mode: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RootBinding {
    dev: u64,
    inode: u64,
}

pub struct Backups {
    root_binding: Option<RootBinding>,
    records: HashMap<String, BackupRecord>,
}

impl Default for Backups {
    fn default() -> Self {
        Self::new()
    }
}

impl Backups {
    pub fn new() -> Self {
        Backups {
            root_binding: None,
            records: HashMap::new(),
        }
    }

    pub fn ensure(
        &mut self,
        private: &Root,
        path: &str,
        original: Option<&FileSnapshot>,
    ) -> Result<(), String> {
        // 1. Validate original relative writable path BEFORE IO; reject credentials/protected/traversal
        if validate_path_syntax(path, true).is_err() {
            return Err(ERR_INVALID_ARGUMENTS.to_string());
        }

        // 2. Validate original snapshot if Some
        if let Some(snap) = original {
            if snap.bytes.len() > MAX_BACKUP_BYTES {
                return Err(ERR_SIZE_LIMIT.to_string());
            }
            if snap.mode > 0o777 || (snap.mode & 0o400) == 0 {
                return Err(ERR_INVALID_ARGUMENTS.to_string());
            }
            if sha256::hex(&snap.bytes) != snap.sha256 {
                return Err(ERR_BACKUP_INTEGRITY.to_string());
            }
        }

        // 3. Every call private.verify_visible_root before admission including original None
        if private.verify_visible_root().is_err() {
            return Err(ERR_BACKUP_INTEGRITY.to_string());
        }

        // 4. First call binds actual private root dev/inode; later call must use same pinned root identity
        let current_binding = RootBinding {
            dev: private.dev,
            inode: private.inode,
        };
        match self.root_binding {
            None => {
                self.root_binding = Some(current_binding);
            }
            Some(bound) => {
                if bound != current_binding {
                    return Err(ERR_BACKUP_INTEGRITY.to_string());
                }
            }
        }

        let backup_name = format!("b-{}.bin", sha256::hex(path.as_bytes()));

        // 5. Check if record already exists
        if let Some(record) = self.records.get(path) {
            // Path must match exact relative path
            if record.relative_path != path {
                return Err(ERR_BACKUP_INTEGRITY.to_string());
            }

            match (&record.original, original) {
                (None, None) => {
                    // Later None remains None
                    Ok(())
                }
                (Some(bound_orig), Some(snap)) => {
                    // Compare supplied immutable original SHA/mode against trusted record
                    if snap.sha256 != bound_orig.sha256
                        || (snap.mode & 0o777) != (bound_orig.mode & 0o777)
                    {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }

                    // Read backup file from pinned Root: private.read(name, 4194304)
                    let read_res = private.read(&backup_name, MAX_BACKUP_BYTES);
                    let backup_snap = match read_res {
                        Ok(Some(s)) => s,
                        _ => return Err(ERR_BACKUP_INTEGRITY.to_string()),
                    };

                    // Exact original bytes/hash and mode 0600
                    if (backup_snap.mode & 0o777) != 0o600 {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }
                    if backup_snap.bytes != snap.bytes {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }
                    if backup_snap.sha256 != bound_orig.sha256 {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }
                    if sha256::hex(&backup_snap.bytes) != bound_orig.sha256 {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }

                    Ok(())
                }
                // Supplied Some for None record, or None for Some record -> immutable binding error
                _ => Err(ERR_BACKUP_INTEGRITY.to_string()),
            }
        } else {
            // First call for this path
            match original {
                None => {
                    // Record explicit None, create no fake file
                    self.records.insert(
                        path.to_string(),
                        BackupRecord {
                            relative_path: path.to_string(),
                            original: None,
                        },
                    );
                    Ok(())
                }
                Some(snap) => {
                    // native private.create(name, original.bytes, 0600), exact exclusive fresh creation
                    let created = match private.create(&backup_name, &snap.bytes, 0o600) {
                        Ok(c) => c,
                        Err(_) => return Err(ERR_BACKUP_INTEGRITY.to_string()),
                    };

                    // Confirm returned snapshot sha and mode 0600, safe fields
                    if (created.mode & 0o777) != 0o600 {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }
                    if created.sha256 != snap.sha256 {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }
                    if created.bytes != snap.bytes {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }
                    if sha256::hex(&created.bytes) != snap.sha256 {
                        return Err(ERR_BACKUP_INTEGRITY.to_string());
                    }

                    // Record immutable hash/original mode only after verified creation
                    self.records.insert(
                        path.to_string(),
                        BackupRecord {
                            relative_path: path.to_string(),
                            original: Some(OriginalBinding {
                                sha256: snap.sha256.clone(),
                                mode: snap.mode & 0o777,
                            }),
                        },
                    );
                    Ok(())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backup_name_determinism_and_collision_resistance() {
        let name1 = format!("b-{}.bin", sha256::hex("file1.txt".as_bytes()));
        let name2 = format!("b-{}.bin", sha256::hex("file2.txt".as_bytes()));
        let name1_again = format!("b-{}.bin", sha256::hex("file1.txt".as_bytes()));

        assert_eq!(name1, name1_again);
        assert_ne!(name1, name2);
        assert!(name1.starts_with("b-"));
        assert!(name1.ends_with(".bin"));
        assert_eq!(name1.len(), 2 + 64 + 4);
    }
}
