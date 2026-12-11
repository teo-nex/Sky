// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const OCI_SPEC_BOUNDS: &str = "OCI_SPEC_BOUNDS";
pub const INVALID_OCI_SPEC: &str = "INVALID_OCI_SPEC";

pub struct OciSpecExpected<'a> {
    pub cid: &'a str,
    pub nonce: &'a str,
    pub seccomp_digest: &'a str,
    pub argv: &'a [&'a str],
}

pub struct OciSpecSnapshot {
    pub(super) stdout_digest: [u8; 32],
    pub(super) cid_bytes: [u8; 64],
    pub(super) nonce_bytes: [u8; 32],
}

impl OciSpecSnapshot {
    pub fn execution_authority(&self) -> bool {
        false
    }
    pub fn same_boundary(&self, other: &Self) -> bool {
        self.stdout_digest == other.stdout_digest
            && self.cid_bytes == other.cid_bytes
            && self.nonce_bytes == other.nonce_bytes
    }
}

fn is_hex_lower(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_argv_str(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn has_only_keys(obj: &[(String, crate::json::JsonValue)], allowed: &[&str]) -> bool {
    for (k, _) in obj {
        if !allowed.contains(&k.as_str()) {
            return false;
        }
    }
    true
}

fn get_opt_field<'a>(
    obj: &'a [(String, crate::json::JsonValue)],
    key: &str,
) -> Option<&'a crate::json::JsonValue> {
    for (k, v) in obj {
        if k == key {
            return Some(v);
        }
    }
    None
}

fn check_mapping(arr: &[crate::json::JsonValue], expected: [(u64, u64, u64); 3]) -> bool {
    if arr.len() != 3 {
        return false;
    }
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return false;
        };
        if obj.len() != 3 || !has_only_keys(obj, &["containerID", "hostID", "size"]) {
            return false;
        }
        let (c, h, s) = expected[idx];
        let cid = get_opt_field(obj, "containerID").and_then(|v| v.as_u64());
        let hid = get_opt_field(obj, "hostID").and_then(|v| v.as_u64());
        let sz = get_opt_field(obj, "size").and_then(|v| v.as_u64());
        if cid != Some(c) || hid != Some(h) || sz != Some(s) {
            return false;
        }
    }
    true
}

struct OciMountRule<'a> {
    destination: &'a str,
    typ: &'a str,
    source: &'a str,
    req_opts: &'a [&'a str],
    allowed_opts: &'a [&'a str],
}

fn validate_mount(
    mount_val: &crate::json::JsonValue,
    rules: &[OciMountRule<'_>],
    seen_dest: &mut [bool; 16],
) -> bool {
    let Some(obj) = mount_val.as_object() else {
        return false;
    };
    if !has_only_keys(obj, &["destination", "type", "source", "options"]) {
        return false;
    }
    let Some(dst) = get_opt_field(obj, "destination").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(typ) = get_opt_field(obj, "type").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(src) = get_opt_field(obj, "source").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(opts_arr) = get_opt_field(obj, "options").and_then(|v| v.as_array()) else {
        return false;
    };
    if opts_arr.is_empty() || opts_arr.len() > 16 {
        return false;
    }

    let mut rule_idx = None;
    for (i, r) in rules.iter().enumerate() {
        if r.destination == dst {
            rule_idx = Some(i);
            break;
        }
    }
    let Some(idx) = rule_idx else {
        return false;
    };
    if seen_dest[idx] {
        return false;
    }
    let rule = &rules[idx];
    if rule.typ != typ || rule.source != src {
        return false;
    }

    let mut opt_strs: [&str; 16] = [""; 16];
    for (j, opt_v) in opts_arr.iter().enumerate() {
        let Some(s) = opt_v.as_str() else {
            return false;
        };
        if s.is_empty() || s.len() > 128 {
            return false;
        }
        if !rule.allowed_opts.contains(&s) {
            return false;
        }
        opt_strs[j] = s;
    }
    let opt_slice = &opt_strs[..opts_arr.len()];
    for req in rule.req_opts {
        if !opt_slice.contains(req) {
            return false;
        }
    }

    seen_dest[idx] = true;
    true
}

pub fn validate_oci_spec(
    capture: &crate::oci_probe::Capture,
    expected: &OciSpecExpected<'_>,
) -> Result<OciSpecSnapshot, &'static str> {
    validate_inputs(capture, expected)?;
    let Ok(stdout_str) = std::str::from_utf8(&capture.stdout) else {
        return Err(INVALID_OCI_SPEC);
    };
    let Ok(root_json) = crate::json::parse(stdout_str) else {
        return Err(INVALID_OCI_SPEC);
    };
    let Some(root_obj) = root_json.as_object() else {
        return Err(INVALID_OCI_SPEC);
    };

    validate_root(root_obj, expected)?;
    validate_process(root_obj, expected)?;
    let Some(linux_obj) = get_opt_field(root_obj, "linux").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    validate_resources(linux_obj)?;
    validate_namespaces(linux_obj)?;
    validate_seccomp(linux_obj, expected)?;
    validate_mounts(root_obj, expected)?;
    validate_paths(linux_obj)?;
    let stdout_digest = crate::sha256::digest(&capture.stdout);
    let mut cid_bytes = [0u8; 64];
    cid_bytes.copy_from_slice(expected.cid.as_bytes());
    let mut nonce_bytes = [0u8; 32];
    nonce_bytes.copy_from_slice(expected.nonce.as_bytes());

    Ok(OciSpecSnapshot {
        stdout_digest,
        cid_bytes,
        nonce_bytes,
    })
}

type Object<'a> = &'a [(String, crate::json::JsonValue)];

fn validate_inputs(
    capture: &crate::oci_probe::Capture,
    expected: &OciSpecExpected<'_>,
) -> Result<(), &'static str> {
    let stdout_len = capture.stdout.len();
    if stdout_len < 1 || stdout_len > 65536 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let stderr_len = capture.stderr.len();
    if stderr_len > 65536 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let cid_len = expected.cid.len();
    if cid_len < 1 || cid_len > 64 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let nonce_len = expected.nonce.len();
    if nonce_len < 1 || nonce_len > 32 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let sec_len = expected.seccomp_digest.len();
    if sec_len < 1 || sec_len > 64 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let argv_len = expected.argv.len();
    if argv_len < 1 || argv_len > 32 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let mut total_argv_len: usize = 0;
    for arg in expected.argv {
        let blen = arg.len();
        if blen < 1 || blen > 1024 {
            return Err(OCI_SPEC_BOUNDS);
        }
        let Some(sum) = total_argv_len.checked_add(blen) else {
            return Err(OCI_SPEC_BOUNDS);
        };
        if sum > 8192 {
            return Err(OCI_SPEC_BOUNDS);
        }
        total_argv_len = sum;
    }

    if cid_len != 64 || !is_hex_lower(expected.cid) {
        return Err(INVALID_OCI_SPEC);
    }
    if nonce_len != 32 || !is_hex_lower(expected.nonce) {
        return Err(INVALID_OCI_SPEC);
    }
    if sec_len != 64 || !is_hex_lower(expected.seccomp_digest) {
        return Err(INVALID_OCI_SPEC);
    }
    if expected.argv[0] != "/usr/local/cargo/bin/cargo"
        && expected.argv[0] != "/usr/local/cargo/bin/rustc"
        && expected.argv[0] != "/usr/local/bin/python3"
        && expected.argv[0] != "/usr/local/bin/node"
    {
        return Err(INVALID_OCI_SPEC);
    }
    if expected.argv[0] == "/usr/local/bin/python3" || expected.argv[0] == "/usr/local/bin/node" {
        for arg in expected.argv {
            if arg.is_empty() || arg.chars().any(|c| c.is_control()) {
                return Err(INVALID_OCI_SPEC);
            }
        }
    } else {
        for arg in expected.argv {
            if !valid_argv_str(arg) {
                return Err(INVALID_OCI_SPEC);
            }
        }
    }

    if capture.status != crate::oci_probe::CaptureStatus::Completed
        || capture.exit_code != Some(0)
        || !capture.child_reaped
        || !capture.pipes_closed
        || !capture.output_complete
        || capture.unreaped_child.is_some()
        || capture.signals_before_reap != 0
        || capture.signals_after_reap != 0
        || !capture.stderr.is_empty()
        || capture.scope_cleanup_verified
        || !capture.wall_seconds.is_finite()
        || capture.wall_seconds < 0.0
        || capture.wall_seconds > 10.0
    {
        return Err(INVALID_OCI_SPEC);
    }

    Ok(())
}

fn validate_root(root_obj: Object<'_>, expected: &OciSpecExpected<'_>) -> Result<(), &'static str> {
    let Some(oci_ver) = get_opt_field(root_obj, "ociVersion").and_then(|v| v.as_str()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_ver != "1.3.0" {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(root_fs) = get_opt_field(root_obj, "root").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if get_opt_field(root_fs, "readonly").and_then(|v| v.as_bool()) != Some(true) {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(root_path) = get_opt_field(root_fs, "path").and_then(|v| v.as_str()) else {
        return Err(INVALID_OCI_SPEC);
    };
    let prefix = "/var/home/core/.local/share/containers/storage/overlay/";
    let suffix = "/merged";
    let Some(mid) = root_path
        .strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
    else {
        return Err(INVALID_OCI_SPEC);
    };
    if mid.len() != 64 || !is_hex_lower(mid) {
        return Err(INVALID_OCI_SPEC);
    }

    if let Some(hooks_val) = get_opt_field(root_obj, "hooks") {
        match hooks_val {
            crate::json::JsonValue::Null => {}
            crate::json::JsonValue::Object(entries) => {
                if !entries.is_empty() {
                    return Err(INVALID_OCI_SPEC);
                }
            }
            _ => return Err(INVALID_OCI_SPEC),
        }
    }

    let cid_12 = &expected.cid[..12];
    if let Some(hn_val) = get_opt_field(root_obj, "hostname") {
        let Some(hn_str) = hn_val.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        if hn_str != cid_12 {
            return Err(INVALID_OCI_SPEC);
        }
    }

    Ok(())
}

fn validate_process(
    root_obj: Object<'_>,
    expected: &OciSpecExpected<'_>,
) -> Result<(), &'static str> {
    let Some(proc_obj) = get_opt_field(root_obj, "process").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if let Some(t_val) = get_opt_field(proc_obj, "terminal") {
        if t_val.as_bool() != Some(false) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if get_opt_field(proc_obj, "noNewPrivileges").and_then(|v| v.as_bool()) != Some(true) {
        return Err(INVALID_OCI_SPEC);
    }
    if get_opt_field(proc_obj, "cwd").and_then(|v| v.as_str()) != Some("/work") {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(user_obj) = get_opt_field(proc_obj, "user").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if get_opt_field(user_obj, "uid").and_then(|v| v.as_u64()) != Some(501)
        || get_opt_field(user_obj, "gid").and_then(|v| v.as_u64()) != Some(501)
    {
        return Err(INVALID_OCI_SPEC);
    }
    if let Some(umask_val) = get_opt_field(user_obj, "umask") {
        if umask_val.as_u64() != Some(18) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    let Some(add_gids) = get_opt_field(user_obj, "additionalGids").and_then(|v| v.as_array())
    else {
        return Err(INVALID_OCI_SPEC);
    };
    if add_gids.len() != 2 {
        return Err(INVALID_OCI_SPEC);
    }
    let (Some(g0), Some(g1)) = (add_gids[0].as_u64(), add_gids[1].as_u64()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !((g0 == 501 && g1 == 1000) || (g0 == 1000 && g1 == 501)) {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(caps_obj) = get_opt_field(proc_obj, "capabilities").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !has_only_keys(
        caps_obj,
        &[
            "bounding",
            "effective",
            "inheritable",
            "permitted",
            "ambient",
        ],
    ) {
        return Err(INVALID_OCI_SPEC);
    }
    for (_, cap_v) in caps_obj {
        let Some(arr) = cap_v.as_array() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !arr.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let gate_lit = "set -eu\nIFS= read -r SKY_GATE_TOKEN\ntest \"$SKY_GATE_TOKEN\" = \"$1\" || exit 125\nshift\nexec \"$@\"\n";
    let Some(args_arr) = get_opt_field(proc_obj, "args").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if args_arr.len() != 5 + expected.argv.len() {
        return Err(INVALID_OCI_SPEC);
    }
    let fixed_prefix = ["/bin/sh", "-c", gate_lit, "--", expected.nonce];
    for (i, &exp_s) in fixed_prefix.iter().enumerate() {
        if args_arr[i].as_str() != Some(exp_s) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    for (i, &exp_s) in expected.argv.iter().enumerate() {
        if args_arr[5 + i].as_str() != Some(exp_s) {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let Some(env_arr) = get_opt_field(proc_obj, "env").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if env_arr.len() != 9 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_hostname = format!("HOSTNAME={}", &expected.cid[..12]);
    let exp_envs = [
        "TMPDIR=/tmp",
        "LANG=C.UTF-8",
        "HOME=/scratch/home",
        "CARGO_HOME=/scratch/cargo",
        "CARGO_TARGET_DIR=/scratch/target",
        "CARGO_NET_OFFLINE=true",
        "RUSTUP_HOME=/usr/local/rustup",
        "PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin",
        exp_hostname.as_str(),
    ];
    let mut env_seen = [false; 9];
    for item in env_arr {
        let Some(s) = item.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        let mut found = false;
        for (i, &exp_e) in exp_envs.iter().enumerate() {
            if s == exp_e {
                if env_seen[i] {
                    return Err(INVALID_OCI_SPEC);
                }
                env_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }

    Ok(())
}

fn validate_resources(linux_obj: Object<'_>) -> Result<(), &'static str> {
    let Some(res_obj) = get_opt_field(linux_obj, "resources").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    let Some(mem_obj) = get_opt_field(res_obj, "memory").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if get_opt_field(mem_obj, "limit").and_then(|v| v.as_u64()) != Some(536870912)
        || get_opt_field(mem_obj, "swap").and_then(|v| v.as_u64()) != Some(536870912)
    {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(cpu_obj) = get_opt_field(res_obj, "cpu").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if get_opt_field(cpu_obj, "quota").and_then(|v| v.as_u64()) != Some(100000)
        || get_opt_field(cpu_obj, "period").and_then(|v| v.as_u64()) != Some(100000)
    {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(pids_obj) = get_opt_field(res_obj, "pids").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if get_opt_field(pids_obj, "limit").and_then(|v| v.as_u64()) != Some(128) {
        return Err(INVALID_OCI_SPEC);
    }
    if let Some(rdev) = get_opt_field(res_obj, "devices") {
        let Some(arr) = rdev.as_array() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !arr.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if let Some(ldev) = get_opt_field(linux_obj, "devices") {
        let Some(arr) = ldev.as_array() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !arr.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if let Some(sysctl) = get_opt_field(linux_obj, "sysctl") {
        let Some(obj) = sysctl.as_object() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !obj.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if let Some(prop) = get_opt_field(linux_obj, "rootfsPropagation") {
        if prop.as_str() != Some("rprivate") {
            return Err(INVALID_OCI_SPEC);
        }
    }

    Ok(())
}

fn validate_namespaces(linux_obj: Object<'_>) -> Result<(), &'static str> {
    let Some(ns_arr) = get_opt_field(linux_obj, "namespaces").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if ns_arr.len() != 7 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_ns = ["pid", "network", "ipc", "uts", "mount", "user", "cgroup"];
    let mut ns_seen = [false; 7];
    for ns_item in ns_arr {
        let Some(ns_obj) = ns_item.as_object() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !has_only_keys(ns_obj, &["type", "path"]) {
            return Err(INVALID_OCI_SPEC);
        }
        let Some(typ) = get_opt_field(ns_obj, "type").and_then(|v| v.as_str()) else {
            return Err(INVALID_OCI_SPEC);
        };
        if let Some(path_val) = get_opt_field(ns_obj, "path") {
            if path_val.as_str() != Some("") {
                return Err(INVALID_OCI_SPEC);
            }
        }
        let mut found = false;
        for (i, &t) in exp_ns.iter().enumerate() {
            if typ == t {
                if ns_seen[i] {
                    return Err(INVALID_OCI_SPEC);
                }
                ns_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let Some(uid_arr) = get_opt_field(linux_obj, "uidMappings").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !check_mapping(uid_arr, [(0, 1, 501), (501, 0, 1), (502, 502, 999499)]) {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(gid_arr) = get_opt_field(linux_obj, "gidMappings").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !check_mapping(gid_arr, [(0, 1, 1000), (1000, 0, 1), (1001, 1001, 999000)]) {
        return Err(INVALID_OCI_SPEC);
    }

    Ok(())
}

fn validate_seccomp(
    linux_obj: Object<'_>,
    expected: &OciSpecExpected<'_>,
) -> Result<(), &'static str> {
    let Some(seccomp_val) = get_opt_field(linux_obj, "seccomp") else {
        return Err(INVALID_OCI_SPEC);
    };
    let Some(seccomp_obj) = seccomp_val.as_object() else {
        return Err(INVALID_OCI_SPEC);
    };
    if get_opt_field(seccomp_obj, "defaultAction").and_then(|v| v.as_str())
        != Some("SCMP_ACT_ERRNO")
    {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(errno_ret) = get_opt_field(seccomp_obj, "defaultErrnoRet").and_then(|v| v.as_u64())
    else {
        return Err(INVALID_OCI_SPEC);
    };
    if !(1..=4095).contains(&errno_ret) {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(archs) = get_opt_field(seccomp_obj, "architectures").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if archs.len() != 2
        || archs[0].as_str() != Some("SCMP_ARCH_AARCH64")
        || archs[1].as_str() != Some("SCMP_ARCH_ARM")
    {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(syscalls) = get_opt_field(seccomp_obj, "syscalls").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if syscalls.is_empty() || syscalls.len() > 64 {
        return Err(INVALID_OCI_SPEC);
    }
    for rule in syscalls {
        let Some(rule_obj) = rule.as_object() else {
            return Err(INVALID_OCI_SPEC);
        };
        let Some(names) = get_opt_field(rule_obj, "names").and_then(|v| v.as_array()) else {
            return Err(INVALID_OCI_SPEC);
        };
        if names.is_empty() || names.len() > 512 {
            return Err(INVALID_OCI_SPEC);
        }
        for n in names {
            let Some(n_str) = n.as_str() else {
                return Err(INVALID_OCI_SPEC);
            };
            if n_str.is_empty() || n_str.len() > 64 {
                return Err(INVALID_OCI_SPEC);
            }
        }
        if let Some(args_val) = get_opt_field(rule_obj, "args") {
            let Some(arr) = args_val.as_array() else {
                return Err(INVALID_OCI_SPEC);
            };
            if arr.len() > 16 {
                return Err(INVALID_OCI_SPEC);
            }
        }
    }
    let canonical_seccomp = crate::json::stringify(seccomp_val);
    if canonical_seccomp.len() > 65536 {
        return Err(INVALID_OCI_SPEC);
    }
    if crate::sha256::hex(canonical_seccomp.as_bytes()) != expected.seccomp_digest {
        return Err(INVALID_OCI_SPEC);
    }

    Ok(())
}

fn validate_mounts(
    root_obj: Object<'_>,
    expected: &OciSpecExpected<'_>,
) -> Result<(), &'static str> {
    let Some(mounts_arr) = get_opt_field(root_obj, "mounts").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if mounts_arr.len() != 16 {
        return Err(INVALID_OCI_SPEC);
    }

    let work_src = format!("/var/home/core/sky-stage/run-{}/work", expected.nonce);
    let host_hn = format!(
        "/run/user/501/containers/overlay-containers/{}/userdata/hostname",
        expected.cid
    );
    let host_hosts = format!(
        "/run/user/501/containers/overlay-containers/{}/userdata/hosts",
        expected.cid
    );
    let host_shm = format!(
        "/var/home/core/.local/share/containers/storage/overlay-containers/{}/userdata/shm",
        expected.cid
    );
    let host_passwd = format!(
        "/var/home/core/.local/share/containers/storage/overlay-containers/{}/userdata/passwd",
        expected.cid
    );
    let host_group = format!(
        "/var/home/core/.local/share/containers/storage/overlay-containers/{}/userdata/group",
        expected.cid
    );
    let host_cenv = format!(
        "/run/user/501/containers/overlay-containers/{}/userdata/.containerenv",
        expected.cid
    );

    let bind_six_opts: &[&str] = &["bind", "rprivate", "ro", "nosuid", "noexec", "nodev"];
    let tmp_opts: &[&str] = &["rw", "nosuid", "nodev", "size=16777216", "rprivate"];
    let scratch_opts: &[&str] = &[
        "rw",
        "nosuid",
        "nodev",
        "size=268435456",
        "mode=1777",
        "rprivate",
    ];
    let work_opts: &[&str] = &["ro", "rprivate", "rbind"];
    let proc_opts: &[&str] = &["nosuid", "noexec", "nodev"];
    let dev_opts: &[&str] = &["nosuid", "strictatime", "mode=755", "size=65536k", "ro"];
    let sys_opts: &[&str] = &["nosuid", "noexec", "nodev", "ro"];
    let secrets_opts: &[&str] = &[
        "ro",
        "nosuid",
        "nodev",
        "noexec",
        "size=65536",
        "mode=0555",
        "rprivate",
    ];
    let pts_opts: &[&str] = &[
        "nosuid",
        "noexec",
        "newinstance",
        "ptmxmode=0666",
        "mode=0620",
        "gid=5",
    ];
    let mqueue_opts: &[&str] = &["nosuid", "noexec", "nodev"];
    let cgroup_opts: &[&str] = &["rprivate", "nosuid", "noexec", "nodev", "relatime", "ro"];

    let mount_rules = [
        OciMountRule {
            destination: "/tmp",
            typ: "tmpfs",
            source: "tmpfs",
            req_opts: tmp_opts,
            allowed_opts: tmp_opts,
        },
        OciMountRule {
            destination: "/scratch",
            typ: "tmpfs",
            source: "tmpfs",
            req_opts: scratch_opts,
            allowed_opts: scratch_opts,
        },
        OciMountRule {
            destination: "/work",
            typ: "bind",
            source: &work_src,
            req_opts: work_opts,
            allowed_opts: work_opts,
        },
        OciMountRule {
            destination: "/proc",
            typ: "proc",
            source: "proc",
            req_opts: proc_opts,
            allowed_opts: proc_opts,
        },
        OciMountRule {
            destination: "/dev",
            typ: "tmpfs",
            source: "tmpfs",
            req_opts: dev_opts,
            allowed_opts: dev_opts,
        },
        OciMountRule {
            destination: "/sys",
            typ: "sysfs",
            source: "sysfs",
            req_opts: sys_opts,
            allowed_opts: sys_opts,
        },
        OciMountRule {
            destination: "/run/secrets",
            typ: "tmpfs",
            source: "tmpfs",
            req_opts: secrets_opts,
            allowed_opts: secrets_opts,
        },
        OciMountRule {
            destination: "/dev/pts",
            typ: "devpts",
            source: "devpts",
            req_opts: pts_opts,
            allowed_opts: pts_opts,
        },
        OciMountRule {
            destination: "/dev/mqueue",
            typ: "mqueue",
            source: "mqueue",
            req_opts: mqueue_opts,
            allowed_opts: mqueue_opts,
        },
        OciMountRule {
            destination: "/sys/fs/cgroup",
            typ: "cgroup",
            source: "cgroup",
            req_opts: cgroup_opts,
            allowed_opts: cgroup_opts,
        },
        OciMountRule {
            destination: "/etc/hostname",
            typ: "bind",
            source: &host_hn,
            req_opts: bind_six_opts,
            allowed_opts: bind_six_opts,
        },
        OciMountRule {
            destination: "/etc/hosts",
            typ: "bind",
            source: &host_hosts,
            req_opts: bind_six_opts,
            allowed_opts: bind_six_opts,
        },
        OciMountRule {
            destination: "/dev/shm",
            typ: "bind",
            source: &host_shm,
            req_opts: bind_six_opts,
            allowed_opts: bind_six_opts,
        },
        OciMountRule {
            destination: "/etc/passwd",
            typ: "bind",
            source: &host_passwd,
            req_opts: bind_six_opts,
            allowed_opts: bind_six_opts,
        },
        OciMountRule {
            destination: "/etc/group",
            typ: "bind",
            source: &host_group,
            req_opts: bind_six_opts,
            allowed_opts: bind_six_opts,
        },
        OciMountRule {
            destination: "/run/.containerenv",
            typ: "bind",
            source: &host_cenv,
            req_opts: bind_six_opts,
            allowed_opts: bind_six_opts,
        },
    ];

    let mut seen_dest = [false; 16];
    for m in mounts_arr {
        if !validate_mount(m, &mount_rules, &mut seen_dest) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if !seen_dest.iter().all(|&b| b) {
        return Err(INVALID_OCI_SPEC);
    }

    Ok(())
}

fn validate_paths(linux_obj: Object<'_>) -> Result<(), &'static str> {
    let Some(masked_arr) = get_opt_field(linux_obj, "maskedPaths").and_then(|v| v.as_array())
    else {
        return Err(INVALID_OCI_SPEC);
    };
    if masked_arr.is_empty() || masked_arr.len() > 32 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_masked = [
        "/proc/acpi",
        "/proc/kcore",
        "/proc/keys",
        "/proc/latency_stats",
        "/proc/sched_debug",
        "/proc/scsi",
        "/proc/timer_list",
        "/proc/timer_stats",
        "/sys/devices/virtual/powercap",
        "/sys/firmware",
        "/sys/fs/selinux",
        "/proc/interrupts",
    ];
    let mut masked_seen = [false; 12];
    for item in masked_arr {
        let Some(s) = item.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        let mut found = false;
        for (i, &exp_p) in exp_masked.iter().enumerate() {
            if s == exp_p {
                masked_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if !masked_seen.iter().all(|&b| b) {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(ro_arr) = get_opt_field(linux_obj, "readonlyPaths").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if ro_arr.len() != 6 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_ro = [
        "/proc/asound",
        "/proc/bus",
        "/proc/fs",
        "/proc/irq",
        "/proc/sys",
        "/proc/sysrq-trigger",
    ];
    let mut ro_seen = [false; 6];
    for item in ro_arr {
        let Some(s) = item.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        let mut found = false;
        for (i, &exp_p) in exp_ro.iter().enumerate() {
            if s == exp_p {
                if ro_seen[i] {
                    return Err(INVALID_OCI_SPEC);
                }
                ro_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if !ro_seen.iter().all(|&b| b) {
        return Err(INVALID_OCI_SPEC);
    }

    Ok(())
}
