// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! First isolated stage of moving Sky's UI host from JavaScript to Rust.
//!
//! This module owns one decoding entry point plus a small owned data model.
//! [`decode_request`] validates one already-framed HTTP UI request and returns
//! the [`UiHostRequest`] the later Rust server acts on:
//!
//! ```text
//! pub fn decode_request(
//!     method: &str,
//!     path: &str,
//!     headers: &[(String, String)],
//!     body: &[u8],
//!     runtime_token: &str,
//!     bindings: &[SurfaceBinding],
//!     now_unix_seconds: u64,
//!     expires_at: u64,
//! ) -> Result<UiHostRequest, UiHostError>
//! ```
//!
//! The decoder is pure: no socket, no process, no SDK, no global state and no
//! side effect. It never executes a decoded action. The runtime token is an
//! input only and is not retained in any public type; decoded set-value text is
//! never logged. Every rejection is one of the closed [`UiHostError`] variants,
//! which carry a fixed code and HTTP status and never the token, the request
//! input, the path, the headers or a parser diagnostic.
//!
//! This stage deliberately diverges from the legacy JavaScript host in exactly
//! one place: it no longer rejects every raw backslash byte before parsing.
//! Valid JSON string escapes are accepted, including standard escapes,
//! Unicode escapes and surrogate pairs, and the decoded string is preserved
//! exactly without normalization. Escaped spelling of schema keys or
//! identifiers is accepted when the decoded value satisfies the same
//! schema/grammar. Escaped duplicate keys, unknown keys, foreign bindings,
//! malformed escapes, lone surrogates, invalid refs/revisions and runtime
//! tokens in decoded ref/value text remain denied. This is not a full JS SDK
//! migration; all other framing, authorization, binding, exact-schema,
//! expiry, safe-revision and byte-size constraints are unchanged.

use std::fmt;

use crate::json::JsonValue;

/// Largest integer JavaScript represents exactly; shared bound for
/// `expires_at` and for click/set-value revisions.
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Exact path of the UI endpoint.
pub const UI_PATH: &str = "/sky-ui";

/// Exact media type required for the request body.
pub const JSON_CONTENT_TYPE: &str = "application/json";

/// Maximum number of header pairs accepted in one frame.
pub const MAX_HEADER_PAIRS: usize = 64;

/// Maximum summed header-name plus header-value byte length for one frame.
pub const MAX_HEADER_BYTES: usize = 8_192;

/// Smallest accepted runtime-token byte length.
pub const TOKEN_MIN_BYTES: usize = 16;

/// Largest accepted runtime-token byte length.
pub const TOKEN_MAX_BYTES: usize = 128;

/// Smallest accepted host, surface or ref identifier byte length.
pub const IDENT_MIN_BYTES: usize = 1;

/// Largest accepted host, surface or ref identifier byte length.
pub const IDENT_MAX_BYTES: usize = 128;

/// Largest accepted `set_value` payload byte length.
pub const MAX_VALUE_BYTES: usize = 4_096;

/// Largest accepted exact request body byte length.
pub const MAX_BODY_BYTES: usize = 16_384;

/// Exact `Authorization` scheme prefix.
const BEARER_PREFIX: &str = "Bearer ";

/// Closed set of rejections; every variant has one fixed code and HTTP status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiHostError {
    /// Trusted token or binding configuration is unusable.
    BackendUnavailable,
    /// `Authorization` did not match the runtime token.
    PermissionDenied,
    /// A fully validated frame whose expiry has passed.
    Expired,
    /// Any other framing, header, body or action rejection.
    Denied,
}

impl UiHostError {
    /// Stable machine code for this rejection.
    pub fn code(self) -> &'static str {
        match self {
            UiHostError::BackendUnavailable => "UI_BACKEND_UNAVAILABLE",
            UiHostError::PermissionDenied => "UI_PERMISSION_DENIED",
            UiHostError::Expired => "UI_EXPIRED",
            UiHostError::Denied => "UI_DENIED",
        }
    }

    /// Fixed HTTP status the server answers with.
    pub fn status(self) -> u16 {
        match self {
            UiHostError::BackendUnavailable => 503,
            UiHostError::PermissionDenied => 403,
            UiHostError::Expired => 200,
            UiHostError::Denied => 403,
        }
    }
}

impl fmt::Display for UiHostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for UiHostError {}

/// Which configured UI surface a request is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    /// Browser surface.
    Browser,
    /// Computer (desktop or VM) surface.
    Computer,
}

impl SurfaceKind {
    /// Exact wire string for this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            SurfaceKind::Browser => "browser",
            SurfaceKind::Computer => "computer",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "browser" => Some(SurfaceKind::Browser),
            "computer" => Some(SurfaceKind::Computer),
            _ => None,
        }
    }
}

/// One trusted `host` + `surface` pair the UI host may act on.
///
/// Configuration is plain owned data; the decoder derives authority from this
/// list alone and never expands it from request input.
#[derive(Clone, PartialEq, Eq)]
pub struct SurfaceBinding {
    /// Surface family; at most one binding per family is accepted.
    pub kind: SurfaceKind,
    /// Validated host identifier.
    pub host: String,
    /// Validated surface identifier.
    pub surface: String,
}

impl SurfaceBinding {
    /// Builds a binding, rejecting identifiers outside the accepted grammar.
    ///
    /// Returns [`UiHostError::BackendUnavailable`] when `host` or `surface` is
    /// not a validated identifier.
    pub fn new(
        kind: SurfaceKind,
        host: impl Into<String>,
        surface: impl Into<String>,
    ) -> Result<Self, UiHostError> {
        let host = host.into();
        let surface = surface.into();
        if !valid_identifier(&host) || !valid_identifier(&surface) {
            return Err(UiHostError::BackendUnavailable);
        }
        Ok(SurfaceBinding {
            kind,
            host,
            surface,
        })
    }
}

/// Owned action decoded from a validated request.
///
/// No action is executed here; the server decides what to do next.
pub enum UiAction {
    /// Read-only observe; carries no revision, ref or value.
    Observe,
    /// Click `reference` at `revision`.
    Click {
        /// Canonical decimal revision, 1..=9007199254740991.
        revision: u64,
        /// Validated element reference.
        reference: String,
    },
    /// Set `value` on `reference` at `revision`.
    SetValue {
        /// Canonical decimal revision, 1..=9007199254740991.
        revision: u64,
        /// Validated element reference.
        reference: String,
        /// Text preserved exactly as decoded; never logged.
        value: String,
    },
}

/// A fully validated UI request.
///
/// The runtime token and the raw frame are not part of this type.
pub struct UiHostRequest {
    /// Configured surface kind the request is bound to.
    pub kind: SurfaceKind,
    /// Configured host identifier the request is bound to.
    pub host: String,
    /// Configured surface identifier the request is bound to.
    pub surface: String,
    /// Decoded action, validated but not executed.
    pub action: UiAction,
    /// Frame expiry echoed from the validated frame.
    pub expires_at: u64,
}

/// Validates one already-framed HTTP UI request and returns the owned request.
///
/// The decoder reads only its arguments and performs no I/O. Rejections follow
/// the existing host: unusable trusted configuration is
/// [`UiHostError::BackendUnavailable`], an `Authorization` mismatch is
/// [`UiHostError::PermissionDenied`], every other framing, header, body or
/// action problem is [`UiHostError::Denied`], and only a request that is valid
/// in every other respect may fail expiry as [`UiHostError::Expired`].
#[allow(clippy::too_many_arguments)]
pub fn decode_request(
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: &[u8],
    runtime_token: &str,
    bindings: &[SurfaceBinding],
    now_unix_seconds: u64,
    expires_at: u64,
) -> Result<UiHostRequest, UiHostError> {
    // Trusted configuration is validated before any request input is read.
    if !valid_token(runtime_token) || !valid_bindings(bindings, runtime_token) {
        return Err(UiHostError::BackendUnavailable);
    }

    // Expiry is trusted host configuration, like the runtime token and the
    // bindings: an out-of-range value means the host is misconfigured, so it
    // is a fixed backend-unavailable 503 and never an ordinary Denied.
    if expires_at == 0 || expires_at > MAX_SAFE_INTEGER {
        return Err(UiHostError::BackendUnavailable);
    }

    if method != "POST" || path != UI_PATH {
        return Err(UiHostError::Denied);
    }

    if headers.len() > MAX_HEADER_PAIRS {
        return Err(UiHostError::Denied);
    }
    let mut header_bytes = 0usize;
    for (name, value) in headers {
        header_bytes += name.len() + value.len();
    }
    if header_bytes > MAX_HEADER_BYTES {
        return Err(UiHostError::Denied);
    }

    let mut authorization: Option<&str> = None;
    let mut content_length: Option<&str> = None;
    let mut content_type: Option<&str> = None;
    for (name, value) in headers {
        if !valid_header_name(name) || !valid_header_value(value) {
            return Err(UiHostError::Denied);
        }
        match name.to_ascii_lowercase().as_str() {
            "authorization" => {
                if authorization.is_some() {
                    return Err(UiHostError::Denied);
                }
                authorization = Some(value);
            }
            "content-length" => {
                if content_length.is_some() {
                    return Err(UiHostError::Denied);
                }
                content_length = Some(value);
            }
            "content-type" => {
                if content_type.is_some() {
                    return Err(UiHostError::Denied);
                }
                content_type = Some(value);
            }
            "transfer-encoding" | "content-encoding" => return Err(UiHostError::Denied),
            _ => {}
        }
    }
    let authorization = authorization.ok_or(UiHostError::Denied)?;
    let content_length = content_length.ok_or(UiHostError::Denied)?;
    let content_type = content_type.ok_or(UiHostError::Denied)?;

    // Compare the entire expected "Bearer <token>" value in one fixed loop so
    // every byte is processed for equal-length candidates; the public scheme
    // prefix must not short-circuit the token comparison. Wrong-length
    // candidates are rejected early. This is a source-level fixed loop only,
    // not a compiler or hardware timing proof.
    let authorization_bytes = authorization.as_bytes();
    let expected = format!("{BEARER_PREFIX}{runtime_token}");
    let authorized = constant_time_eq(authorization_bytes, expected.as_bytes());
    if !authorized {
        return Err(UiHostError::PermissionDenied);
    }

    if content_type != JSON_CONTENT_TYPE {
        return Err(UiHostError::Denied);
    }

    let declared_length = canonical_positive_decimal(content_length).ok_or(UiHostError::Denied)?;
    if declared_length > MAX_BODY_BYTES as u64 || declared_length as usize != body.len() {
        return Err(UiHostError::Denied);
    }

    // Valid JSON escapes are accepted and decoded by the strict parser; decoded
    // strings are preserved exactly. This is the deliberate divergence from
    // the legacy host, which rejected every raw backslash byte.
    let text = std::str::from_utf8(body).map_err(|_| UiHostError::Denied)?;
    let document = crate::json::parse(text).map_err(|_| UiHostError::Denied)?;
    let fields = match document.as_object() {
        Some(fields) => fields,
        None => return Err(UiHostError::Denied),
    };

    let action_name = document
        .get("action")
        .and_then(JsonValue::as_str)
        .ok_or(UiHostError::Denied)?;
    let required: &[&str] = match action_name {
        "observe" => &["action", "kind", "host", "surface"],
        "click" => &["action", "kind", "host", "surface", "revision", "ref"],
        "set_value" => &[
            "action", "kind", "host", "surface", "revision", "ref", "value",
        ],
        _ => return Err(UiHostError::Denied),
    };
    if fields.len() != required.len() {
        return Err(UiHostError::Denied);
    }
    for (index, (key, _)) in fields.iter().enumerate() {
        if !required.contains(&key.as_str()) || fields[..index].iter().any(|(seen, _)| seen == key)
        {
            return Err(UiHostError::Denied);
        }
    }

    let kind = document
        .get("kind")
        .and_then(JsonValue::as_str)
        .ok_or(UiHostError::Denied)?;
    let host = document
        .get("host")
        .and_then(JsonValue::as_str)
        .ok_or(UiHostError::Denied)?;
    let surface = document
        .get("surface")
        .and_then(JsonValue::as_str)
        .ok_or(UiHostError::Denied)?;
    if !valid_identifier(host) || !valid_identifier(surface) {
        return Err(UiHostError::Denied);
    }
    let kind = SurfaceKind::parse(kind).ok_or(UiHostError::Denied)?;
    let bound = bindings
        .iter()
        .any(|binding| binding.kind == kind && binding.host == host && binding.surface == surface);
    if !bound {
        return Err(UiHostError::Denied);
    }

    let action = match action_name {
        "observe" => UiAction::Observe,
        "click" => UiAction::Click {
            revision: revision_field(&document)?,
            reference: reference_field(&document, runtime_token)?,
        },
        "set_value" => UiAction::SetValue {
            revision: revision_field(&document)?,
            reference: reference_field(&document, runtime_token)?,
            value: value_field(&document, runtime_token)?,
        },
        _ => return Err(UiHostError::Denied),
    };

    // Expiry is applied only after the whole frame, body and action are valid.
    if now_unix_seconds >= expires_at {
        return Err(UiHostError::Expired);
    }

    Ok(UiHostRequest {
        kind,
        host: host.to_string(),
        surface: surface.to_string(),
        action,
        expires_at,
    })
}

fn valid_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    (TOKEN_MIN_BYTES..=TOKEN_MAX_BYTES).contains(&bytes.len())
        && bytes.iter().all(|byte| is_token_byte(*byte))
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-')
}

fn valid_identifier(identifier: &str) -> bool {
    let bytes = identifier.as_bytes();
    (IDENT_MIN_BYTES..=IDENT_MAX_BYTES).contains(&bytes.len())
        && bytes.iter().all(|byte| is_identifier_byte(*byte))
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-')
}

fn valid_bindings(bindings: &[SurfaceBinding], runtime_token: &str) -> bool {
    if bindings.is_empty() || bindings.len() > 2 {
        return false;
    }
    let mut browser = false;
    let mut computer = false;
    for binding in bindings {
        if !valid_identifier(&binding.host) || !valid_identifier(&binding.surface) {
            return false;
        }
        if binding.host.contains(runtime_token) || binding.surface.contains(runtime_token) {
            return false;
        }
        match binding.kind {
            SurfaceKind::Browser => {
                if browser {
                    return false;
                }
                browser = true;
            }
            SurfaceKind::Computer => {
                if computer {
                    return false;
                }
                computer = true;
            }
        }
    }
    true
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_header_name_byte)
}

fn is_header_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn valid_header_value(value: &str) -> bool {
    // ASCII space (0x20) is allowed anywhere, including leading or trailing;
    // only other controls and non-ASCII bytes are rejected.
    value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

fn canonical_positive_decimal(lexeme: &str) -> Option<u64> {
    let bytes = lexeme.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    lexeme.parse::<u64>().ok()
}

fn revision_field(document: &JsonValue) -> Result<u64, UiHostError> {
    let lexeme = document
        .get("revision")
        .and_then(JsonValue::as_integer_lexeme)
        .ok_or(UiHostError::Denied)?;
    match canonical_positive_decimal(lexeme) {
        Some(revision) if revision <= MAX_SAFE_INTEGER => Ok(revision),
        _ => Err(UiHostError::Denied),
    }
}

fn reference_field(document: &JsonValue, runtime_token: &str) -> Result<String, UiHostError> {
    let reference = document
        .get("ref")
        .and_then(JsonValue::as_str)
        .ok_or(UiHostError::Denied)?;
    if !valid_identifier(reference) || reference.contains(runtime_token) {
        return Err(UiHostError::Denied);
    }
    Ok(reference.to_string())
}

fn value_field(document: &JsonValue, runtime_token: &str) -> Result<String, UiHostError> {
    let value = document
        .get("value")
        .and_then(JsonValue::as_str)
        .ok_or(UiHostError::Denied)?;
    if value.is_empty() || value.len() > MAX_VALUE_BYTES || value.contains(runtime_token) {
        return Err(UiHostError::Denied);
    }
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef";
    const NOW: u64 = 1_000;
    const EXPIRES: u64 = 2_000;

    fn bindings() -> Vec<SurfaceBinding> {
        vec![
            SurfaceBinding {
                kind: SurfaceKind::Browser,
                host: "desk".to_string(),
                surface: "main".to_string(),
            },
            SurfaceBinding {
                kind: SurfaceKind::Computer,
                host: "box-1".to_string(),
                surface: "root".to_string(),
            },
        ]
    }

    fn header(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    fn headers_len(body_len: usize) -> Vec<(String, String)> {
        vec![
            header("Authorization", &format!("Bearer {TOKEN}")),
            header("Content-Type", JSON_CONTENT_TYPE),
            header("Content-Length", &body_len.to_string()),
        ]
    }

    fn headers_for(body: &str) -> Vec<(String, String)> {
        headers_len(body.len())
    }

    fn set_header(headers: &mut [(String, String)], name: &str, value: &str) {
        for (key, existing) in headers.iter_mut() {
            if key == name {
                *existing = value.to_string();
            }
        }
    }

    fn run_with(body: &[u8], headers: &[(String, String)]) -> Result<UiHostRequest, UiHostError> {
        decode_request(
            "POST",
            UI_PATH,
            headers,
            body,
            TOKEN,
            &bindings(),
            NOW,
            EXPIRES,
        )
    }

    fn run(body: &str) -> Result<UiHostRequest, UiHostError> {
        run_with(body.as_bytes(), &headers_for(body))
    }

    fn observe_body() -> &'static str {
        r#"{"action":"observe","kind":"browser","host":"desk","surface":"main"}"#
    }

    #[test]
    fn accepts_observe_and_reports_the_configured_binding() {
        let request = run(observe_body()).unwrap();
        assert_eq!(request.kind, SurfaceKind::Browser);
        assert_eq!(request.kind.as_str(), "browser");
        assert_eq!(request.host, "desk");
        assert_eq!(request.surface, "main");
        assert_eq!(request.expires_at, EXPIRES);
        assert!(matches!(request.action, UiAction::Observe));
    }

    #[test]
    fn accepts_click_on_the_largest_safe_revision() {
        let body = r#"{"action":"click","kind":"computer","host":"box-1","surface":"root","revision":9007199254740991,"ref":"btn.ok"}"#;
        let request = run(body).unwrap();
        assert_eq!(request.host, "box-1");
        match request.action {
            UiAction::Click {
                revision,
                reference,
            } => {
                assert_eq!(revision, MAX_SAFE_INTEGER);
                assert_eq!(reference, "btn.ok");
            }
            _ => panic!("expected a click action"),
        }
    }

    #[test]
    fn accepts_set_value_and_preserves_text_exactly() {
        let body = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"hello  world"}"#;
        let request = run(body).unwrap();
        match request.action {
            UiAction::SetValue {
                revision,
                reference,
                value,
            } => {
                assert_eq!(revision, 7);
                assert_eq!(reference, "field.name");
                assert_eq!(value, "hello  world");
            }
            _ => panic!("expected a set_value action"),
        }
    }

    #[test]
    fn set_value_length_boundaries_hold() {
        let accepted = "b".repeat(MAX_VALUE_BYTES);
        let body = format!(
            r#"{{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"{accepted}"}}"#
        );
        assert!(
            run(&body).is_ok(),
            "MAX_VALUE_BYTES of value text is accepted"
        );

        let rejected = "b".repeat(MAX_VALUE_BYTES + 1);
        let body = format!(
            r#"{{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"{rejected}"}}"#
        );
        assert_eq!(run(&body).err(), Some(UiHostError::Denied));

        let empty = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":""}"#;
        assert_eq!(run(empty).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn rejects_set_value_carrying_the_runtime_token() {
        let body = format!(
            r#"{{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"copy {TOKEN} here"}}"#
        );
        assert_eq!(run(&body).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn rejects_wrong_and_malformed_authorization() {
        let body = observe_body();
        let mut headers = headers_for(body);

        set_header(&mut headers, "Authorization", "Bearer 0123456789abcdeF");
        assert_eq!(
            run_with(body.as_bytes(), &headers).err(),
            Some(UiHostError::PermissionDenied)
        );

        set_header(&mut headers, "Authorization", "Bearer 0123456789abcdef ");
        assert_eq!(
            run_with(body.as_bytes(), &headers).err(),
            Some(UiHostError::PermissionDenied)
        );

        set_header(&mut headers, "Authorization", "Basic 0123456789abcdef");
        assert_eq!(
            run_with(body.as_bytes(), &headers).err(),
            Some(UiHostError::PermissionDenied)
        );

        set_header(&mut headers, "Authorization", "Bearer 0123456789abcdef\n");
        assert_eq!(
            run_with(body.as_bytes(), &headers).err(),
            Some(UiHostError::Denied)
        );

        set_header(&mut headers, "Authorization", "");
        assert_eq!(
            run_with(body.as_bytes(), &headers).err(),
            Some(UiHostError::PermissionDenied)
        );
    }

    #[test]
    fn rejects_wrong_method_wrong_path_and_duplicate_singletons() {
        let body = observe_body();
        let headers = headers_for(body);

        assert_eq!(
            decode_request(
                "GET",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &bindings(),
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::Denied)
        );
        assert_eq!(
            decode_request(
                "POST",
                "/sky-ui/",
                &headers,
                body.as_bytes(),
                TOKEN,
                &bindings(),
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::Denied)
        );

        for name in ["Authorization", "Content-Length", "Content-Type"] {
            let mut duplicated = headers.clone();
            let value = duplicated
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap();
            duplicated.push(header(name, &value));
            assert_eq!(
                run_with(body.as_bytes(), &duplicated).err(),
                Some(UiHostError::Denied),
                "duplicate {name}"
            );
        }
    }

    #[test]
    fn rejects_transfer_and_content_encoding_headers() {
        let body = observe_body();
        for name in [
            "Transfer-Encoding",
            "transfer-encoding",
            "Content-Encoding",
            "content-encoding",
        ] {
            for value in ["", "chunked", "identity"] {
                let mut headers = headers_for(body);
                headers.push(header(name, value));
                assert_eq!(
                    run_with(body.as_bytes(), &headers).err(),
                    Some(UiHostError::Denied),
                    "{name}: {value}"
                );
            }
        }
    }

    #[test]
    fn rejects_missing_or_non_canonical_content_headers() {
        let body = observe_body();

        let mut missing = headers_for(body);
        missing.retain(|(key, _)| key != "Content-Type");
        assert_eq!(
            run_with(body.as_bytes(), &missing).err(),
            Some(UiHostError::Denied)
        );

        let mut wrong_type = headers_for(body);
        set_header(
            &mut wrong_type,
            "Content-Type",
            "application/json; charset=utf-8",
        );
        assert_eq!(
            run_with(body.as_bytes(), &wrong_type).err(),
            Some(UiHostError::Denied)
        );

        for bad in ["0", "07", "+7", "-1", "1e3", "1.0", "68a", "1 "] {
            let mut headers = headers_for(body);
            set_header(&mut headers, "Content-Length", bad);
            assert_eq!(
                run_with(body.as_bytes(), &headers).err(),
                Some(UiHostError::Denied),
                "content-length {bad}"
            );
        }

        let mut mismatched = headers_for(body);
        set_header(&mut mismatched, "Content-Length", "67");
        assert_eq!(
            run_with(body.as_bytes(), &mismatched).err(),
            Some(UiHostError::Denied)
        );
    }

    #[test]
    fn header_pair_budget_is_exact() {
        let body = observe_body();
        let mut headers = headers_for(body);
        while headers.len() < MAX_HEADER_PAIRS {
            headers.push(header(&format!("X-Pad-{}", headers.len()), "1"));
        }
        assert_eq!(headers.len(), MAX_HEADER_PAIRS);
        assert!(
            run_with(body.as_bytes(), &headers).is_ok(),
            "64 header pairs are accepted"
        );

        headers.push(header("X-Over", "1"));
        assert_eq!(
            run_with(body.as_bytes(), &headers).err(),
            Some(UiHostError::Denied)
        );
    }

    #[test]
    fn header_byte_budget_is_exact() {
        let body = observe_body();
        let mut headers = headers_for(body);
        let used: usize = headers
            .iter()
            .map(|(name, value)| name.len() + value.len())
            .sum();
        let name = "X-Pad";
        let filler = MAX_HEADER_BYTES - used - name.len();
        headers.push(header(name, &"c".repeat(filler)));
        assert!(
            run_with(body.as_bytes(), &headers).is_ok(),
            "exactly MAX_HEADER_BYTES is accepted"
        );

        headers.last_mut().unwrap().1.push('c');
        assert_eq!(
            run_with(body.as_bytes(), &headers).err(),
            Some(UiHostError::Denied)
        );
    }

    #[test]
    fn rejects_hostile_header_syntax_and_accepts_inner_spaces() {
        let body = observe_body();
        for (name, value) in [
            ("Bad Name", "x"),
            (" Host", "x"),
            ("Host ", "x"),
            ("X-Cr", "a\rb"),
            ("X-Lf", "a\nb"),
            ("X-Ctl", "a\u{7}b"),
            ("X-High", "caf\u{e9}"),
        ] {
            let mut headers = headers_for(body);
            headers.push(header(name, value));
            assert_eq!(
                run_with(body.as_bytes(), &headers).err(),
                Some(UiHostError::Denied),
                "header {name:?}"
            );
        }

        let mut spaced = headers_for(body);
        spaced.push(header("X-Trace", "a normal framed value"));
        assert!(run_with(body.as_bytes(), &spaced).is_ok());
    }

    #[test]
    fn accepts_escaped_newline_and_preserves_decoded_text() {
        let body = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"line\nbreak"}"#;
        let request = run(body).unwrap();
        match request.action {
            UiAction::SetValue { value, .. } => assert_eq!(value, "line\nbreak"),
            _ => panic!("expected a set_value action"),
        }
    }

    #[test]
    fn accepts_standard_escapes_and_preserves_decoded_text() {
        let body = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"quote:\" slash:\/ backslash:\\ tab:\t crlf:\r\n end"}"#;
        let request = run(body).unwrap();
        match request.action {
            UiAction::SetValue { value, .. } => {
                assert_eq!(value, "quote:\" slash:/ backslash:\\ tab:\t crlf:\r\n end");
            }
            _ => panic!("expected a set_value action"),
        }
    }

    #[test]
    fn accepts_unicode_escape_and_surrogate_pair() {
        let body = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"caf\u00e9 \ud83d\ude00"}"#;
        let request = run(body).unwrap();
        match request.action {
            UiAction::SetValue { value, .. } => assert_eq!(value, "caf\u{e9} \u{1f600}"),
            _ => panic!("expected a set_value action"),
        }
    }

    #[test]
    fn accepts_escaped_known_schema_keys() {
        let body =
            r#"{"act\u0069on":"observe","kind":"browser","host":"desk","surf\u0061ce":"main"}"#;
        let request = run(body).unwrap();
        assert!(matches!(request.action, UiAction::Observe));
    }

    #[test]
    fn rejects_escaped_duplicate_schema_key() {
        let body = r#"{"action":"observe","kind":"browser","host":"desk","surf\u0061ce":"main","surface":"main"}"#;
        assert_eq!(run(body).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn rejects_escaped_runtime_token_in_decoded_ref_or_value() {
        let value_body = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"copy \u0030\u0031\u0032\u0033\u0034\u0035\u0036\u0037\u0038\u0039\u0061\u0062\u0063\u0064\u0065\u0066 here"}"#;
        assert_eq!(run(value_body).err(), Some(UiHostError::Denied));

        let ref_body = r#"{"action":"click","kind":"browser","host":"desk","surface":"main","revision":1,"ref":"0123456789abcde\u0066"}"#;
        assert_eq!(run(ref_body).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn rejects_malformed_escape_and_lone_surrogate() {
        let malformed = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"bad \q escape"}"#;
        assert_eq!(run(malformed).err(), Some(UiHostError::Denied));

        let lone = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"\ud800"}"#;
        assert_eq!(run(lone).err(), Some(UiHostError::Denied));

        let high_then_plain = r#"{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"\ud800\u0041"}"#;
        assert_eq!(run(high_then_plain).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn decoded_utf8_value_byte_limits_hold() {
        let at_limit = "\\u00e9".repeat(MAX_VALUE_BYTES / 2);
        let body = format!(
            r#"{{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"{at_limit}"}}"#
        );
        assert!(
            run(&body).is_ok(),
            "MAX_VALUE_BYTES decoded UTF-8 is accepted"
        );

        let over_limit = format!("{at_limit}x");
        let body = format!(
            r#"{{"action":"set_value","kind":"browser","host":"desk","surface":"main","revision":7,"ref":"field.name","value":"{over_limit}"}}"#
        );
        assert_eq!(run(&body).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn rejects_non_utf8_and_non_object_bodies() {
        let bytes: &[u8] = &[0x7b, 0xff, 0x7d];
        let headers = headers_len(bytes.len());
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                bytes,
                TOKEN,
                &bindings(),
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::Denied)
        );

        for body in [
            "[]",
            "\"observe\"",
            "null",
            "42",
            "{}",
            "{\"action\":\"observe\"}",
        ] {
            assert_eq!(run(body).err(), Some(UiHostError::Denied), "body {body}");
        }
    }

    #[test]
    fn rejects_unknown_duplicate_and_nested_keys() {
        let extra =
            r#"{"action":"observe","kind":"browser","host":"desk","surface":"main","ref":"btn"}"#;
        assert_eq!(run(extra).err(), Some(UiHostError::Denied));

        let duplicate = r#"{"action":"observe","kind":"browser","host":"desk","surface":"main","surface":"main"}"#;
        assert_eq!(run(duplicate).err(), Some(UiHostError::Denied));

        let nested =
            r#"{"action":"observe","kind":"browser","host":"desk","surface":{"name":"main"}}"#;
        assert_eq!(run(nested).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn rejects_foreign_and_unknown_identities() {
        for body in [
            r#"{"action":"observe","kind":"browser","host":"desk","surface":"other"}"#,
            r#"{"action":"observe","kind":"browser","host":"other","surface":"main"}"#,
            r#"{"action":"observe","kind":"computer","host":"desk","surface":"main"}"#,
            r#"{"action":"observe","kind":"terminal","host":"desk","surface":"main"}"#,
            r#"{"action":"delete","kind":"browser","host":"desk","surface":"main"}"#,
        ] {
            assert_eq!(run(body).err(), Some(UiHostError::Denied), "body {body}");
        }
    }

    #[test]
    fn rejects_non_canonical_revision_and_ref_values() {
        for revision in [
            "0",
            "-1",
            "1.5",
            "1e3",
            "007",
            "9007199254740992",
            "\"7\"",
            "null",
            "true",
        ] {
            let body = format!(
                r#"{{"action":"click","kind":"browser","host":"desk","surface":"main","revision":{revision},"ref":"btn.ok"}}"#
            );
            assert_eq!(
                run(&body).err(),
                Some(UiHostError::Denied),
                "revision {revision}"
            );
        }

        for reference in ["", "btn ok", "btn/ok", "caf\u{e9}", "btn\"ok"] {
            let body = format!(
                r#"{{"action":"click","kind":"browser","host":"desk","surface":"main","revision":1,"ref":"{reference}"}}"#
            );
            assert_eq!(
                run(&body).err(),
                Some(UiHostError::Denied),
                "ref {reference}"
            );
        }

        let long_ref = "d".repeat(IDENT_MAX_BYTES + 1);
        let body = format!(
            r#"{{"action":"click","kind":"browser","host":"desk","surface":"main","revision":1,"ref":"{long_ref}"}}"#
        );
        assert_eq!(run(&body).err(), Some(UiHostError::Denied));

        let numeric_ref = r#"{"action":"click","kind":"browser","host":"desk","surface":"main","revision":1,"ref":7}"#;
        assert_eq!(run(numeric_ref).err(), Some(UiHostError::Denied));

        let numeric_action = r#"{"action":7,"kind":"browser","host":"desk","surface":"main"}"#;
        assert_eq!(run(numeric_action).err(), Some(UiHostError::Denied));
    }

    #[test]
    fn expiry_is_checked_only_after_every_other_validation() {
        let body = observe_body();
        let headers = headers_for(body);

        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &bindings(),
                EXPIRES,
                EXPIRES
            )
            .err(),
            Some(UiHostError::Expired)
        );
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &bindings(),
                EXPIRES + 1,
                EXPIRES
            )
            .err(),
            Some(UiHostError::Expired)
        );
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &bindings(),
                EXPIRES - 1,
                EXPIRES
            )
            .err(),
            None
        );

        let broken = "not json";
        let broken_headers = headers_for(broken);
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &broken_headers,
                broken.as_bytes(),
                TOKEN,
                &bindings(),
                EXPIRES,
                EXPIRES
            )
            .err(),
            Some(UiHostError::Denied)
        );

        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &bindings(),
                0,
                0
            )
            .err(),
            Some(UiHostError::BackendUnavailable)
        );
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &bindings(),
                NOW,
                MAX_SAFE_INTEGER + 1
            )
            .err(),
            Some(UiHostError::BackendUnavailable)
        );
    }

    #[test]
    fn rejects_invalid_trusted_configuration() {
        let body = observe_body();
        let headers = headers_for(body);

        for token in ["short", "0123456789abcde", "0123456789abcdef!"] {
            assert_eq!(
                decode_request(
                    "POST",
                    UI_PATH,
                    &headers,
                    body.as_bytes(),
                    token,
                    &bindings(),
                    NOW,
                    EXPIRES
                )
                .err(),
                Some(UiHostError::BackendUnavailable),
                "token {token}"
            );
        }

        let long_token = "a".repeat(TOKEN_MAX_BYTES + 1);
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                &long_token,
                &bindings(),
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::BackendUnavailable)
        );

        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &[],
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::BackendUnavailable)
        );

        let three = vec![
            SurfaceBinding {
                kind: SurfaceKind::Browser,
                host: "desk".to_string(),
                surface: "main".to_string(),
            },
            SurfaceBinding {
                kind: SurfaceKind::Computer,
                host: "box-1".to_string(),
                surface: "root".to_string(),
            },
            SurfaceBinding {
                kind: SurfaceKind::Computer,
                host: "box-2".to_string(),
                surface: "root".to_string(),
            },
        ];
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &three,
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::BackendUnavailable)
        );

        let two_browsers = vec![
            SurfaceBinding {
                kind: SurfaceKind::Browser,
                host: "desk".to_string(),
                surface: "main".to_string(),
            },
            SurfaceBinding {
                kind: SurfaceKind::Browser,
                host: "desk-2".to_string(),
                surface: "main".to_string(),
            },
        ];
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &two_browsers,
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::BackendUnavailable)
        );

        let bad_identifier = vec![SurfaceBinding {
            kind: SurfaceKind::Browser,
            host: "bad host".to_string(),
            surface: "main".to_string(),
        }];
        assert_eq!(
            decode_request(
                "POST",
                UI_PATH,
                &headers,
                body.as_bytes(),
                TOKEN,
                &bad_identifier,
                NOW,
                EXPIRES
            )
            .err(),
            Some(UiHostError::BackendUnavailable)
        );

        assert!(SurfaceBinding::new(SurfaceKind::Browser, "desk", "main").is_ok());
        assert!(matches!(
            SurfaceBinding::new(SurfaceKind::Browser, "bad host", "main"),
            Err(UiHostError::BackendUnavailable)
        ));
    }

    #[test]
    fn error_surface_is_closed_and_fixed() {
        assert_eq!(
            UiHostError::BackendUnavailable.code(),
            "UI_BACKEND_UNAVAILABLE"
        );
        assert_eq!(UiHostError::BackendUnavailable.status(), 503);
        assert_eq!(UiHostError::PermissionDenied.code(), "UI_PERMISSION_DENIED");
        assert_eq!(UiHostError::PermissionDenied.status(), 403);
        assert_eq!(UiHostError::Denied.code(), "UI_DENIED");
        assert_eq!(UiHostError::Denied.status(), 403);
        assert_eq!(UiHostError::Expired.code(), "UI_EXPIRED");
        assert_eq!(UiHostError::Expired.status(), 200);
        assert_eq!(UiHostError::Expired.to_string(), "UI_EXPIRED");
    }
}
