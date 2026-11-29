// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::exit;

use sky::contract::{
    parse_contract, parse_operator, read_control_file, validate_filesystem, validate_operator_caps,
};
use sky::envelope;
use sky::json::{parse as parse_json, stringify, JsonValue};
use sky::sealed::{
    parse_draft, parse_policy, validate_draft_authority, validate_draft_filesystem,
};
use sky::session::Session;

const VERSION_LINE: &str = concat!("Sky by NEXCORE · Created by Teo ", env!("CARGO_PKG_VERSION"));
const MAX_LINE_BYTES: usize = 256_000;

fn print_usage_and_exit(msg: &str) -> ! {
    let escaped = JsonValue::String(msg.to_string()).to_string();
    println!("{{\"ok\":false,\"code\":\"USAGE\",\"message\":{}}}", escaped);
    exit(2);
}

fn print_invalid_and_exit(msg: &str) -> ! {
    let escaped = JsonValue::String(msg.to_string()).to_string();
    println!("{{\"ok\":false,\"code\":\"INVALID_CONTRACT\",\"message\":{}}}", escaped);
    exit(2);
}

enum ReadOutcome {
    Line(String),
    Malformed,
    Oversized,
    Eof,
}

fn read_line_bounded<R: BufRead>(reader: &mut R) -> io::Result<ReadOutcome> {
    let mut buf = Vec::new();
    let mut oversized = false;

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if oversized {
                return Ok(ReadOutcome::Oversized);
            }
            if buf.is_empty() {
                return Ok(ReadOutcome::Eof);
            }
            break;
        }

        if let Some(nl_idx) = available.iter().position(|&b| b == b'\n') {
            let take = nl_idx + 1;
            if oversized {
                reader.consume(take);
                return Ok(ReadOutcome::Oversized);
            }
            if buf.len() + nl_idx > MAX_LINE_BYTES {
                reader.consume(take);
                return Ok(ReadOutcome::Oversized);
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            break;
        } else {
            let chunk_len = available.len();
            if oversized {
                reader.consume(chunk_len);
            } else if buf.len() + chunk_len > MAX_LINE_BYTES {
                oversized = true;
                reader.consume(chunk_len);
            } else {
                buf.extend_from_slice(available);
                reader.consume(chunk_len);
            }
        }
    }

    if buf.ends_with(b"\n") {
        let mut trim_len = 1;
        if buf.len() >= 2 && buf[buf.len() - 2] == b'\r' {
            trim_len = 2;
        }
        if buf.len() > MAX_LINE_BYTES + trim_len {
            return Ok(ReadOutcome::Oversized);
        }
        buf.truncate(buf.len() - trim_len);
    } else if buf.len() > MAX_LINE_BYTES {
        return Ok(ReadOutcome::Oversized);
    }

    match String::from_utf8(buf) {
        Ok(s) => Ok(ReadOutcome::Line(s)),
        Err(_) => Ok(ReadOutcome::Malformed),
    }
}

fn run_tools_cli(
    contract_path: PathBuf,
    project_dir: PathBuf,
    operator_path: PathBuf,
    state_dir: PathBuf,
) {
    let sealed_raw = match read_control_file(&contract_path) {
        Ok(s) => s,
        Err(e) => print_invalid_and_exit(&e),
    };
    let policy_raw = match read_control_file(&operator_path) {
        Ok(s) => s,
        Err(e) => print_invalid_and_exit(&e),
    };
    let policy = match parse_policy(&policy_raw) {
        Ok(p) => p,
        Err(e) => print_invalid_and_exit(&e),
    };

    let mut session = match Session::open(&project_dir, &sealed_raw, &policy, &state_dir) {
        Ok(s) => s,
        Err(e) => print_invalid_and_exit(&e),
    };

    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut writer = stdout.lock();

    while !session.is_terminal() {
        let outcome = match read_line_bounded(&mut reader) {
            Ok(o) => o,
            Err(_) => exit(1),
        };

        let response = match outcome {
            ReadOutcome::Eof => break,
            ReadOutcome::Line(line) => session.dispatch(&line),
            ReadOutcome::Malformed => session.dispatch("\0"),
            ReadOutcome::Oversized => {
                session.dispatch(&format!("{{\"oversized\": \"{}\"}}", "x".repeat(300_000)))
            }
        };

        let resp_str = stringify(&response);
        if writeln!(writer, "{}", resp_str).is_err() || writer.flush().is_err() {
            exit(1);
        }
    }

    exit(0);
}

fn parse_subcommand_args(args: &[String]) -> (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) {
    let mut contract_opt: Option<PathBuf> = None;
    let mut project_opt: Option<PathBuf> = None;
    let mut operator_opt: Option<PathBuf> = None;
    let mut state_opt: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--contract" {
            if contract_opt.is_some() {
                print_usage_and_exit("duplicate --contract option");
            }
            i += 1;
            if i >= args.len() || args[i].is_empty() {
                print_usage_and_exit("missing argument for --contract");
            }
            contract_opt = Some(PathBuf::from(&args[i]));
        } else if let Some(val) = arg.strip_prefix("--contract=") {
            if contract_opt.is_some() {
                print_usage_and_exit("duplicate --contract option");
            }
            if val.is_empty() {
                print_usage_and_exit("empty value for --contract");
            }
            contract_opt = Some(PathBuf::from(val));
        } else if arg == "--project" {
            if project_opt.is_some() {
                print_usage_and_exit("duplicate --project option");
            }
            i += 1;
            if i >= args.len() || args[i].is_empty() {
                print_usage_and_exit("missing argument for --project");
            }
            project_opt = Some(PathBuf::from(&args[i]));
        } else if let Some(val) = arg.strip_prefix("--project=") {
            if project_opt.is_some() {
                print_usage_and_exit("duplicate --project option");
            }
            if val.is_empty() {
                print_usage_and_exit("empty value for --project");
            }
            project_opt = Some(PathBuf::from(val));
        } else if arg == "--operator" {
            if operator_opt.is_some() {
                print_usage_and_exit("duplicate --operator option");
            }
            i += 1;
            if i >= args.len() || args[i].is_empty() {
                print_usage_and_exit("missing argument for --operator");
            }
            operator_opt = Some(PathBuf::from(&args[i]));
        } else if let Some(val) = arg.strip_prefix("--operator=") {
            if operator_opt.is_some() {
                print_usage_and_exit("duplicate --operator option");
            }
            if val.is_empty() {
                print_usage_and_exit("empty value for --operator");
            }
            operator_opt = Some(PathBuf::from(val));
        } else if arg == "--state" {
            if state_opt.is_some() {
                print_usage_and_exit("duplicate --state option");
            }
            i += 1;
            if i >= args.len() || args[i].is_empty() {
                print_usage_and_exit("missing argument for --state");
            }
            state_opt = Some(PathBuf::from(&args[i]));
        } else if let Some(val) = arg.strip_prefix("--state=") {
            if state_opt.is_some() {
                print_usage_and_exit("duplicate --state option");
            }
            if val.is_empty() {
                print_usage_and_exit("empty value for --state");
            }
            state_opt = Some(PathBuf::from(val));
        } else {
            print_usage_and_exit(&format!("unknown or unexpected option '{}'", arg));
        }
        i += 1;
    }

    (contract_opt, project_opt, operator_opt, state_opt)
}

fn check_model_route(path: &std::path::Path) -> i32 {
    use sky::model_client::{check_route, Config, ERR_INVALID_CONFIG};

    let result = read_control_file(path)
        .map_err(|_| ERR_INVALID_CONFIG.to_string())
        .and_then(|text| Config::parse(&text))
        .and_then(check_route);
    match result {
        Ok(()) => {
            println!(r#"{{"ok":true}}"#);
            0
        }
        Err(code) => {
            println!(r#"{{"ok":false,"code":{}}}"#, JsonValue::String(code));
            1
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    #[cfg(target_os = "macos")]
    if args.len() == 2 && args[0] == "--check-macos-sandbox" {
        if !sky::command::uses_macos_sandbox() {
            eprintln!("Native macOS sandbox was not selected.");
            std::process::exit(1);
        }
        match sky::command::probe_macos_sandbox(&PathBuf::from(&args[1])) {
            Ok(()) => println!("sky::macos-seatbelt::v1"),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.len() == 1 && args[0] == "--supports-parent-feedback" {
        #[cfg(feature = "study-parent-feedback")]
        println!("sky::parent-feedback::v1");
        #[cfg(not(feature = "study-parent-feedback"))]
        println!("unsupported");
        return;
    }
    if args.len() == 1 && args[0] == "--build-profile" {
        #[cfg(feature = "study-public-inputs")]
        println!("sky::public-input-profile::research::v1");
        #[cfg(not(feature = "study-public-inputs"))]
        println!("sky::public-input-profile::beta::v1");
        return;
    }
    if args.first().is_some_and(|arg| arg == "watch") {
        exit(sky::native_cli::dispatch_watch(&args[1..]));
    }
    if args.first().is_some_and(|arg| arg == "mcp") {
        exit(sky::native_cli::dispatch_mcp(&args[1..]));
    }
    if args.len() == 2 && args[0] == "doctor" && args[1] == "--native" {
        exit(sky::native_cli::run_native_doctor());
    }
    if args.first().is_some_and(|arg| arg == "--check-model-route") {
        if args.len() != 2 {
            print_usage_and_exit("expected --check-model-route CONFIG");
        }
        exit(check_model_route(std::path::Path::new(&args[1])));
    }
    if args.len() == 1 && args[0] == "capabilities" {
        #[cfg(target_os = "windows")]
        println!("{{\"os\":\"windows\",\"arch\":\"{}\",\"native_agent_process\":true,\"native_agent_execution\":false,\"execution_backend\":\"linux-oci-via-installed-helper\",\"untrusted_host_execution\":false,\"native_rooted_files\":true,\"native_contract_seal\":true,\"workspace_mutation\":\"exclusive-in-place\",\"crash_atomic_replace\":false,\"source_apply\":false,\"platform_build\":\"{}\"}}", std::env::consts::ARCH, env!("CARGO_PKG_VERSION"));
        #[cfg(not(target_os = "windows"))]
        println!("{{\"os\":\"{}\",\"arch\":\"{}\",\"native_agent_execution\":{},\"platform_build\":\"{}\"}}", std::env::consts::OS, std::env::consts::ARCH, cfg!(target_os = "macos"), env!("CARGO_PKG_VERSION"));
        return;
    }
    #[cfg(not(target_os = "macos"))]
    if matches!(args.first().map(String::as_str), Some("plan" | "runtime" | "computer-host")) ||
        (!cfg!(any(target_os = "windows", target_os = "linux")) && matches!(args.first().map(String::as_str),Some("contract"|"model"|"tools"))) {
        println!("{{\"ok\":false,\"code\":\"UNSUPPORTED_PLATFORM\",\"execution_authority\":false}}");
        exit(2);
    }
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h" || args[0] == "help") {
        println!("{}", VERSION_LINE);
        println!();
        println!("Pre-release");
        println!();
        println!("Usage:");
        println!("  sky --help");
        println!("  sky --version");
        println!("  sky --build-profile");
        println!("  sky capabilities");
        #[cfg(not(target_os = "macos"))]
        println!("Use sky capabilities for platform and protected execution backend limits.");
        println!("  sky contract <seal|draft-validate|validate> --contract PATH --project PATH --operator PATH");
        println!("  sky model --contract PATH --project PATH --operator PATH --state PATH --config PATH --request PATH [--native-profile PATH --deliver-native]");
        println!("  sky tools --contract PATH --project PATH --operator PATH --state PATH");
        println!("  sky ui-host             (operator JSON config on stdin)");
        println!("  sky computer-host       (macOS AX; operator JSON config on stdin)");
        println!("  sky runtime init --home ABS --stage ABS --journal ABS --language python|node|rust --output ABS [--allow-download]");
        println!("  sky plan ... (operator-owned plan)");
        println!();
        println!("Callers seal task contracts and operator permissions.");
        println!("Gateway credential is read from a protected env var configured in client JSON.");
        println!("Normal model mode edits a prepared workspace.");
        println!("Native delivery requires separately configured admitted runtime.");
        println!();
        println!("See docs/QUICKSTART.md and docs/RELEASE-CHECKLIST.md");
        std::process::exit(0);
    }
    if args.first().map(|s| s.as_str()) == Some("ui-host") {
        exit(sky::ui_host_cli::run(&args));
    }
    if args.first().map(|s| s.as_str()) == Some("computer-host") {
        exit(sky::native_computer_cli::run(&args));
    }
    if args.first().map(|s| s.as_str()) == Some("plan") {
        exit(sky::plan_cli::run(&args));
    }
    if args.first().map(|s| s.as_str()) == Some("runtime") {
        exit(sky::runtime_setup::run(&args));
    }
    // BEGIN SKY MODEL BRANCH
    if args.first().map(|s| s.as_str()) == Some("model") {
        exit(model_cli_run_delivery_backend(&args));
    }
    // END SKY MODEL BRANCH

    if args.is_empty() {
        print_usage_and_exit("no arguments provided");
    }

    if args.len() == 1 && (args[0] == "--version" || args[0] == "-V") {
        println!("{}", VERSION_LINE);
        exit(0);
    }

    if args[0] == "tools" {
        let (contract_opt, project_opt, operator_opt, state_opt) = parse_subcommand_args(&args[1..]);
        let contract_path = match contract_opt {
            Some(p) => p,
            None => print_usage_and_exit("missing required --contract option"),
        };
        let project_dir = match project_opt {
            Some(p) => p,
            None => print_usage_and_exit("missing required --project option"),
        };
        let operator_path = match operator_opt {
            Some(p) => p,
            None => print_usage_and_exit("missing required --operator option"),
        };
        let state_dir = match state_opt {
            Some(p) => p,
            None => print_usage_and_exit("missing required --state option"),
        };

        run_tools_cli(contract_path, project_dir, operator_path, state_dir);
    }

    if args[0] != "contract" {
        print_usage_and_exit(&format!("unknown command '{}'", args[0]));
    }

    if args.len() < 2 || (args[1] != "validate" && args[1] != "draft-validate" && args[1] != "seal") {
        print_usage_and_exit("expected 'contract validate'");
    }

    let subcmd = args[1].as_str();

    let (contract_opt, project_opt, operator_opt, state_opt) = parse_subcommand_args(&args[2..]);
    if state_opt.is_some() {
        print_usage_and_exit("unexpected option '--state'");
    }

    let contract_path = match contract_opt {
        Some(p) => p,
        None => print_usage_and_exit("missing required --contract option"),
    };
    let project_dir = match project_opt {
        Some(p) => p,
        None => print_usage_and_exit("missing required --project option"),
    };
    let operator_path = match operator_opt {
        Some(p) => p,
        None => print_usage_and_exit("missing required --operator option"),
    };

    if subcmd == "seal" {
        let draft_raw = match read_control_file(&contract_path) {
            Ok(s) => s,
            Err(e) => print_invalid_and_exit(&e),
        };
        let policy_raw = match read_control_file(&operator_path) {
            Ok(s) => s,
            Err(e) => print_invalid_and_exit(&e),
        };
        let draft = match parse_draft(&draft_raw) {
            Ok(d) => d,
            Err(e) => print_invalid_and_exit(&e),
        };
        let policy = match parse_policy(&policy_raw) {
            Ok(p) => p,
            Err(e) => print_invalid_and_exit(&e),
        };
        let sealed_val = match envelope::seal(&project_dir, &draft, &policy) {
            Ok(val) => val,
            Err(e) => print_invalid_and_exit(&e),
        };

        let out = format!(
            "{{\"ok\":true,\"status\":\"sealed\",\"contract\":{}}}",
            stringify(&sealed_val)
        );
        println!("{}", out);
        exit(0);
    }

    if subcmd == "draft-validate" {
        let draft_raw = match read_control_file(&contract_path) {
            Ok(s) => s,
            Err(e) => print_invalid_and_exit(&e),
        };
        let policy_raw = match read_control_file(&operator_path) {
            Ok(s) => s,
            Err(e) => print_invalid_and_exit(&e),
        };
        let draft = match parse_draft(&draft_raw) {
            Ok(d) => d,
            Err(e) => print_invalid_and_exit(&e),
        };
        let policy = match parse_policy(&policy_raw) {
            Ok(p) => p,
            Err(e) => print_invalid_and_exit(&e),
        };
        if let Err(e) = validate_draft_authority(&draft, &policy) {
            print_invalid_and_exit(&e);
        }
        if let Err(e) = validate_draft_filesystem(&project_dir, &draft) {
            print_invalid_and_exit(&e);
        }

        println!("{{\"ok\":true,\"status\":\"draft_validated\"}}");
        exit(0);
    }

    // subcmd == "validate"
    // Bounded read and check of contract file
    let contract_raw = match read_control_file(&contract_path) {
        Ok(s) => s,
        Err(e) => print_invalid_and_exit(&e),
    };

    // Bounded read and check of operator file
    let operator_raw = match read_control_file(&operator_path) {
        Ok(s) => s,
        Err(e) => print_invalid_and_exit(&e),
    };

    let contract_json = match parse_json(&contract_raw) {
        Ok(v) => v,
        Err(e) => print_invalid_and_exit(&e),
    };

    let schema_ver = match &contract_json {
        JsonValue::Object(fields) => {
            fields.iter().find(|(k, _)| k == "schema_version").map(|(_, v)| v)
        }
        _ => print_invalid_and_exit("contract root must be a JSON object"),
    };

    match schema_ver {
        Some(JsonValue::Number(n)) if n == "2" => {
            let policy = match parse_policy(&operator_raw) {
                Ok(p) => p,
                Err(e) => print_invalid_and_exit(&e),
            };
            if let Err(e) = envelope::validate(&project_dir, &contract_raw, &policy) {
                print_invalid_and_exit(&e);
            }
            println!("{{\"ok\":true,\"status\":\"validated\"}}");
            exit(0);
        }
        _ => {}
    }

    // Parse contract
    let contract = match parse_contract(&contract_raw) {
        Ok(c) => c,
        Err(e) => print_invalid_and_exit(&e),
    };

    // Parse operator caps
    let operator = match parse_operator(&operator_raw) {
        Ok(o) => o,
        Err(e) => print_invalid_and_exit(&e),
    };

    // Check operator capability enforcement
    if let Err(e) = validate_operator_caps(&contract, &operator) {
        print_invalid_and_exit(&e);
    }

    // Check filesystem against contract
    if let Err(e) = validate_filesystem(&project_dir, &contract) {
        print_invalid_and_exit(&e);
    }

    println!("{{\"ok\":true,\"status\":\"validated\"}}");
    exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_read_line_bounded_exact_boundary() {
        let line = "a".repeat(MAX_LINE_BYTES);
        let input = format!("{}\n", line);
        let mut cursor = Cursor::new(input.into_bytes());
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Line(s) => assert_eq!(s.len(), MAX_LINE_BYTES),
            _ => panic!("expected exact boundary line to succeed"),
        }
    }

    #[test]
    fn test_read_line_bounded_oversize() {
        let line = "a".repeat(MAX_LINE_BYTES + 1);
        let input = format!("{}\n", line);
        let mut cursor = Cursor::new(input.into_bytes());
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Oversized => {}
            _ => panic!("expected oversized error"),
        }
    }

    #[test]
    fn test_read_line_bounded_multiple_line_recovery() {
        let line1 = "a".repeat(MAX_LINE_BYTES + 50);
        let input = format!("{}\nsecond_line\n", line1);
        let mut cursor = Cursor::new(input.into_bytes());
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Oversized => {}
            _ => panic!("expected oversized error for line1"),
        }
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Line(s) => assert_eq!(s, "second_line"),
            _ => panic!("expected second_line to succeed after oversize"),
        }
    }

    #[test]
    fn test_read_line_bounded_invalid_utf8() {
        let input = vec![0xFF, 0xFE, b'\n'];
        let mut cursor = Cursor::new(input);
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Malformed => {}
            _ => panic!("expected malformed for invalid utf8"),
        }
    }

    #[test]
    fn test_read_line_bounded_unterminated_final() {
        let input = b"final_line_without_newline";
        let mut cursor = Cursor::new(input.to_vec());
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Line(s) => assert_eq!(s, "final_line_without_newline"),
            _ => panic!("expected unterminated final to succeed"),
        }
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Eof => {}
            _ => panic!("expected Eof on next read"),
        }
    }

    #[test]
    fn test_read_line_bounded_crlf() {
        let input = b"hello\r\n";
        let mut cursor = Cursor::new(input.to_vec());
        match read_line_bounded(&mut cursor).unwrap() {
            ReadOutcome::Line(s) => assert_eq!(s, "hello"),
            _ => panic!("expected crlf line stripped"),
        }
    }
}

// BEGIN SKY MODEL INPUT PATHS
#[allow(dead_code)]
fn model_cli_input_paths<'a>(
    config: &'a str,
    request: &'a str,
) -> Result<(&'a std::path::Path, &'a str, &'a str), &'static str> {
    const INVALID_INPUT: &str = "INVALID_INPUT";

    #[cfg(target_os="windows")]
    {
        let cp=std::path::Path::new(config);
        let rp=std::path::Path::new(request);
        for raw in [config,request] {
            if raw.is_empty() || raw.len()>4096 || raw.chars().any(char::is_control) { return Err(INVALID_INPUT); }
            sky::private_state::validate_lexical_path(std::path::Path::new(raw)).map_err(|_|INVALID_INPUT)?;
        }
        let c_parent=cp.parent().ok_or(INVALID_INPUT)?;
        let r_parent=rp.parent().ok_or(INVALID_INPUT)?;
        let c_leaf=cp.file_name().and_then(|v|v.to_str()).ok_or(INVALID_INPUT)?;
        let r_leaf=rp.file_name().and_then(|v|v.to_str()).ok_or(INVALID_INPUT)?;
        if c_parent!=r_parent || c_leaf.eq_ignore_ascii_case(r_leaf) { return Err(INVALID_INPUT); }
        // Root applies the strict local-drive/no-reparse native admission.
        sky::native_fs::Root::open(c_parent).map_err(|_|INVALID_INPUT)?;
        return Ok((c_parent,c_leaf,r_leaf));
    }
    if config.is_empty() || config.len() > 4096 || request.is_empty() || request.len() > 4096 {
        return Err(INVALID_INPUT);
    }
    if !config.starts_with('/') || !request.starts_with('/') {
        return Err(INVALID_INPUT);
    }
    for c in config.chars().chain(request.chars()) {
        if c.is_control() {
            return Err(INVALID_INPUT);
        }
    }

    let validate_components = |s: &'a str| -> Result<&'a str, &'static str> {
        let parts = s.split('/');
        let mut count = 0;
        let mut last = "";
        for (i, part) in parts.enumerate() {
            if i == 0 {
                if !part.is_empty() {
                    return Err(INVALID_INPUT);
                }
                continue;
            }
            if part.is_empty() || part == "." || part == ".." {
                return Err(INVALID_INPUT);
            }
            count += 1;
            last = part;
        }
        if count == 0 {
            return Err(INVALID_INPUT);
        }
        Ok(last)
    };

    let c_last = validate_components(config)?;
    let r_last = validate_components(request)?;

    let cp = std::path::Path::new(config);
    let rp = std::path::Path::new(request);

    if !cp.is_absolute() || !rp.is_absolute() {
        return Err(INVALID_INPUT);
    }

    let c_parent = cp.parent().ok_or(INVALID_INPUT)?;
    let r_parent = rp.parent().ok_or(INVALID_INPUT)?;

    let c_leaf = cp.file_name().and_then(|n| n.to_str()).ok_or(INVALID_INPUT)?;
    let r_leaf = rp.file_name().and_then(|n| n.to_str()).ok_or(INVALID_INPUT)?;

    if c_leaf != c_last || r_leaf != r_last {
        return Err(INVALID_INPUT);
    }

    if c_parent != r_parent || c_leaf == r_leaf {
        return Err(INVALID_INPUT);
    }

    Ok((c_parent, c_leaf, r_leaf))
}
// END SKY MODEL INPUT PATHS
// BEGIN SKY MODEL INPUT PREPARATION
#[allow(dead_code)]
fn model_cli_prepare(
    args: &[String],
) -> Result<
    (
        std::path::PathBuf,
        String,
        sky::sealed::Policy,
        sky::model_cli_input::Inputs,
    ),
    &'static str,
> {
    const INVALID_INPUT: &str = "INVALID_INPUT";
    const CONTEXT_LIMIT: &str = "CONTEXT_LIMIT";
    use sky::model_cli_runtime::report_startup_failure;

    let opts = sky::model_cli_args::parse_native(args).map_err(|_| INVALID_INPUT)?;

    let contract_path = std::path::Path::new(opts.contract);
    let operator_path = std::path::Path::new(opts.operator);
    let project_path = std::path::Path::new(opts.project);

    if !contract_path.is_absolute() || !operator_path.is_absolute() || !project_path.is_absolute() {
        return Err(report_startup_failure("validate_control_paths", ""));
    }

    let contract_text = read_control_file(contract_path)
        .map_err(|_| report_startup_failure("read_contract", ""))?;
    let operator_text = read_control_file(operator_path)
        .map_err(|_| report_startup_failure("read_operator", ""))?;

    let policy = sky::sealed::parse_policy(&operator_text)
        .map_err(|e| report_startup_failure("parse_operator", &e))?;

    let validated = sky::envelope::validate(project_path, &contract_text, &policy)
        .map_err(|e| report_startup_failure("validate_envelope", &e))?;

    let route_path = match opts.route {
        sky::model_cli_args::Route::Config(cfg) => cfg,
        sky::model_cli_args::Route::Catalog { path, .. } => path,
    };

    let (parent_dir, route_leaf, request_leaf) =
        model_cli_input_paths(route_path, opts.request)
            .map_err(|e| report_startup_failure("validate_input_paths", e))?;

    let root = sky::native_fs::Root::open(parent_dir)
        .map_err(|e| report_startup_failure("open_input_root", &e))?;

    let req_snap = sky::model_cli_input::read_public_input(&root, request_leaf, 131072)
        .map_err(|e| report_startup_failure("read_request", e))?;
    let req_text = std::str::from_utf8(&req_snap.bytes)
        .map_err(|_| report_startup_failure("decode_request", ""))?;
    let mut parser = sky::json::Parser::new(req_text)
        .map_err(|_| report_startup_failure("parse_request", ""))?;
    let req_val = parser.parse()
        .map_err(|_| report_startup_failure("parse_request", ""))?;
    let request_error = |error| {
        if error == CONTEXT_LIMIT {
            CONTEXT_LIMIT
        } else {
            report_startup_failure("validate_request", error)
        }
    };
    sky::model_request::validate(&req_val, &validated.draft.budgets, &policy.budgets)
        .map_err(request_error)?;

    let inputs = match opts.route {
        sky::model_cli_args::Route::Config(_) => {
            sky::model_cli_input::load(
                &root,
                route_leaf,
                request_leaf,
                &validated.draft.budgets,
                &policy.budgets,
            )
            .map_err(|e| report_startup_failure("load_route_and_request", e))?
        }
        sky::model_cli_args::Route::Catalog { model, reasoning, .. } => {
            let cat_snap = sky::model_cli_input::read_public_input(&root, route_leaf, 16384)
                .map_err(|_| INVALID_INPUT)?;
            if (cat_snap.dev, cat_snap.inode) == (req_snap.dev, req_snap.inode) {
                return Err(INVALID_INPUT);
            }
            let cat_text = std::str::from_utf8(&cat_snap.bytes).map_err(|_| INVALID_INPUT)?;
            let catalog = sky::model_catalog::parse(cat_text).map_err(|_| INVALID_INPUT)?;
            let res = sky::model_cli_input::select(
                &catalog,
                model,
                reasoning,
                req_val,
                &validated.draft.budgets,
                &policy.budgets,
            )
            .map_err(|e| if e == CONTEXT_LIMIT { CONTEXT_LIMIT } else { INVALID_INPUT })?;
            let cat_snap_fresh = sky::model_cli_input::read_public_input(&root, route_leaf, 16384)
                .map_err(|_| INVALID_INPUT)?;
            if cat_snap != cat_snap_fresh {
                return Err(INVALID_INPUT);
            }
            res
        }
    };

    let req_snap_fresh = sky::model_cli_input::read_public_input(&root, request_leaf, 131072)
        .map_err(|e| report_startup_failure("reread_request", e))?;
    if req_snap != req_snap_fresh {
        return Err(report_startup_failure("verify_request_snapshot", ""));
    }

    sky::model_request::validate(&inputs.request, &validated.draft.budgets, &policy.budgets)
        .map_err(request_error)?;

    Ok((project_path.to_path_buf(), contract_text, policy, inputs))
}// END SKY MODEL INPUT PREPARATION
// BEGIN SKY MODEL CLI OUTPUT
const OUTPUT_LIMIT: &str = "OUTPUT_LIMIT";
const INVALID_OUTPUT: &str = "INVALID_OUTPUT";

fn output_escaped_str_len(s: &str, remaining: usize) -> Result<usize, &'static str> {
    if s.len() > remaining {
        return Err(OUTPUT_LIMIT);
    }
    let mut len: usize = 2; // for quotes ""
    if len > remaining {
        return Err(OUTPUT_LIMIT);
    }
    for ch in s.chars() {
        let esc = match ch {
            '"' | '\\' | '\x08' | '\t' | '\n' | '\x0C' | '\r' => 2usize,
            c if (c as u32) <= 0x1f => 6usize,
            c => c.len_utf8(),
        };
        len = len.checked_add(esc).ok_or(OUTPUT_LIMIT)?;
        if len > remaining {
            return Err(OUTPUT_LIMIT);
        }
    }
    Ok(len)
}

fn output_canonical_json_len(val: &JsonValue, depth: usize, budget: usize) -> Result<usize, &'static str> {
    if depth > 64 {
        return Err(OUTPUT_LIMIT);
    }
    match val {
        JsonValue::Null => {
            if budget < 4 {
                Err(OUTPUT_LIMIT)
            } else {
                Ok(4)
            }
        }
        JsonValue::Bool(b) => {
            let len = if *b { 4 } else { 5 };
            if budget < len {
                Err(OUTPUT_LIMIT)
            } else {
                Ok(len)
            }
        }
        JsonValue::Number(n) => {
            if budget < n.len() {
                Err(OUTPUT_LIMIT)
            } else {
                Ok(n.len())
            }
        }
        JsonValue::String(s) => output_escaped_str_len(s, budget),
        JsonValue::Array(arr) => {
            // Lower structural bound before iterating
            let min_len = 2usize.checked_add(
                if arr.is_empty() { 0 } else { arr.len().saturating_sub(1) }
            ).ok_or(OUTPUT_LIMIT)?;
            if min_len > budget {
                return Err(OUTPUT_LIMIT);
            }
            let mut total: usize = 2; // '[' + ']'
            for (idx, elem) in arr.iter().enumerate() {
                if idx > 0 {
                    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?;
                    if total > budget {
                        return Err(OUTPUT_LIMIT);
                    }
                }
                let rem = budget.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
                let elem_len = output_canonical_json_len(elem, depth + 1, rem)?;
                total = total.checked_add(elem_len).ok_or(OUTPUT_LIMIT)?;
                if total > budget {
                    return Err(OUTPUT_LIMIT);
                }
            }
            Ok(total)
        }
        JsonValue::Object(entries) => {
            // Lower structural bound before iterating
            let min_len = 2usize.checked_add(
                if entries.is_empty() { 0 } else { entries.len().saturating_mul(2).saturating_sub(1) }
            ).ok_or(OUTPUT_LIMIT)?;
            if min_len > budget {
                return Err(OUTPUT_LIMIT);
            }
            let mut total: usize = 2; // '{' + '}'
            for (i, (k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?;
                    if total > budget {
                        return Err(OUTPUT_LIMIT);
                    }
                }
                let rem_for_k = budget.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
                let k_len = output_escaped_str_len(k, rem_for_k)?;
                total = total.checked_add(k_len).ok_or(OUTPUT_LIMIT)?;
                total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
                if total > budget {
                    return Err(OUTPUT_LIMIT);
                }
                let rem_for_v = budget.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
                let v_len = output_canonical_json_len(v, depth + 1, rem_for_v)?;
                total = total.checked_add(v_len).ok_or(OUTPUT_LIMIT)?;
                if total > budget {
                    return Err(OUTPUT_LIMIT);
                }
            }
            Ok(total)
        }
    }
}

fn output_u64_len(mut val: u64) -> usize {
    if val == 0 {
        return 1;
    }
    let mut len = 0;
    while val > 0 {
        len += 1;
        val /= 10;
    }
    len
}

fn output_usize_len(mut val: usize) -> usize {
    if val == 0 {
        return 1;
    }
    let mut len = 0;
    while val > 0 {
        len += 1;
        val /= 10;
    }
    len
}

fn prescan_outcome(
    outcome: &sky::model_loop::Outcome,
    tools_used: u64,
    terminal: bool,
    max_bytes: usize,
) -> Result<usize, &'static str> {
    // Top-level object canonical keys in order:
    // "error", "ok", "terminal", "tools_used", "turns"
    // Base envelope:
    // {"error":...,"ok":...,"terminal":...,"tools_used":...,"turns":[...]}
    // Top-level depth is 1. Turns array is depth 2. Each turn object is depth 3.
    // Inner arrays (tool_calls, tool_results) are depth 4.
    // Each tool_call object is depth 5.
    // Arguments/results/usage are depth >= 4/5/6.
    // Depth constraint: depth <= 64 counting actual output envelopes.

    // Lower bound structural check:
    let min_turn_count = outcome.turns.len();
    let min_turns_overhead = 2usize.checked_add(
        if min_turn_count == 0 { 0 } else { min_turn_count.saturating_mul(10).saturating_sub(1) }
    ).ok_or(OUTPUT_LIMIT)?;
    let base_overhead = 50usize.checked_add(min_turns_overhead).ok_or(OUTPUT_LIMIT)?;
    if base_overhead > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    let mut total: usize = 2; // '{' + '}'
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    // 1. "error":
    let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
    let key_len = output_escaped_str_len("error", rem)?;
    total = total.checked_add(key_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }
    let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
    let err_len = match &outcome.error {
        Some(s) => output_escaped_str_len(s, rem)?,
        None => {
            if rem < 4 {
                return Err(OUTPUT_LIMIT);
            }
            4
        }
    };
    total = total.checked_add(err_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    // 2. "ok":
    let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
    let key_len = output_escaped_str_len("ok", rem)?;
    total = total.checked_add(key_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }
    let ok_len = if outcome.error.is_none() { 4 } else { 5 };
    total = total.checked_add(ok_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    // 3. "terminal":
    let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
    let key_len = output_escaped_str_len("terminal", rem)?;
    total = total.checked_add(key_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }
    let term_len = if terminal { 4 } else { 5 };
    total = total.checked_add(term_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    // 4. "tools_used":
    let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
    let key_len = output_escaped_str_len("tools_used", rem)?;
    total = total.checked_add(key_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }
    let tools_len = output_u64_len(tools_used);
    total = total.checked_add(tools_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    // 5. "turns":
    let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
    let key_len = output_escaped_str_len("turns", rem)?;
    total = total.checked_add(key_len).ok_or(OUTPUT_LIMIT)?;
    total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    // turns array:
    total = total.checked_add(2).ok_or(OUTPUT_LIMIT)?; // '[' + ']'
    if total > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    for (turn_idx, turn) in outcome.turns.iter().enumerate() {
        if turn_idx > 0 {
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }
        }

        // Each turn object: depth 3
        // Keys: "content", "error", "finish_reason", "tool_calls", "tool_results", "usage"
        total = total.checked_add(2).ok_or(OUTPUT_LIMIT)?; // '{' + '}'
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }

        // Turn field 1: "content"
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let klen = output_escaped_str_len("content", rem)?;
        total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let vlen = match &turn.content {
            Some(s) => output_escaped_str_len(s, rem)?,
            None => {
                if rem < 4 {
                    return Err(OUTPUT_LIMIT);
                }
                4
            }
        };
        total = total.checked_add(vlen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }

        // Turn field 2: "error"
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let klen = output_escaped_str_len("error", rem)?;
        total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let vlen = match &turn.error {
            Some(s) => output_escaped_str_len(s, rem)?,
            None => {
                if rem < 4 {
                    return Err(OUTPUT_LIMIT);
                }
                4
            }
        };
        total = total.checked_add(vlen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }

        // Turn field 3: "finish_reason"
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let klen = output_escaped_str_len("finish_reason", rem)?;
        total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let vlen = match &turn.finish_reason {
            Some(s) => output_escaped_str_len(s, rem)?,
            None => {
                if rem < 4 {
                    return Err(OUTPUT_LIMIT);
                }
                4
            }
        };
        total = total.checked_add(vlen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }

        // Turn field 4: "tool_calls"
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let klen = output_escaped_str_len("tool_calls", rem)?;
        total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }
        // tool_calls array: depth 4
        let tc_min = 2usize.checked_add(
            if turn.tool_calls.is_empty() { 0 } else { turn.tool_calls.len().saturating_mul(10).saturating_sub(1) }
        ).ok_or(OUTPUT_LIMIT)?;
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        if tc_min > rem {
            return Err(OUTPUT_LIMIT);
        }
        total = total.checked_add(2).ok_or(OUTPUT_LIMIT)?; // '[' + ']'
        for (call_idx, call) in turn.tool_calls.iter().enumerate() {
            if call_idx > 0 {
                total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
                if total > max_bytes {
                    return Err(OUTPUT_LIMIT);
                }
            }
            // ToolCall object: depth 5
            // Keys: "arguments", "id", "index", "name"
            total = total.checked_add(2).ok_or(OUTPUT_LIMIT)?; // '{' + '}'
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }

            // call field 1: "arguments"
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let klen = output_escaped_str_len("arguments", rem)?;
            total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let vlen = output_canonical_json_len(&call.arguments, 6, rem)?;
            total = total.checked_add(vlen).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }

            // call field 2: "id"
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let klen = output_escaped_str_len("id", rem)?;
            total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let vlen = output_escaped_str_len(&call.id, rem)?;
            total = total.checked_add(vlen).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }

            // call field 3: "index"
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let klen = output_escaped_str_len("index", rem)?;
            total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }
            let vlen = output_u64_len(call.index);
            total = total.checked_add(vlen).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }

            // call field 4: "name"
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let klen = output_escaped_str_len("name", rem)?;
            total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let vlen = output_escaped_str_len(&call.name, rem)?;
            total = total.checked_add(vlen).ok_or(OUTPUT_LIMIT)?;
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }
        }
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ',' after tool_calls
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }

        // Turn field 5: "tool_results"
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let klen = output_escaped_str_len("tool_results", rem)?;
        total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }
        // tool_results array: depth 4
        let tr_min = 2usize.checked_add(
            if turn.tool_results.is_empty() { 0 } else { turn.tool_results.len().saturating_sub(1) }
        ).ok_or(OUTPUT_LIMIT)?;
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        if tr_min > rem {
            return Err(OUTPUT_LIMIT);
        }
        total = total.checked_add(2).ok_or(OUTPUT_LIMIT)?; // '[' + ']'
        for (res_idx, res) in turn.tool_results.iter().enumerate() {
            if res_idx > 0 {
                total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ','
                if total > max_bytes {
                    return Err(OUTPUT_LIMIT);
                }
            }
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            let rlen = output_canonical_json_len(res, 5, rem)?;
            total = total.checked_add(rlen).ok_or(OUTPUT_LIMIT)?;
            if total > max_bytes {
                return Err(OUTPUT_LIMIT);
            }
        }
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ',' after tool_results
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }

        // Turn field 6: "usage"
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let klen = output_escaped_str_len("usage", rem)?;
        total = total.checked_add(klen).ok_or(OUTPUT_LIMIT)?;
        total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?; // ':'
        if total > max_bytes {
            return Err(OUTPUT_LIMIT);
        }
        let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
        let ulen = match &turn.usage {
            Some(u) => output_canonical_json_len(u, 4, rem)?,
            None => {
                if rem < 4 {
                    return Err(OUTPUT_LIMIT);
                }
                4
            }
        };
        total = total.checked_add(ulen).ok_or(OUTPUT_LIMIT)?;
        if total > max_bytes { return Err(OUTPUT_LIMIT); }
        if let Some(record) = &turn.rejected_tool_turn {
            total = total.checked_add(1).ok_or(OUTPUT_LIMIT)?;
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(output_escaped_str_len("rejected_tool_turn", rem)? + 1).ok_or(OUTPUT_LIMIT)?;
            let rem = max_bytes.checked_sub(total).ok_or(OUTPUT_LIMIT)?;
            total = total.checked_add(output_canonical_json_len(record.raw_assistant(), 4, rem)?).ok_or(OUTPUT_LIMIT)?;
            if total > max_bytes { return Err(OUTPUT_LIMIT); }
        }
    }

    Ok(total)
}

pub fn model_cli_encode(
    mut outcome: sky::model_loop::Outcome,
    tools_used: u64,
    terminal: bool,
    max_bytes: usize,
) -> Result<String, &'static str> {
    outcome.messages = JsonValue::Null;

    let total_len = prescan_outcome(&outcome, tools_used, terminal, max_bytes)?;
    if total_len > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    let ok = outcome.error.is_none();
    let error_val = outcome.error.map(JsonValue::String).unwrap_or(JsonValue::Null);

    let turns_vec = outcome
        .turns
        .into_iter()
        .map(|turn| {
            let content_val = turn.content.map(JsonValue::String).unwrap_or(JsonValue::Null);
            let finish_reason_val = turn.finish_reason.map(JsonValue::String).unwrap_or(JsonValue::Null);
            let usage_val = turn.usage.unwrap_or(JsonValue::Null);
            let tool_calls_val = JsonValue::Array(
                turn.tool_calls
                    .into_iter()
                    .map(|call| {
                        JsonValue::Object(vec![
                            ("index".to_string(), JsonValue::Number(call.index.to_string())),
                            ("id".to_string(), JsonValue::String(call.id)),
                            ("name".to_string(), JsonValue::String(call.name)),
                            ("arguments".to_string(), call.arguments),
                        ])
                    })
                    .collect(),
            );
            let tool_results_val = JsonValue::Array(turn.tool_results);
            let err_val = turn.error.map(JsonValue::String).unwrap_or(JsonValue::Null);

            let mut fields = vec![
                ("content".to_string(), content_val),
                ("finish_reason".to_string(), finish_reason_val),
                ("usage".to_string(), usage_val),
                ("tool_calls".to_string(), tool_calls_val),
                ("tool_results".to_string(), tool_results_val),
                ("error".to_string(), err_val),
            ];
            if let Some(record) = turn.rejected_tool_turn {
                fields.push(("rejected_tool_turn".into(), record.raw_assistant().clone()));
            }
            JsonValue::Object(fields)
        })
        .collect();

    let root = JsonValue::Object(vec![
        ("ok".to_string(), JsonValue::Bool(ok)),
        ("error".to_string(), error_val),
        ("turns".to_string(), JsonValue::Array(turns_vec)),
        ("tools_used".to_string(), JsonValue::Number(tools_used.to_string())),
        ("terminal".to_string(), JsonValue::Bool(terminal)),
    ]);

    let serialized = stringify(&root);
    if serialized.len() > max_bytes {
        return Err(OUTPUT_LIMIT);
    }
    Ok(serialized)
}
// END SKY MODEL CLI OUTPUT
// BEGIN SKY MODEL RUNTIME CLI
fn model_cli_run(args: &[String]) -> i32 {
    let opts = match sky::model_cli_args::parse_native(args) {
        Ok(o) => o,
        Err(err) => {
            sky::model_cli_runtime::report_startup_failure("parse_model_arguments", err);
            let outcome = sky::model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(err.to_string()),
            };
            return match model_cli_encode(outcome, 0, false, 4194304) {
                Ok(json) => {
                    println!("{}", json);
                    2
                }
                Err(_) => {
                    println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                    1
                }
            };
        }
    };

    let (project, sealed, policy, inputs) = match model_cli_prepare(args) {
        Ok(t) => t,
        Err(err) => {
            let outcome = sky::model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(err.to_string()),
            };
            return match model_cli_encode(outcome, 0, false, 4194304) {
                Ok(json) => {
                    println!("{}", json);
                    2
                }
                Err(_) => {
                    println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                    1
                }
            };
        }
    };

    let state_path = std::path::Path::new(opts.state);
    let run_res = sky::model_cli_runtime::run(&project, &sealed, &policy, inputs, state_path);

    let (outcome, tools_used, terminal, exit_code) = match run_res {
        Ok(rt_outcome) => {
            let code = if rt_outcome.outcome.error.is_some() { 1 } else { 0 };
            (rt_outcome.outcome, rt_outcome.tools_used, rt_outcome.terminal, code)
        }
        Err(err) => {
            let outcome = sky::model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(err.to_string()),
            };
            (outcome, 0, false, 2)
        }
    };

    match model_cli_encode(outcome, tools_used, terminal, 4194304) {
        Ok(json) => {
            println!("{}", json);
            exit_code
        }
        Err(_) => {
            println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
            1
        }
    }
}
// END SKY MODEL RUNTIME CLI


fn validate_profile_components(s: &str) -> Result<&str, &'static str> {
    const INVALID_INPUT: &str = "INVALID_INPUT";
    let parts = s.split('/');
    let mut count = 0;
    let mut last = "";
    for (i, part) in parts.enumerate() {
        if i == 0 {
            if !part.is_empty() {
                return Err(INVALID_INPUT);
            }
            continue;
        }
        if part.is_empty() || part == "." || part == ".." {
            return Err(INVALID_INPUT);
        }
        count += 1;
        last = part;
    }
    if count == 0 {
        return Err(INVALID_INPUT);
    }
    Ok(last)
}

fn model_cli_run_backend(args: &[String]) -> i32 {
    let mut profile_path: Option<String> = None;
    let mut filtered_args: Vec<String> = Vec::with_capacity(args.len());
    let mut i = 0;
    let mut has_native_profile = false;

    while i < args.len() {
        if args[i] == "--native-profile" {
            if has_native_profile {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode(outcome, 0, false, 4194304) {
                    Ok(json) => {
                        println!("{}", json);
                        2
                    }
                    Err(_) => {
                        println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                        1
                    }
                };
            }
            has_native_profile = true;
            if i + 1 >= args.len() {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode(outcome, 0, false, 4194304) {
                    Ok(json) => {
                        println!("{}", json);
                        2
                    }
                    Err(_) => {
                        println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                        1
                    }
                };
            }
            let val = &args[i + 1];
            if val.is_empty() || val.len() > 4096 || val.starts_with('-') || val.chars().any(|c| c.is_control()) {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode(outcome, 0, false, 4194304) {
                    Ok(json) => {
                        println!("{}", json);
                        2
                    }
                    Err(_) => {
                        println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                        1
                    }
                };
            }
            profile_path = Some(val.clone());
            i += 2;
        } else {
            filtered_args.push(args[i].clone());
            i += 1;
        }
    }

    let profile_str = match profile_path {
        None => return model_cli_run(args),
        Some(p) => p,
    };

    let emit_err = |err_msg: &str| -> i32 {
        let outcome = sky::model_loop::Outcome {
            messages: JsonValue::Null,
            turns: Vec::new(),
            error: Some(err_msg.to_string()),
        };
        match model_cli_encode(outcome, 0, false, 4194304) {
            Ok(json) => {
                println!("{}", json);
                2
            }
            Err(_) => {
                println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                1
            }
        }
    };

    let opts = match sky::model_cli_args::parse_native(&filtered_args) {
        Ok(o) => o,
        Err(err) => return emit_err(err),
    };

    let route_path = match opts.route {
        sky::model_cli_args::Route::Config(cfg) => cfg,
        sky::model_cli_args::Route::Catalog { path, .. } => path,
    };

    let prof_leaf = match validate_profile_components(&profile_str) {
        Ok(leaf) => leaf,
        Err(e) => return emit_err(e),
    };

    let prof_p = std::path::Path::new(&profile_str);
    if !prof_p.is_absolute() {
        return emit_err("INVALID_INPUT");
    }
    let prof_parent = match prof_p.parent() {
        Some(p) => p,
        None => return emit_err("INVALID_INPUT"),
    };

    let (expected_parent, route_leaf, request_leaf) = match model_cli_input_paths(route_path, opts.request) {
        Ok(res) => res,
        Err(e) => return emit_err(e),
    };

    if prof_parent != expected_parent || prof_leaf == route_leaf || prof_leaf == request_leaf {
        return emit_err("INVALID_INPUT");
    }

    let (project, sealed, policy, inputs) = match model_cli_prepare(&filtered_args) {
        Ok(t) => t,
        Err(err) => return emit_err(err),
    };

    let root = match sky::native_fs::Root::open(prof_parent) {
        Ok(r) => r,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    let prof_snap1 = match sky::model_cli_input::read_public_input(&root, prof_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if prof_snap1.bytes.is_empty() || prof_snap1.bytes.len() > 16384 {
        return emit_err("INVALID_INPUT");
    }

    let mode_bits = prof_snap1.mode & 0o7777;
    if mode_bits != 0o400 && mode_bits != 0o600 {
        return emit_err("INVALID_INPUT");
    }

    let route_snap = match sky::model_cli_input::read_public_input(&root, route_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };
    let req_snap = match sky::model_cli_input::read_public_input(&root, request_leaf, 131072) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if (prof_snap1.dev, prof_snap1.inode) == (route_snap.dev, route_snap.inode)
        || (prof_snap1.dev, prof_snap1.inode) == (req_snap.dev, req_snap.inode)
    {
        return emit_err("INVALID_INPUT");
    }

    let prof_snap2 = match sky::model_cli_input::read_public_input(&root, prof_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if prof_snap1 != prof_snap2 {
        return emit_err("INVALID_INPUT");
    }

    let prof_text = match std::str::from_utf8(&prof_snap1.bytes) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    let state_path = std::path::Path::new(opts.state);
    let run_res = sky::model_cli_runtime::run_native(&project, &sealed, &policy, inputs, state_path, prof_text);

    drop(root);

    let (outcome, tools_used, terminal, exit_code) = match run_res {
        Ok(rt_outcome) => {
            let code = if rt_outcome.outcome.error.is_some() { 1 } else { 0 };
            (rt_outcome.outcome, rt_outcome.tools_used, rt_outcome.terminal, code)
        }
        Err(err) => {
            let outcome = sky::model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(err.to_string()),
            };
            (outcome, 0, false, 2)
        }
    };

    match model_cli_encode(outcome, tools_used, terminal, 4194304) {
        Ok(json) => {
            println!("{}", json);
            exit_code
        }
        Err(_) => {
            println!("{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
            1
        }
    }
}

fn model_cli_run_delivery_backend(args: &[String]) -> i32 {
    let mut deliver_count = 0;
    let mut profile_count = 0;
    let mut filtered_args = Vec::with_capacity(args.len());
    let mut i = 0;

    while i < args.len() {
        if args[i] == "--deliver-native" {
            deliver_count += 1;
            i += 1;
        } else if args[i] == "--native-profile" {
            profile_count += 1;
            filtered_args.push(args[i].clone());
            if i + 1 < args.len() {
                filtered_args.push(args[i + 1].clone());
                i += 2;
            } else {
                i += 1;
            }
        } else {
            filtered_args.push(args[i].clone());
            i += 1;
        }
    }

    if deliver_count == 0 {
        return model_cli_run_backend(args);
    }

    if deliver_count > 1 || profile_count != 1 {
        let outcome = sky::model_loop::Outcome {
            messages: JsonValue::Null,
            turns: Vec::new(),
            error: Some("INVALID_ARGUMENT".to_string()),
        };
        return match model_cli_encode_delivery(
            outcome,
            0,
            false,
            None,
            Some("INVALID_ARGUMENT".to_string()),
            4194304,
        ) {
            Ok(json) => {
                println!("{}", json);
                2
            }
            Err(_) => {
                println!("{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"INVALID_ARGUMENT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                1
            }
        };
    }

    model_cli_run_delivery_native(&filtered_args)
}

fn model_cli_run_delivery_native(args: &[String]) -> i32 {
    let mut profile_path: Option<String> = None;
    let mut filtered_args: Vec<String> = Vec::with_capacity(args.len());
    let mut i = 0;
    let mut has_native_profile = false;

    while i < args.len() {
        if args[i] == "--native-profile" {
            if has_native_profile {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode_delivery(
                    outcome,
                    0,
                    false,
                    None,
                    Some("INVALID_ARGUMENT".to_string()),
                    4194304,
                ) {
                    Ok(json) => {
                        println!("{}", json);
                        2
                    }
                    Err(_) => {
                        println!("{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"INVALID_ARGUMENT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                        1
                    }
                };
            }
            has_native_profile = true;
            if i + 1 >= args.len() {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode_delivery(
                    outcome,
                    0,
                    false,
                    None,
                    Some("INVALID_ARGUMENT".to_string()),
                    4194304,
                ) {
                    Ok(json) => {
                        println!("{}", json);
                        2
                    }
                    Err(_) => {
                        println!("{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"INVALID_ARGUMENT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                        1
                    }
                };
            }
            let val = &args[i + 1];
            if val.is_empty() || val.len() > 4096 || val.starts_with('-') || val.chars().any(|c| c.is_control()) {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode_delivery(
                    outcome,
                    0,
                    false,
                    None,
                    Some("INVALID_ARGUMENT".to_string()),
                    4194304,
                ) {
                    Ok(json) => {
                        println!("{}", json);
                        2
                    }
                    Err(_) => {
                        println!("{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"INVALID_ARGUMENT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                        1
                    }
                };
            }
            profile_path = Some(val.clone());
            i += 2;
        } else {
            filtered_args.push(args[i].clone());
            i += 1;
        }
    }

    let emit_err = |err_msg: &str| -> i32 {
        let outcome = sky::model_loop::Outcome {
            messages: JsonValue::Null,
            turns: Vec::new(),
            error: Some(err_msg.to_string()),
        };
        match model_cli_encode_delivery(
            outcome,
            0,
            false,
            None,
            Some("NATIVE_DELIVERY_NOT_ELIGIBLE".to_string()),
            4194304,
        ) {
            Ok(json) => {
                println!("{}", json);
                2
            }
            Err(_) => {
                println!("{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"NATIVE_DELIVERY_NOT_ELIGIBLE\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
                1
            }
        }
    };

    let profile_str = match profile_path {
        None => return emit_err("INVALID_INPUT"),
        Some(p) => p,
    };

    let opts = match sky::model_cli_args::parse_native(&filtered_args) {
        Ok(o) => o,
        Err(err) => return emit_err(err),
    };

    let route_path = match opts.route {
        sky::model_cli_args::Route::Config(cfg) => cfg,
        sky::model_cli_args::Route::Catalog { path, .. } => path,
    };

    let prof_leaf = match validate_profile_components(&profile_str) {
        Ok(leaf) => leaf,
        Err(e) => return emit_err(e),
    };

    let prof_p = std::path::Path::new(&profile_str);
    if !prof_p.is_absolute() {
        return emit_err("INVALID_INPUT");
    }
    let prof_parent = match prof_p.parent() {
        Some(p) => p,
        None => return emit_err("INVALID_INPUT"),
    };

    let (expected_parent, route_leaf, request_leaf) = match model_cli_input_paths(route_path, opts.request) {
        Ok(res) => res,
        Err(e) => return emit_err(e),
    };

    if prof_parent != expected_parent || prof_leaf == route_leaf || prof_leaf == request_leaf {
        return emit_err("INVALID_INPUT");
    }

    let (project, sealed, policy, inputs) = match model_cli_prepare(&filtered_args) {
        Ok(t) => t,
        Err(err) => return emit_err(err),
    };

    let root = match sky::native_fs::Root::open(prof_parent) {
        Ok(r) => r,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    let prof_snap1 = match sky::model_cli_input::read_public_input(&root, prof_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if prof_snap1.bytes.is_empty() || prof_snap1.bytes.len() > 16384 {
        return emit_err("INVALID_INPUT");
    }

    let mode_bits = prof_snap1.mode & 0o7777;
    if mode_bits != 0o400 && mode_bits != 0o600 {
        return emit_err("INVALID_INPUT");
    }

    let route_snap = match sky::model_cli_input::read_public_input(&root, route_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };
    let req_snap = match sky::model_cli_input::read_public_input(&root, request_leaf, 131072) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if (prof_snap1.dev, prof_snap1.inode) == (route_snap.dev, route_snap.inode)
        || (prof_snap1.dev, prof_snap1.inode) == (req_snap.dev, req_snap.inode)
    {
        return emit_err("INVALID_INPUT");
    }

    let prof_snap2 = match sky::model_cli_input::read_public_input(&root, prof_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if prof_snap1 != prof_snap2 {
        return emit_err("INVALID_INPUT");
    }

    let prof_text = match std::str::from_utf8(&prof_snap1.bytes) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    let state_path = std::path::Path::new(opts.state);
    let run_res = sky::model_cli_runtime::run_native_delivery(
        &project,
        &sealed,
        &policy,
        inputs,
        state_path,
        prof_text,
    );

    drop(root);

    let (outcome, tools_used, terminal, delivery, delivery_error, exit_code) = match run_res {
        Ok(deliv_outcome) => {
            let model_ok = deliv_outcome.runtime.outcome.error.is_none();
            let delivery_ok = deliv_outcome.delivery_error.is_none()
                && deliv_outcome
                    .delivery
                    .as_ref()
                    .and_then(|d| match d {
                        JsonValue::Object(fields) => {
                            let mut status_applied = false;
                            let mut err_null = false;
                            for (k, v) in fields {
                                if k == "status" && v == &JsonValue::String("applied".to_string()) {
                                    status_applied = true;
                                }
                                if k == "error" && v == &JsonValue::Null {
                                    err_null = true;
                                }
                            }
                            Some(status_applied && err_null)
                        }
                        _ => None,
                    })
                    .unwrap_or(false);

            let code = if model_ok && delivery_ok { 0 } else { 1 };
            (
                deliv_outcome.runtime.outcome,
                deliv_outcome.runtime.tools_used,
                deliv_outcome.runtime.terminal,
                deliv_outcome.delivery,
                deliv_outcome.delivery_error,
                code,
            )
        }
        Err(err) => {
            let outcome = sky::model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(err.to_string()),
            };
            (outcome, 0, false, None, Some("NATIVE_DELIVERY_NOT_ELIGIBLE".to_string()), 2)
        }
    };

    match model_cli_encode_delivery(outcome, tools_used, terminal, delivery, delivery_error, 4194304) {
        Ok(json) => {
            println!("{}", json);
            exit_code
        }
        Err(_) => {
            println!("{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"NATIVE_DELIVERY_NOT_ELIGIBLE\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}");
            1
        }
    }
}

fn model_cli_encode_delivery(
    outcome: sky::model_loop::Outcome,
    tools_used: u64,
    terminal: bool,
    delivery: Option<JsonValue>,
    delivery_error: Option<String>,
    max_bytes: usize,
) -> Result<String, &'static str> {
    const OUTPUT_LIMIT: &str = "OUTPUT_LIMIT";

    let mut extras_len: usize = 0;

    extras_len = extras_len
        .checked_add(r#","model_ok":false"#.len())
        .ok_or(OUTPUT_LIMIT)?;
    extras_len = extras_len
        .checked_add(r#","delivery":null"#.len())
        .ok_or(OUTPUT_LIMIT)?;
    extras_len = extras_len
        .checked_add(r#","delivery_error":null"#.len())
        .ok_or(OUTPUT_LIMIT)?;

    let delivery_val_len = match &delivery {
        Some(val) => {
            let len = output_canonical_json_len(val, 0, max_bytes)?;
            len.saturating_sub(4)
        }
        None => 0,
    };
    extras_len = extras_len
        .checked_add(delivery_val_len)
        .ok_or(OUTPUT_LIMIT)?;

    let delivery_err_len = match &delivery_error {
        Some(err_str) => {
            let len = output_escaped_str_len(err_str, max_bytes)?;
            len.saturating_sub(4)
        }
        None => 0,
    };
    extras_len = extras_len
        .checked_add(delivery_err_len)
        .ok_or(OUTPUT_LIMIT)?;

    if extras_len > max_bytes {
        return Err(OUTPUT_LIMIT);
    }

    let model_budget = max_bytes.checked_sub(extras_len).ok_or(OUTPUT_LIMIT)?;

    let model_json = model_cli_encode(outcome, tools_used, terminal, model_budget)?;

    let parsed = match parse_json(&model_json) {
        Ok(JsonValue::Object(fields)) => fields,
        _ => return Err(OUTPUT_LIMIT),
    };

    let mut model_ok = false;
    for (k, v) in &parsed {
        if k == "ok" {
            if let JsonValue::Bool(b) = v {
                model_ok = *b;
            }
        }
    }

    let receipt_applied = delivery
        .as_ref()
        .and_then(|d| match d {
            JsonValue::Object(fields) => {
                let mut status_applied = false;
                let mut err_null = false;
                for (k, v) in fields {
                    if k == "status" && v == &JsonValue::String("applied".to_string()) {
                        status_applied = true;
                    }
                    if k == "error" && v == &JsonValue::Null {
                        err_null = true;
                    }
                }
                Some(status_applied && err_null)
            }
            _ => None,
        })
        .unwrap_or(false);

    let overall_ok = model_ok && delivery_error.is_none() && receipt_applied;

    let delivery_val = delivery.unwrap_or(JsonValue::Null);
    let delivery_err_val = delivery_error.map(JsonValue::String).unwrap_or(JsonValue::Null);

    let mut new_fields = Vec::with_capacity(parsed.len() + 3);
    for (k, v) in parsed {
        if k == "ok" {
            new_fields.push(("ok".to_string(), JsonValue::Bool(overall_ok)));
            new_fields.push(("model_ok".to_string(), JsonValue::Bool(model_ok)));
            new_fields.push(("delivery".to_string(), delivery_val.clone()));
            new_fields.push(("delivery_error".to_string(), delivery_err_val.clone()));
        } else {
            new_fields.push((k, v));
        }
    }

    let combined = JsonValue::Object(new_fields);
    let serialized = stringify(&combined);
    if serialized.len() > max_bytes {
        return Err(OUTPUT_LIMIT);
    }
    Ok(serialized)
}
