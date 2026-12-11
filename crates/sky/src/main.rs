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
use sky::json::{JsonValue, parse as parse_json, stringify};
use sky::sealed::{parse_draft, parse_policy, validate_draft_authority, validate_draft_filesystem};
use sky::session::Session;

const VERSION_LINE: &str = concat!(
    "Sky by NEXCORE · Created by Teo ",
    env!("CARGO_PKG_VERSION")
);
const MAX_LINE_BYTES: usize = 256_000;

fn print_usage_and_exit(msg: &str) -> ! {
    let escaped = JsonValue::String(msg.to_string()).to_string();
    println!(
        "{{\"ok\":false,\"code\":\"USAGE\",\"message\":{}}}",
        escaped
    );
    exit(2);
}

fn print_invalid_and_exit(msg: &str) -> ! {
    let escaped = JsonValue::String(msg.to_string()).to_string();
    println!(
        "{{\"ok\":false,\"code\":\"INVALID_CONTRACT\",\"message\":{}}}",
        escaped
    );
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

fn parse_subcommand_args(
    args: &[String],
) -> (
    Option<PathBuf>,
    Option<PathBuf>,
    Option<PathBuf>,
    Option<PathBuf>,
) {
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
    use sky::model_client::{Config, ERR_INVALID_CONFIG, check_route};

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
        println!(
            "{{\"os\":\"windows\",\"arch\":\"{}\",\"native_agent_process\":true,\"native_agent_execution\":false,\"execution_backend\":\"linux-oci-via-installed-helper\",\"untrusted_host_execution\":false,\"native_rooted_files\":true,\"native_contract_seal\":true,\"workspace_mutation\":\"exclusive-in-place\",\"crash_atomic_replace\":false,\"source_apply\":false,\"platform_build\":\"{}\"}}",
            std::env::consts::ARCH,
            env!("CARGO_PKG_VERSION")
        );
        #[cfg(not(target_os = "windows"))]
        println!(
            "{{\"os\":\"{}\",\"arch\":\"{}\",\"native_agent_execution\":{},\"platform_build\":\"{}\"}}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            cfg!(target_os = "macos"),
            env!("CARGO_PKG_VERSION")
        );
        return;
    }
    #[cfg(not(target_os = "macos"))]
    if matches!(
        args.first().map(String::as_str),
        Some("plan" | "runtime" | "computer-host")
    ) || (!cfg!(any(target_os = "windows", target_os = "linux"))
        && matches!(
            args.first().map(String::as_str),
            Some("contract" | "model" | "tools")
        ))
    {
        println!(
            "{{\"ok\":false,\"code\":\"UNSUPPORTED_PLATFORM\",\"execution_authority\":false}}"
        );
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
        println!(
            "  sky contract <seal|draft-validate|validate> --contract PATH --project PATH --operator PATH"
        );
        println!(
            "  sky model --contract PATH --project PATH --operator PATH --state PATH --config PATH --request PATH [--native-profile PATH --deliver-native]"
        );
        println!("  sky tools --contract PATH --project PATH --operator PATH --state PATH");
        println!("  sky ui-host             (operator JSON config on stdin)");
        println!("  sky computer-host       (macOS AX; operator JSON config on stdin)");
        println!(
            "  sky runtime init --home ABS --stage ABS --journal ABS --language python|node|rust --output ABS [--allow-download]"
        );
        println!("  sky plan ... (operator-owned plan)");
        println!();
        println!("Callers seal task contracts and operator permissions.");
        println!("Gateway credential is read from a protected env var configured in client JSON.");
        println!("Normal model mode edits a prepared workspace.");
        println!("Native delivery requires separately configured admitted runtime.");
        println!();
        println!("See README.md and docs/PLATFORMS.md");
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
        let (contract_opt, project_opt, operator_opt, state_opt) =
            parse_subcommand_args(&args[1..]);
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

    if args.len() < 2 || (args[1] != "validate" && args[1] != "draft-validate" && args[1] != "seal")
    {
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
        JsonValue::Object(fields) => fields
            .iter()
            .find(|(k, _)| k == "schema_version")
            .map(|(_, v)| v),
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

#[path = "cli/delivery.rs"]
mod delivery;
#[path = "cli/input.rs"]
mod input;
#[path = "cli/output.rs"]
mod output;
#[path = "cli/run.rs"]
mod run;
use delivery::model_cli_run_delivery_backend;
