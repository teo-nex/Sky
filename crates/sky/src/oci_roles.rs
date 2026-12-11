// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const INVALID_ROLE_PLAN: &str = "INVALID_ROLE_PLAN";
pub const ROLE_PLAN_BOUNDS: &str = "ROLE_PLAN_BOUNDS";

pub struct Context<'a> {
    pub podman: &'a str,
    pub machine: &'a str,
    pub connection: &'a str,
    pub image: &'a str,
    pub platform_digest: &'a str,
    pub host_stage: &'a str,
    pub configured_stage: &'a str,
    pub canonical_stage: &'a str,
    pub share_tag: &'a str,
    pub host_uid: u32,
    pub host_gid: u32,
    pub guest_uid: u32,
    pub guest_gid: u32,
    pub container_gid: u32,
    pub nonce: &'a str,
    pub contract_digest: &'a str,
    pub revision: &'a str,
    pub check_id: &'a str,
    pub timeout_seconds: u64,
}

#[derive(Clone, Copy)]
pub enum Role<'a> {
    MachineState,
    RootlessInfo,
    ImageExists,
    ImageInspect,
    ListContainers,
    Create { argv: &'a [&'a str] },
    Init { cid: &'a str },
    Inspect { cid: &'a str },
    StartAttach { cid: &'a str },
    Remove { cid: &'a str },
    Exists { cid: &'a str },
}

pub struct Plan {
    argv: Vec<String>,
    timeout_seconds: u64,
    role: &'static str,
}

impl Plan {
    pub fn argv(&self) -> &[String] {
        &self.argv
    }

    pub fn timeout_seconds(&self) -> u64 {
        self.timeout_seconds
    }

    pub fn role(&self) -> &'static str {
        self.role
    }

    pub fn execution_authority(&self) -> bool {
        false
    }
}

const GATE_SCRIPT: &str = "set -eu\nIFS= read -r SKY_GATE_TOKEN\ntest \"$SKY_GATE_TOKEN\" = \"$1\" || exit 125\nshift\nexec \"$@\"\n";

fn is_lowercase_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_cid(cid: &str) -> Result<(), &'static str> {
    if cid.len() != 64 || !is_lowercase_hex(cid) {
        return Err(INVALID_ROLE_PLAN);
    }
    Ok(())
}

fn validate_context_bounds(context: &Context<'_>) -> Result<(), &'static str> {
    if context.podman.len() > 4096
        || context.host_stage.len() > 4096
        || context.image.len() > 128
        || context.configured_stage.len() > 128
        || context.canonical_stage.len() > 128
        || context.machine.len() > 64
        || context.connection.len() > 64
        || context.platform_digest.len() > 80
        || context.share_tag.len() > 64
        || context.nonce.len() > 64
        || context.contract_digest.len() > 80
        || context.revision.len() > 80
        || context.check_id.len() > 64
    {
        return Err(ROLE_PLAN_BOUNDS);
    }

    let mut total: usize = 0;
    let fields = [
        context.podman,
        context.host_stage,
        context.image,
        context.configured_stage,
        context.canonical_stage,
        context.machine,
        context.connection,
        context.platform_digest,
        context.share_tag,
        context.nonce,
        context.contract_digest,
        context.revision,
        context.check_id,
    ];

    for f in fields {
        total = total.checked_add(f.len()).ok_or(ROLE_PLAN_BOUNDS)?;
    }

    if total > 16384 {
        return Err(ROLE_PLAN_BOUNDS);
    }

    Ok(())
}

fn validate_role_bounds(role: &Role<'_>) -> Result<(), &'static str> {
    if let Role::Create { argv } = role {
        if argv.is_empty() {
            return Err(INVALID_ROLE_PLAN);
        }
        if argv.len() > 32 {
            return Err(ROLE_PLAN_BOUNDS);
        }

        let mut total: usize = 0;
        for arg in argv.iter() {
            if arg.is_empty() {
                return Err(INVALID_ROLE_PLAN);
            }
            if arg.len() > 1024 {
                return Err(ROLE_PLAN_BOUNDS);
            }
            total = total.checked_add(arg.len()).ok_or(ROLE_PLAN_BOUNDS)?;
        }

        if total > 8192 {
            return Err(ROLE_PLAN_BOUNDS);
        }
    }
    Ok(())
}

fn is_unicode_control(c: char) -> bool {
    let cp = c as u32;
    (cp <= 0x1F) || (0x7F..=0x9F).contains(&cp)
}

fn validate_host_stage(path: &str) -> Result<(), &'static str> {
    if !path.starts_with('/') {
        return Err(INVALID_ROLE_PLAN);
    }
    if path == "/" {
        return Err(INVALID_ROLE_PLAN);
    }
    if path.contains('\\') || path.contains('*') || path.contains('?') {
        return Err(INVALID_ROLE_PLAN);
    }
    for c in path.chars() {
        if c == '\0' || is_unicode_control(c) {
            return Err(INVALID_ROLE_PLAN);
        }
    }

    let raw = &path[1..];
    if raw.ends_with('/') {
        return Err(INVALID_ROLE_PLAN);
    }

    for comp in raw.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(INVALID_ROLE_PLAN);
        }
    }

    Ok(())
}

fn validate_context_content(context: &Context<'_>) -> Result<(), &'static str> {
    if context.host_uid == 0
        || context.host_gid == 0
        || context.guest_uid == 0
        || context.guest_gid == 0
        || context.container_gid == 0
    {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.guest_uid != context.host_uid || context.container_gid != context.host_uid {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.timeout_seconds < 1 || context.timeout_seconds > 60 {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.nonce.len() != 32 || !is_lowercase_hex(context.nonce) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.contract_digest.len() != 64 || !is_lowercase_hex(context.contract_digest) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.revision.len() != 64 || !is_lowercase_hex(context.revision) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.share_tag.len() != 36 || !is_lowercase_hex(context.share_tag) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.check_id.is_empty() || context.check_id.len() > 64 {
        return Err(INVALID_ROLE_PLAN);
    }
    if !context
        .check_id
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.machine != "sky-m3b" || context.connection != "sky-m3b" {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.podman != "/opt/homebrew/bin/podman" {
        return Err(INVALID_ROLE_PLAN);
    }

    let image_digest =
        if let Some(digest) = context.image.strip_prefix("docker.io/library/rust@sha256:") {
            digest
        } else if let Some(digest) = context
            .image
            .strip_prefix("docker.io/library/python@sha256:")
        {
            digest
        } else if let Some(digest) = context.image.strip_prefix("docker.io/library/node@sha256:") {
            digest
        } else {
            return Err(INVALID_ROLE_PLAN);
        };
    if image_digest.len() != 64 || !is_lowercase_hex(image_digest) {
        return Err(INVALID_ROLE_PLAN);
    }

    let platform_prefix = "sha256:";
    if !context.platform_digest.starts_with(platform_prefix) {
        return Err(INVALID_ROLE_PLAN);
    }
    let platform_hash = &context.platform_digest[platform_prefix.len()..];
    if platform_hash.len() != 64 || !is_lowercase_hex(platform_hash) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.configured_stage != "/home/core/sky-stage" {
        return Err(INVALID_ROLE_PLAN);
    }
    if context.canonical_stage != "/var/home/core/sky-stage" {
        return Err(INVALID_ROLE_PLAN);
    }

    validate_host_stage(context.host_stage)?;

    Ok(())
}

fn map_and_validate_executable<'a>(exe: &'a str) -> Result<&'a str, &'static str> {
    if exe == "cargo" {
        return Ok("/usr/local/cargo/bin/cargo");
    }
    if exe == "/usr/local/cargo/bin/cargo" || exe == "/usr/local/cargo/bin/rustc" {
        return Ok(exe);
    }
    if exe == "python3" || exe == "/usr/bin/python3" || exe == "/usr/local/bin/python3" {
        return Ok("/usr/local/bin/python3");
    }
    if exe == "node" || exe == "/usr/bin/node" || exe == "/usr/local/bin/node" {
        return Ok("/usr/local/bin/node");
    }

    if !exe.is_ascii() {
        return Err(INVALID_ROLE_PLAN);
    }
    if exe.contains('\\') || exe.contains('*') || exe.contains('?') {
        return Err(INVALID_ROLE_PLAN);
    }
    if exe
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b == 0 || b <= 0x1F || b == 0x7F)
    {
        return Err(INVALID_ROLE_PLAN);
    }

    let subpath = if let Some(s) = exe.strip_prefix("/scratch/") {
        s
    } else if let Some(s) = exe.strip_prefix("/work/") {
        s
    } else {
        return Err(INVALID_ROLE_PLAN);
    };

    if subpath.is_empty() || subpath.ends_with('/') {
        return Err(INVALID_ROLE_PLAN);
    }

    for comp in subpath.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(INVALID_ROLE_PLAN);
        }
    }

    Ok(exe)
}

fn validate_create_args(argv: &[&str]) -> Result<&'static str, &'static str> {
    for arg in argv {
        for c in arg.chars() {
            if c == '\0' || is_unicode_control(c) {
                return Err(INVALID_ROLE_PLAN);
            }
        }
    }
    Ok("")
}

pub fn plan(context: &Context<'_>, role: Role<'_>) -> Result<Plan, &'static str> {
    validate_context_bounds(context)?;
    validate_role_bounds(&role)?;

    validate_context_content(context)?;

    match role {
        Role::MachineState => {
            let argv = vec![
                context.podman.to_string(),
                "machine".to_string(),
                "inspect".to_string(),
                "sky-m3b".to_string(),
                "--format".to_string(),
                "{{.State}}".to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "machine-state",
            })
        }
        Role::RootlessInfo => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "info".to_string(),
                "--format".to_string(),
                "{{.Host.Security.Rootless}}".to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "rootless-info",
            })
        }
        Role::ImageExists => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "image".to_string(),
                "exists".to_string(),
                context.image.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "image-exists",
            })
        }
        Role::ImageInspect => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "image".to_string(),
                "inspect".to_string(),
                context.image.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "image-inspect",
            })
        }
        Role::ListContainers => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "ps".to_string(),
                "-a".to_string(),
                "--no-trunc".to_string(),
                "--format".to_string(),
                "{{.ID}}".to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "list-containers",
            })
        }
        Role::Init { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "init".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "init",
            })
        }
        Role::Inspect { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "container".to_string(),
                "inspect".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "inspect",
            })
        }
        Role::StartAttach { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "start".to_string(),
                "--attach".to_string(),
                "--interactive".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "start-attach",
            })
        }
        Role::Remove { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "rm".to_string(),
                "--force".to_string(),
                "--time=1".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "remove",
            })
        }
        Role::Exists { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "container".to_string(),
                "exists".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "exists",
            })
        }
        Role::Create { argv: client_argv } => {
            validate_create_args(client_argv)?;
            let first_exe = map_and_validate_executable(client_argv[0])?;
            match first_exe {
                "/usr/local/bin/python3" => {
                    if !context
                        .image
                        .starts_with("docker.io/library/python@sha256:")
                    {
                        return Err(INVALID_ROLE_PLAN);
                    }
                }
                "/usr/local/bin/node" => {
                    if !context.image.starts_with("docker.io/library/node@sha256:") {
                        return Err(INVALID_ROLE_PLAN);
                    }
                }
                "/usr/local/cargo/bin/cargo" | "/usr/local/cargo/bin/rustc" => {
                    if !context.image.starts_with("docker.io/library/rust@sha256:") {
                        return Err(INVALID_ROLE_PLAN);
                    }
                }
                _ => {}
            }

            let mut argv = Vec::new();
            argv.push(context.podman.to_string());
            argv.push("--remote".to_string());
            argv.push("--connection".to_string());
            argv.push("sky-m3b".to_string());
            argv.push("create".to_string());

            argv.push(format!("--name=sky-m3b-native-{}", context.nonce));
            argv.push("--label=sky.m3b.owner=sky-native-v1".to_string());
            argv.push(format!("--label=sky.m3b.nonce={}", context.nonce));
            argv.push(format!(
                "--label=sky.m3b.contract={}",
                context.contract_digest
            ));
            argv.push(format!("--label=sky.m3b.revision={}", context.revision));
            argv.push(format!("--label=sky.m3b.check={}", context.check_id));

            argv.push("--pull=never".to_string());
            argv.push("--network=none".to_string());
            argv.push("--read-only".to_string());
            argv.push("--read-only-tmpfs=false".to_string());
            argv.push("--cap-drop=all".to_string());
            argv.push("--security-opt=no-new-privileges".to_string());
            argv.push("--userns=keep-id".to_string());
            argv.push(format!(
                "--user={}:{}",
                context.guest_uid, context.container_gid
            ));
            argv.push("--pid=private".to_string());
            argv.push("--ipc=private".to_string());
            argv.push("--uts=private".to_string());
            argv.push("--cgroupns=private".to_string());
            argv.push("--pids-limit=128".to_string());
            argv.push("--memory=536870912".to_string());
            argv.push("--memory-swap=536870912".to_string());
            argv.push("--cpu-period=100000".to_string());
            argv.push("--cpu-quota=100000".to_string());

            argv.push("--tmpfs=/tmp:rw,nosuid,nodev,size=16777216,notmpcopyup".to_string());
            argv.push(
                "--tmpfs=/scratch:rw,nosuid,nodev,size=268435456,mode=1777,notmpcopyup".to_string(),
            );
            argv.push(
                "--tmpfs=/run/secrets:ro,nosuid,nodev,noexec,size=65536,mode=0555,notmpcopyup"
                    .to_string(),
            );

            argv.push(format!(
                "--mount=type=bind,src={}/run-{}/work,dst=/work,ro=true",
                context.canonical_stage, context.nonce
            ));

            argv.push("--unsetenv-all".to_string());
            argv.push("--http-proxy=false".to_string());
            argv.push("--image-volume=ignore".to_string());
            argv.push("--log-driver=none".to_string());
            argv.push("--restart=no".to_string());
            argv.push("--systemd=false".to_string());
            argv.push("--no-healthcheck".to_string());
            argv.push("--workdir=/work".to_string());
            argv.push("--interactive".to_string());
            argv.push(format!("--timeout={}", context.timeout_seconds));

            argv.push("--env=HOME=/scratch/home".to_string());
            argv.push("--env=CARGO_HOME=/scratch/cargo".to_string());
            argv.push("--env=CARGO_TARGET_DIR=/scratch/target".to_string());
            argv.push("--env=CARGO_NET_OFFLINE=true".to_string());
            argv.push("--env=RUSTUP_HOME=/usr/local/rustup".to_string());
            argv.push("--env=PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin".to_string());
            argv.push("--env=TMPDIR=/tmp".to_string());
            argv.push("--env=LANG=C.UTF-8".to_string());

            argv.push("--entrypoint=/bin/sh".to_string());
            argv.push(context.image.to_string());
            argv.push("-c".to_string());
            argv.push(GATE_SCRIPT.to_string());
            argv.push("--".to_string());
            argv.push(context.nonce.to_string());
            argv.push(first_exe.to_string());

            for arg in &client_argv[1..] {
                argv.push((*arg).to_string());
            }

            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "create",
            })
        }
    }
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

fn validate_context_content_with_budget(context: &Context<'_>) -> Result<(), &'static str> {
    if context.host_uid == 0
        || context.host_gid == 0
        || context.guest_uid == 0
        || context.guest_gid == 0
        || context.container_gid == 0
    {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.guest_uid != context.host_uid || context.container_gid != context.host_uid {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.timeout_seconds < 1 || context.timeout_seconds > 3600 {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.nonce.len() != 32 || !is_lowercase_hex(context.nonce) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.contract_digest.len() != 64 || !is_lowercase_hex(context.contract_digest) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.revision.len() != 64 || !is_lowercase_hex(context.revision) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.share_tag.len() != 36 || !is_lowercase_hex(context.share_tag) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.check_id.is_empty() || context.check_id.len() > 64 {
        return Err(INVALID_ROLE_PLAN);
    }
    if !context
        .check_id
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.machine != "sky-m3b" || context.connection != "sky-m3b" {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.podman != "/opt/homebrew/bin/podman" {
        return Err(INVALID_ROLE_PLAN);
    }

    let image_digest =
        if let Some(digest) = context.image.strip_prefix("docker.io/library/rust@sha256:") {
            digest
        } else if let Some(digest) = context
            .image
            .strip_prefix("docker.io/library/python@sha256:")
        {
            digest
        } else if let Some(digest) = context.image.strip_prefix("docker.io/library/node@sha256:") {
            digest
        } else {
            return Err(INVALID_ROLE_PLAN);
        };
    if image_digest.len() != 64 || !is_lowercase_hex(image_digest) {
        return Err(INVALID_ROLE_PLAN);
    }

    let platform_prefix = "sha256:";
    if !context.platform_digest.starts_with(platform_prefix) {
        return Err(INVALID_ROLE_PLAN);
    }
    let platform_hash = &context.platform_digest[platform_prefix.len()..];
    if platform_hash.len() != 64 || !is_lowercase_hex(platform_hash) {
        return Err(INVALID_ROLE_PLAN);
    }

    if context.configured_stage != "/home/core/sky-stage" {
        return Err(INVALID_ROLE_PLAN);
    }
    if context.canonical_stage != "/var/home/core/sky-stage" {
        return Err(INVALID_ROLE_PLAN);
    }

    validate_host_stage(context.host_stage)?;

    Ok(())
}

pub fn plan_with_budget(context: &Context<'_>, role: Role<'_>) -> Result<Plan, &'static str> {
    validate_context_bounds(context)?;
    validate_role_bounds(&role)?;

    validate_context_content_with_budget(context)?;

    match role {
        Role::MachineState => {
            let argv = vec![
                context.podman.to_string(),
                "machine".to_string(),
                "inspect".to_string(),
                "sky-m3b".to_string(),
                "--format".to_string(),
                "{{.State}}".to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "machine-state",
            })
        }
        Role::RootlessInfo => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "info".to_string(),
                "--format".to_string(),
                "{{.Host.Security.Rootless}}".to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "rootless-info",
            })
        }
        Role::ImageExists => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "image".to_string(),
                "exists".to_string(),
                context.image.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "image-exists",
            })
        }
        Role::ImageInspect => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "image".to_string(),
                "inspect".to_string(),
                context.image.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "image-inspect",
            })
        }
        Role::ListContainers => {
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "ps".to_string(),
                "-a".to_string(),
                "--no-trunc".to_string(),
                "--format".to_string(),
                "{{.ID}}".to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "list-containers",
            })
        }
        Role::Init { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "init".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "init",
            })
        }
        Role::Inspect { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "container".to_string(),
                "inspect".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "inspect",
            })
        }
        Role::StartAttach { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "start".to_string(),
                "--attach".to_string(),
                "--interactive".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "start-attach",
            })
        }
        Role::Remove { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "rm".to_string(),
                "--force".to_string(),
                "--time=1".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "remove",
            })
        }
        Role::Exists { cid } => {
            validate_cid(cid)?;
            let argv = vec![
                context.podman.to_string(),
                "--remote".to_string(),
                "--connection".to_string(),
                "sky-m3b".to_string(),
                "container".to_string(),
                "exists".to_string(),
                cid.to_string(),
            ];
            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "exists",
            })
        }
        Role::Create { argv: client_argv } => {
            validate_create_args(client_argv)?;
            let first_exe = map_and_validate_executable(client_argv[0])?;
            match first_exe {
                "/usr/local/bin/python3" => {
                    if !context
                        .image
                        .starts_with("docker.io/library/python@sha256:")
                    {
                        return Err(INVALID_ROLE_PLAN);
                    }
                }
                "/usr/local/bin/node" => {
                    if !context.image.starts_with("docker.io/library/node@sha256:") {
                        return Err(INVALID_ROLE_PLAN);
                    }
                }
                "/usr/local/cargo/bin/cargo" | "/usr/local/cargo/bin/rustc" => {
                    if !context.image.starts_with("docker.io/library/rust@sha256:") {
                        return Err(INVALID_ROLE_PLAN);
                    }
                }
                _ => {}
            }

            let mut argv = Vec::new();
            argv.push(context.podman.to_string());
            argv.push("--remote".to_string());
            argv.push("--connection".to_string());
            argv.push("sky-m3b".to_string());
            argv.push("create".to_string());

            argv.push(format!("--name=sky-m3b-native-{}", context.nonce));
            argv.push("--label=sky.m3b.owner=sky-native-v1".to_string());
            argv.push(format!("--label=sky.m3b.nonce={}", context.nonce));
            argv.push(format!(
                "--label=sky.m3b.contract={}",
                context.contract_digest
            ));
            argv.push(format!("--label=sky.m3b.revision={}", context.revision));
            argv.push(format!("--label=sky.m3b.check={}", context.check_id));

            argv.push("--pull=never".to_string());
            argv.push("--network=none".to_string());
            argv.push("--read-only".to_string());
            argv.push("--read-only-tmpfs=false".to_string());
            argv.push("--cap-drop=all".to_string());
            argv.push("--security-opt=no-new-privileges".to_string());
            argv.push("--userns=keep-id".to_string());
            argv.push(format!(
                "--user={}:{}",
                context.guest_uid, context.container_gid
            ));
            argv.push("--pid=private".to_string());
            argv.push("--ipc=private".to_string());
            argv.push("--uts=private".to_string());
            argv.push("--cgroupns=private".to_string());
            argv.push("--pids-limit=128".to_string());
            argv.push("--memory=536870912".to_string());
            argv.push("--memory-swap=536870912".to_string());
            argv.push("--cpu-period=100000".to_string());
            argv.push("--cpu-quota=100000".to_string());

            argv.push("--tmpfs=/tmp:rw,nosuid,nodev,size=16777216,notmpcopyup".to_string());
            argv.push(
                "--tmpfs=/scratch:rw,nosuid,nodev,size=268435456,mode=1777,notmpcopyup".to_string(),
            );
            argv.push(
                "--tmpfs=/run/secrets:ro,nosuid,nodev,noexec,size=65536,mode=0555,notmpcopyup"
                    .to_string(),
            );

            argv.push(format!(
                "--mount=type=bind,src={}/run-{}/work,dst=/work,ro=true",
                context.canonical_stage, context.nonce
            ));

            argv.push("--unsetenv-all".to_string());
            argv.push("--http-proxy=false".to_string());
            argv.push("--image-volume=ignore".to_string());
            argv.push("--log-driver=none".to_string());
            argv.push("--restart=no".to_string());
            argv.push("--systemd=false".to_string());
            argv.push("--no-healthcheck".to_string());
            argv.push("--workdir=/work".to_string());
            argv.push("--interactive".to_string());
            argv.push(format!("--timeout={}", context.timeout_seconds));

            argv.push("--env=HOME=/scratch/home".to_string());
            argv.push("--env=CARGO_HOME=/scratch/cargo".to_string());
            argv.push("--env=CARGO_TARGET_DIR=/scratch/target".to_string());
            argv.push("--env=CARGO_NET_OFFLINE=true".to_string());
            argv.push("--env=RUSTUP_HOME=/usr/local/rustup".to_string());
            argv.push("--env=PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin".to_string());
            argv.push("--env=TMPDIR=/tmp".to_string());
            argv.push("--env=LANG=C.UTF-8".to_string());

            argv.push("--entrypoint=/bin/sh".to_string());
            argv.push(context.image.to_string());
            argv.push("-c".to_string());
            argv.push(GATE_SCRIPT.to_string());
            argv.push("--".to_string());
            argv.push(context.nonce.to_string());
            argv.push(first_exe.to_string());

            for arg in &client_argv[1..] {
                argv.push((*arg).to_string());
            }

            Ok(Plan {
                argv,
                timeout_seconds: context.timeout_seconds,
                role: "create",
            })
        }
    }
}
