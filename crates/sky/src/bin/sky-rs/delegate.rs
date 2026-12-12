// SPDX-License-Identifier: MPL-2.0
//! One-shot client for callers that already know the full delegation scope.
use super::{Opts, print_json, session_mcp, util};
use sky::{json::JsonValue, mcp_server::rpc::MAX_MESSAGE_BYTES};
use std::io::{self, Read};
use std::path::Path;

fn read_request(input: impl Read) -> Result<JsonValue, String> {
    let mut text = String::new();
    input
        .take(MAX_MESSAGE_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "Cannot read UTF-8 request from stdin")?;
    if text.len() > MAX_MESSAGE_BYTES {
        return Err("Request exceeds the MCP frame limit".into());
    }
    util::parse_json(&text)
}

pub(super) fn run(base: &Path, opts: &Opts) -> Result<i32, String> {
    let args = match opts
        .one("request")
        .ok_or("delegate requires --request FILE or -")?
    {
        "-" => read_request(io::stdin().lock())?,
        file => util::read_json(Path::new(file), MAX_MESSAGE_BYTES)?,
    };
    if args.as_object().is_none() {
        return Err("Expected a sky_delegate arguments object".into());
    }
    let receipt = session_mcp::delegate(base, args)?;
    let success = util::get_str(&receipt, "state") == Some("SUCCEEDED");
    print_json(&receipt);
    Ok(if success { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdin_rejects_duplicate_fields_invalid_utf8_and_oversize_input() {
        assert!(read_request(br#"{"task":"a","task":"b"}"#.as_slice()).is_err());
        assert!(read_request(&[0xff][..]).is_err());
        let padded = format!("{{}}{}", " ".repeat(MAX_MESSAGE_BYTES));
        assert!(read_request(padded.as_bytes()).is_err());
    }
}
