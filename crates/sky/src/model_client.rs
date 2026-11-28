// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const ERR_MODEL_AUTH_ERROR: &str = "MODEL_AUTH_ERROR";
pub const ERR_MODEL_RATE_LIMITED: &str = "MODEL_RATE_LIMITED";
pub const ERR_MODEL_PROVIDER_UNAVAILABLE: &str = "MODEL_PROVIDER_UNAVAILABLE";
pub const ERR_MODEL_HTTP_ERROR: &str = "MODEL_HTTP_ERROR";
pub const ERR_MODEL_PROVIDER_ERROR: &str = "MODEL_PROVIDER_ERROR";

fn protocol_failure(stage: &str, reason: &str) -> String {
    // Decoder errors are symbolic codes. Keep raw response text out of the receipt.
    let reason = if !reason.is_empty() && reason.len() <= 64
        && reason.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
        reason
    } else {
        "UNKNOWN"
    };
    eprintln!("{{\"event\":\"model_protocol_failure\",\"stage\":\"{stage}\",\"reason\":\"{reason}\"}}");
    ERR_PROTOCOL_ERROR.to_string()
}

fn map_stream_turn_error(error: &str) -> String {
    if error == "MODEL_ERROR" {
        ERR_MODEL_PROVIDER_ERROR.to_string()
    } else {
        protocol_failure("stream_event", error)
    }
}

fn map_http_decode_error(decoder: &crate::http_body::Decoder, error: &str) -> String {
    // status() is set before header validation. Only HTTP_STATUS_ERROR proves
    // that the status line, headers and declared framing passed that validation.
    if error != crate::http_body::HTTP_STATUS_ERROR {
        return protocol_failure("http_framing", error);
    }
    match decoder.status() {
        Some(401 | 403) => ERR_MODEL_AUTH_ERROR,
        Some(429) => ERR_MODEL_RATE_LIMITED,
        Some(500..=599) => ERR_MODEL_PROVIDER_UNAVAILABLE,
        Some(100..=199 | 201..=499) => ERR_MODEL_HTTP_ERROR,
        _ => ERR_PROTOCOL_ERROR,
    }.to_string()
}
 use std::cmp::Ordering as CmpOrdering;
use std::io::{Read,Write};use std::net::{SocketAddr,TcpStream};use std::sync::atomic::{AtomicBool,Ordering};use std::time::{Duration,Instant};use crate::http_body;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Deadline {
    At(Instant),
    Unlimited,
}

impl Deadline {
    pub fn after_millis(ms: u64) -> Option<Deadline> {
        if ms == 0 {
            Some(Deadline::Unlimited)
        } else {
            Instant::now().checked_add(Duration::from_millis(ms)).map(Deadline::At)
        }
    }

    pub fn after_secs(seconds: u64) -> Option<Deadline> {
        if seconds == 0 {
            Some(Deadline::Unlimited)
        } else {
            Instant::now().checked_add(Duration::from_secs(seconds)).map(Deadline::At)
        }
    }

    pub fn min(self, other: impl Into<Deadline>) -> Deadline {
        let other = other.into();
        match (self, other) {
            (Deadline::Unlimited, o) => o,
            (s, Deadline::Unlimited) => s,
            (Deadline::At(a), Deadline::At(b)) => Deadline::At(std::cmp::min(a, b)),
        }
    }
}

impl From<Instant> for Deadline {
    fn from(instant: Instant) -> Self {
        Deadline::At(instant)
    }
}

impl PartialEq<Instant> for Deadline {
    fn eq(&self, other: &Instant) -> bool {
        match self {
            Deadline::At(inst) => inst == other,
            Deadline::Unlimited => false,
        }
    }
}

impl PartialEq<Deadline> for Instant {
    fn eq(&self, other: &Deadline) -> bool {
        other == self
    }
}

impl PartialOrd<Instant> for Deadline {
    fn partial_cmp(&self, other: &Instant) -> Option<CmpOrdering> {
        match self {
            Deadline::At(inst) => inst.partial_cmp(other),
            Deadline::Unlimited => Some(CmpOrdering::Greater),
        }
    }
}

impl PartialOrd<Deadline> for Instant {
    fn partial_cmp(&self, other: &Deadline) -> Option<CmpOrdering> {
        match other {
            Deadline::At(inst) => self.partial_cmp(inst),
            Deadline::Unlimited => Some(CmpOrdering::Less),
        }
    }
}
use crate::json::{JsonValue,Parser};use crate::sse;use crate::stream_turn::{self,Assembler,Turn};pub const ERR_INVALID_CONFIG:&str = "INVALID_CONFIG";pub const ERR_INVALID_ARGUMENT:&str = "INVALID_ARGUMENT";pub const ERR_MISSING_CREDENTIAL:&str = "MISSING_CREDENTIAL";pub const ERR_INVALID_CREDENTIAL:&str = "INVALID_CREDENTIAL";pub const ERR_REQUEST_OVERSIZE:&str = "REQUEST_OVERSIZE";pub const ERR_SECRET_LEAK:&str = "SECRET_LEAK";pub const ERR_CANCELLED:&str = "CANCELLED";pub const ERR_DEADLINE_EXCEEDED:&str = "DEADLINE_EXCEEDED";pub const ERR_NETWORK_ERROR:&str = "NETWORK_ERROR";pub const ERR_PROTOCOL_ERROR:&str = "PROTOCOL_ERROR";pub struct Config{base_url:String,port:u16,model:String,api_key_env:String,max_output_tokens:u64,reasoning_effort:Option<String>,reasoning_routing:crate::reasoning_routing::Mode,reasoning_profile:Option<crate::reasoning_routing::Profile>,economy:crate::model_economy::Policy,}impl Config{pub fn parse(text:&str)-> Result<Config,String>{let json = Parser::new(text).map_err(|_| ERR_INVALID_CONFIG.to_string())? .parse().map_err(|_| ERR_INVALID_CONFIG.to_string())?;let obj = json.as_object().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;let mut base_url_val:Option<&str> = None;let mut model_val:Option<&str> = None;let mut api_key_env_val:Option<&str> = None;let mut max_output_tokens_val:Option<u64> = None;let mut reasoning_effort_val:Option<&str> = None;let mut economy_val = None;let mut routing_val=None;let mut profile_val=None;for(k,v)in obj{match k.as_str(){"reasoning_routing"=>{if routing_val.is_some(){return Err(ERR_INVALID_CONFIG.into());}routing_val=Some(crate::reasoning_routing::Mode::parse(v).map_err(str::to_string)?);},"reasoning_profile"=>{if profile_val.is_some(){return Err(ERR_INVALID_CONFIG.into());}profile_val=Some(crate::reasoning_routing::Profile::parse(v).map_err(str::to_string)?);},"economy" => { if economy_val.is_some() { return Err(ERR_INVALID_CONFIG.into()); } economy_val = Some(crate::model_economy::Policy::parse(v).map_err(str::to_string)?); },"base_url" =>{let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;base_url_val = Some(s);}"model" =>{let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;model_val = Some(s);}"api_key_env" =>{let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;api_key_env_val = Some(s);}"max_output_tokens" =>{ let lex = v.as_integer_lexeme().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;if lex.starts_with('+')|| lex.starts_with('-')||(lex.starts_with('0')&& lex.len()> 1){return Err(ERR_INVALID_CONFIG.to_string());}let num = lex.parse::<u64>().map_err(|_| ERR_INVALID_CONFIG.to_string())?;if num == 0 || num > 12000{return Err(ERR_INVALID_CONFIG.to_string());}max_output_tokens_val = Some(num);}"reasoning_effort" =>{let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;if s != "none" && s != "minimal" && s != "low" && s != "medium" && s != "high" && s != "xhigh" && s != "max"{return Err(ERR_INVALID_CONFIG.to_string());}reasoning_effort_val = Some(s);}_ =>{ return Err(ERR_INVALID_CONFIG.to_string());}}}let base_url_str = base_url_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;let model_str = model_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;let api_key_env_str = api_key_env_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;let max_output_tokens = max_output_tokens_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?; let prefix = "http://127.0.0.1:";let suffix = "/v1";if !base_url_str.starts_with(prefix)|| !base_url_str.ends_with(suffix){return Err(ERR_INVALID_CONFIG.to_string());}let port_part = &base_url_str[prefix.len()..base_url_str.len()- suffix.len()];if port_part.is_empty()||(port_part.starts_with('0')&& port_part.len()> 1){return Err(ERR_INVALID_CONFIG.to_string());}if !port_part.chars().all(|c| c.is_ascii_digit()){return Err(ERR_INVALID_CONFIG.to_string());}let port = port_part.parse::<u16>().map_err(|_| ERR_INVALID_CONFIG.to_string())?;if port == 0{return Err(ERR_INVALID_CONFIG.to_string());} if model_str.is_empty()|| model_str.len()> 128{return Err(ERR_INVALID_CONFIG.to_string());}for c in model_str.chars(){if !c.is_ascii_alphanumeric()&& c != '_' && c != '.' && c != '/' && c != ':' && c != '-'{return Err(ERR_INVALID_CONFIG.to_string());}} if api_key_env_str.is_empty()|| api_key_env_str.len()> 64{return Err(ERR_INVALID_CONFIG.to_string());}let mut chars = api_key_env_str.chars();let first = chars.next().unwrap();if !first.is_ascii_uppercase(){return Err(ERR_INVALID_CONFIG.to_string());}for c in chars{if !c.is_ascii_uppercase()&& !c.is_ascii_digit()&& c != '_'{return Err(ERR_INVALID_CONFIG.to_string());}}let reasoning_routing=routing_val.unwrap_or_default();if reasoning_routing!=crate::reasoning_routing::Mode::Fixed && profile_val.is_none(){return Err(ERR_INVALID_CONFIG.into());}Ok(Config{reasoning_routing,reasoning_profile:profile_val,base_url:base_url_str.to_string(),port,model:model_str.to_string(),api_key_env:api_key_env_str.to_string(),max_output_tokens,reasoning_effort:reasoning_effort_val.map(|s| s.to_string()),economy:economy_val.unwrap_or_default(),})}pub fn model(&self)-> &str{&self.model}}pub struct Client{config:Config,api_key:String,}impl Client{pub(crate) fn economy(&self) -> &crate::model_economy::Policy { &self.config.economy } pub fn open(config:Config)-> Result<Client,String>{let key = std::env::var(&config.api_key_env).map_err(|_| ERR_MISSING_CREDENTIAL.to_string())?;if key.is_empty()|| key.len()> 4096{return Err(ERR_INVALID_CREDENTIAL.to_string());} for b in key.bytes(){let is_token_char =(b >= b'A' && b <= b'Z')||(b >= b'a' && b <= b'z')||(b >= b'0' && b <= b'9')|| b == b'-' || b == b'.' || b == b'_' || b == b'~' || b == b'+' || b == b'/' || b == b'=';if !is_token_char{return Err(ERR_INVALID_CREDENTIAL.to_string());}}Ok(Client{config,api_key:key,})}pub fn complete(&self,messages:&JsonValue,tools:&JsonValue,deadline:impl Into<Deadline>,cancel:&AtomicBool,)-> Result<Turn,String>{self.complete_with_reasoning_history(messages,tools,messages,deadline,cancel)}pub fn complete_with_reasoning_history(&self,messages:&JsonValue,tools:&JsonValue,reasoning_history:&JsonValue,deadline:impl Into<Deadline>,cancel:&AtomicBool,)-> Result<Turn,String>{
    let mut rejected = None;
    self.complete_with_rejected_json(messages, tools, reasoning_history, deadline, cancel, &mut rejected)
        .map_err(|error| if matches!(error.as_str(), crate::tool_json_recovery::INVALID_TOOL_JSON | crate::tool_json_recovery::INVALID_COMPLETE_POSITION) { ERR_PROTOCOL_ERROR.to_string() } else { error })
}
pub(crate) fn complete_with_rejected_json(&self,messages:&JsonValue,tools:&JsonValue,reasoning_history:&JsonValue,deadline:impl Into<Deadline>,cancel:&AtomicBool,rejected:&mut Option<crate::tool_json_recovery::RejectedTurn>)-> Result<Turn,String>{
*rejected = None;
let deadline = deadline.into();check_cancel_and_deadline(cancel,deadline)?; let msgs_arr = messages.as_array().ok_or_else(|| ERR_INVALID_ARGUMENT.to_string())?;if msgs_arr.is_empty(){return Err(ERR_INVALID_ARGUMENT.to_string());}let _tools_arr = tools.as_array().ok_or_else(|| ERR_INVALID_ARGUMENT.to_string())?;   let (requested_effort,routing_rule)=crate::reasoning_routing::choose(self.config.reasoning_routing,self.config.reasoning_effort.as_deref(),reasoning_history);let resolved=crate::reasoning_routing::resolve(requested_effort,self.config.reasoning_profile.as_ref());let effective_effort=resolved.effort;/*R0_BEGIN*/
    validate_request_input(&self.config.model, messages, tools, self.config.max_output_tokens, effective_effort, &self.api_key)?;
/*R0_END*/  let mut root_fields:Vec<(String,JsonValue)> = Vec::new();root_fields.push(("model".to_string(),JsonValue::String(self.config.model.clone())));root_fields.push(("messages".to_string(),messages.clone()));root_fields.push(("tools".to_string(),tools.clone()));root_fields.push(("stream".to_string(),JsonValue::Bool(true)));let mut stream_options:Vec<(String,JsonValue)> = Vec::new();stream_options.push(("include_usage".to_string(),JsonValue::Bool(true)));root_fields.push(("stream_options".to_string(),JsonValue::Object(stream_options)));root_fields.push(("max_tokens".to_string(),JsonValue::Number(self.config.max_output_tokens.to_string())));if let Some(effort)=effective_effort{root_fields.push(("reasoning_effort".to_string(),JsonValue::String(effort.to_string())));}let body_json = JsonValue::Object(root_fields);let serialized_body = serialize_request(&body_json);if serialized_body.len()> 256_000{return Err(ERR_REQUEST_OVERSIZE.to_string());} if serialized_body.contains(&self.api_key){return Err(ERR_SECRET_LEAK.to_string());}  let routing_receipt=JsonValue::Object(vec![("event".into(),JsonValue::String("reasoning_route".into())),("request_bytes".into(),JsonValue::Number(serialized_body.len().to_string())),("model".into(),JsonValue::String(self.config.model.clone())),("requested_effort".into(),requested_effort.map(|v|JsonValue::String(v.into())).unwrap_or(JsonValue::Null)),("effective_effort".into(),effective_effort.map(|v|JsonValue::String(v.into())).unwrap_or(JsonValue::Null)),("status".into(),JsonValue::String(resolved.status.into())),("source".into(),JsonValue::String(resolved.source.into())),("rule".into(),JsonValue::String(routing_rule.into()))]);eprintln!("{}",serialize_request(&routing_receipt));
        crate::telemetry::emit("model_request", &[
            ("model", JsonValue::String(self.config.model.clone())),
            ("request_bytes", crate::telemetry::number(serialized_body.len())),
            ("effort", effective_effort.map(|v| JsonValue::String(v.into())).unwrap_or(JsonValue::Null)),
        ]);
        let request_headers = format!("POST /v1/chat/completions HTTP/1.1\r\n\
             Host: 127.0.0.1:{}\r\n\
             Authorization: Bearer {}\r\n\
             Content-Type: application/json\r\n\
             Accept: text/event-stream\r\n\
             Connection: close\r\n\
             Content-Length: {}\r\n\r\n",self.config.port,self.api_key,serialized_body.len());let mut request_bytes = Vec::with_capacity(request_headers.len()+ serialized_body.len());request_bytes.extend_from_slice(request_headers.as_bytes());request_bytes.extend_from_slice(serialized_body.as_bytes());check_cancel_and_deadline(cancel,deadline)?; let addr = SocketAddr::from(([127,0,0,1],self.config.port));let connect_timeout = compute_poll_timeout(deadline)?;let mut stream = TcpStream::connect_timeout(&addr,connect_timeout).map_err(|e| map_io_error(e,cancel,deadline))?; /*R1_BEGIN*/
stream.set_nodelay(true).map_err(|_| ERR_NETWORK_ERROR.to_string())?;
check_cancel_and_deadline(cancel, deadline)?;
/*R1_END*/  let mut write_offset = 0;while write_offset < request_bytes.len(){check_cancel_and_deadline(cancel,deadline)?;let timeout = compute_poll_timeout(deadline)?;stream.set_write_timeout(Some(timeout)).map_err(|_| ERR_NETWORK_ERROR.to_string())?;let chunk_end = std::cmp::min(write_offset + 4096,request_bytes.len());let chunk = &request_bytes[write_offset..chunk_end];match stream.write(chunk){Ok(0)=> return Err(ERR_NETWORK_ERROR.to_string()),/*R2_BEGIN*/
Ok(n) => {
    write_offset += n;
    check_cancel_and_deadline(cancel, deadline)?;
}
/*R2_END*/ /*R4_BEGIN*/
Err(e) => {
    match e.kind() {
        std::io::ErrorKind::Interrupted
        | std::io::ErrorKind::WouldBlock
        | std::io::ErrorKind::TimedOut => {
            check_cancel_and_deadline(cancel, deadline)?;
        }
        _ => return Err(ERR_NETWORK_ERROR.to_string()),
    }
}
/*R4_END*/}} check_cancel_and_deadline(cancel,deadline)?;/*R5_BEGIN*/
loop {
    check_cancel_and_deadline(cancel, deadline)?;
    let timeout = compute_poll_timeout(deadline)?;
    stream.set_write_timeout(Some(timeout)).map_err(|_| ERR_NETWORK_ERROR.to_string())?;
    match stream.flush() {
        Ok(()) => break,
        Err(e) => match e.kind() {
            std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::TimedOut => {
                check_cancel_and_deadline(cancel, deadline)?;
            }
            _ => return Err(ERR_NETWORK_ERROR.to_string()),
        },
    }
}
check_cancel_and_deadline(cancel, deadline)?;
/*R5_END*/  let mut http_decoder = http_body::Decoder::new();let mut sse_decoder = sse::Decoder::new();let mut assembler = Assembler::new();let mut read_buf =[0u8;8192];let mut key_matcher = StreamingKeyMatcher::new(self.api_key.as_bytes());loop{check_cancel_and_deadline(cancel,deadline)?;let timeout = compute_poll_timeout(deadline)?;stream.set_read_timeout(Some(timeout)).map_err(|_| ERR_NETWORK_ERROR.to_string())?;match stream.read(&mut read_buf){/*R6_BEGIN*/
Ok(0) => {
    http_decoder.finish().map_err(|error| map_http_decode_error(&http_decoder, &error))?;
    check_cancel_and_deadline(cancel, deadline)?;
    break;
}
/*R6_END*/ Ok(n)=>{/*R7_BEGIN*/
check_cancel_and_deadline(cancel, deadline)?;
let body_bytes = http_decoder.push(&read_buf[..n])
    .map_err(|error| map_http_decode_error(&http_decoder, &error))?;
key_matcher.feed(&body_bytes)?;
/*R7_END*/ if !body_bytes.is_empty(){let events = sse_decoder.push(&body_bytes).map_err(|e| protocol_failure("sse_decode", &e))?;for ev in events{assembler.accept(ev).map_err(|error| map_stream_turn_error(&error))?;}}/*R8_BEGIN*/
check_cancel_and_deadline(cancel, deadline)?;
if http_decoder.is_complete() {
    break;
}
/*R8_END*/}/*R3_BEGIN*/
Err(e) => {
    match e.kind() {
        std::io::ErrorKind::Interrupted
        | std::io::ErrorKind::WouldBlock
        | std::io::ErrorKind::TimedOut => {
            check_cancel_and_deadline(cancel, deadline)?;
        }
        _ => return Err(ERR_NETWORK_ERROR.to_string()),
    }
}
/*R3_END*/}} match http_decoder.status(){Some(200)=>{}_ => return Err(ERR_PROTOCOL_ERROR.to_string()),}if !http_decoder.is_complete(){ return Err(ERR_PROTOCOL_ERROR.to_string());} sse_decoder.finish().map_err(|e| protocol_failure("sse_finish", &e))?;#[cfg(feature = "study-json-recovery")]
if let Some(record) = assembler.rejected_json(tools) {
    check_for_credential(record.raw_assistant(), &self.api_key)?;
    check_for_credential(&record.usage, &self.api_key)?;
    check_cancel_and_deadline(cancel, deadline)?;
    *rejected = Some(record);
    return Err(crate::tool_json_recovery::INVALID_TOOL_JSON.to_string());
}
#[cfg(all(feature = "study-json-recovery", feature = "study-fused-verify", feature = "study-batch-complete"))]
if let Some(record) = assembler.rejected_completion(tools).map_err(|e| protocol_failure("stream_finish", &e))? {
    check_for_credential(record.raw_assistant(), &self.api_key)?;
    check_for_credential(&record.usage, &self.api_key)?;
    check_cancel_and_deadline(cancel, deadline)?;
    *rejected = Some(record);
    return Err(crate::tool_json_recovery::INVALID_COMPLETE_POSITION.to_string());
}
let turn = assembler.finish().map_err(|e| protocol_failure("stream_finish", &e))?; /*R9_BEGIN*/
check_turn_for_secret(&turn, &self.api_key)?;
check_cancel_and_deadline(cancel, deadline)?;
return Ok(turn);
/*R9_END*/}}fn check_cancel_and_deadline(cancel:&AtomicBool,deadline:impl Into<Deadline>)-> Result<(),String>{let deadline = deadline.into();if cancel.load(Ordering::Relaxed){return Err(ERR_CANCELLED.to_string());}if Instant::now()>= deadline{return Err(ERR_DEADLINE_EXCEEDED.to_string());}Ok(())}fn compute_poll_timeout(deadline:impl Into<Deadline>)-> Result<Duration,String>{let deadline = deadline.into();let max_poll = Duration::from_millis(200);match deadline{Deadline::Unlimited => Ok(max_poll),Deadline::At(at)=>{let now = Instant::now();if now >= at{return Err(ERR_DEADLINE_EXCEEDED.to_string());}let rem = at.duration_since(now);Ok(std::cmp::min(rem,max_poll))}}}/*R10_BEGIN*/
fn map_io_error(_e: std::io::Error, cancel: &AtomicBool, deadline: impl Into<Deadline>) -> String {
    let deadline = deadline.into();
    if cancel.load(Ordering::Relaxed) {
        return ERR_CANCELLED.to_string();
    }
    if Instant::now() >= deadline {
        return ERR_DEADLINE_EXCEEDED.to_string();
    }
    ERR_NETWORK_ERROR.to_string()
}
/*R10_END*//*R11_BEGIN*/
struct StreamingKeyMatcher<'a> {
    key: &'a [u8],
    matched: usize,
    lps: Vec<usize>,
}

impl<'a> StreamingKeyMatcher<'a> {
    fn new(key: &'a [u8]) -> Self {
        let mut lps = vec![0; key.len()];
        let mut len = 0;
        let mut i = 1;
        while i < key.len() {
            if key[i] == key[len] {
                len += 1;
                lps[i] = len;
                i += 1;
            } else if len != 0 {
                len = lps[len - 1];
            } else {
                lps[i] = 0;
                i += 1;
            }
        }
        StreamingKeyMatcher {
            key,
            matched: 0,
            lps,
        }
    }

    fn feed(&mut self, chunk: &[u8]) -> Result<(), String> {
        if self.key.is_empty() {
            return Err(ERR_SECRET_LEAK.to_string());
        }
        for &b in chunk {
            while self.matched > 0 && b != self.key[self.matched] {
                self.matched = self.lps[self.matched - 1];
            }
            if b == self.key[self.matched] {
                self.matched += 1;
                if self.matched == self.key.len() {
                    return Err(ERR_SECRET_LEAK.to_string());
                }
            }
        }
        Ok(())
    }
}
/*R11_END*/fn check_turn_for_secret(turn:&Turn,key:&str)-> Result<(),String>{if turn.reasoning_content.as_deref().is_some_and(|text|text.contains(key)){return Err(ERR_SECRET_LEAK.to_string());}if turn.content.contains(key){return Err(ERR_SECRET_LEAK.to_string());}if turn.finish_reason.contains(key){return Err(ERR_SECRET_LEAK.to_string());}for tc in &turn.tool_calls{if tc.id.contains(key)|| tc.name.contains(key){return Err(ERR_SECRET_LEAK.to_string());}let args_str = crate::json::stringify(&tc.arguments);if args_str.contains(key){return Err(ERR_SECRET_LEAK.to_string());}}if let Some(ref usage)= turn.usage{let usage_str = crate::json::stringify(usage);if usage_str.contains(key){return Err(ERR_SECRET_LEAK.to_string());}}Ok(())}/*R12_BEGIN*/
fn validate_request_input(
    model: &str,
    messages: &JsonValue,
    tools: &JsonValue,
    max_output_tokens: u64,
    reasoning_effort: Option<&str>,
    api_key: &str,
) -> Result<(), String> {
    calculate_request_body_size(model, messages, tools, max_output_tokens, reasoning_effort)?;
    if model.contains(api_key) {
        return Err(ERR_SECRET_LEAK.to_string());
    }
    if let Some(effort) = reasoning_effort {
        if effort.contains(api_key) {
            return Err(ERR_SECRET_LEAK.to_string());
        }
    }
    check_for_credential(messages, api_key)?;
    check_for_credential(tools, api_key)?;
    Ok(())
}

pub fn check_route(mut config: Config) -> Result<(), String> {
    config.max_output_tokens = config.max_output_tokens.min(128);
    let client = Client::open(config)?;
    let messages = crate::json::parse(r#"[{"role":"user","content":"Reply OK."}]"#)
        .expect("valid diagnostic message");
    client.complete(
        &messages,
        &JsonValue::Array(Vec::new()),
        Instant::now() + Duration::from_secs(45),
        &AtomicBool::new(false),
    )?;
    Ok(())
}

fn check_for_credential(v: &JsonValue, api_key: &str) -> Result<(), String> {
    match v {
        JsonValue::Null | JsonValue::Bool(_) => Ok(()),
        JsonValue::Number(n) => {
            if n.contains(api_key) {
                return Err(ERR_SECRET_LEAK.to_string());
            }
            Ok(())
        }
        JsonValue::String(s) => {
            if s.contains(api_key) {
                return Err(ERR_SECRET_LEAK.to_string());
            }
            Ok(())
        }
        JsonValue::Array(arr) => {
            for elem in arr {
                check_for_credential(elem, api_key)?;
            }
            Ok(())
        }
        JsonValue::Object(map) => {
            for (k, val) in map {
                if k.contains(api_key) {
                    return Err(ERR_SECRET_LEAK.to_string());
                }
                check_for_credential(val, api_key)?;
            }
            Ok(())
        }
    }
}

fn calculate_request_body_size(
    model: &str,
    messages: &JsonValue,
    tools: &JsonValue,
    max_output_tokens: u64,
    reasoning_effort: Option<&str>,
) -> Result<usize, String> {
    let mut total_entries = 0usize;

    // Check bounded values
    fn check_bounds_and_size(v: &JsonValue, depth: usize, total_entries: &mut usize) -> Result<usize, String> {
        if depth > 64 {
            return Err(ERR_INVALID_ARGUMENT.to_string());
        }
        *total_entries += 1;
        if *total_entries > 10_000 {
            return Err(ERR_INVALID_ARGUMENT.to_string());
        }

        match v {
            JsonValue::Null => Ok(4),
            JsonValue::Bool(b) => Ok(if *b { 4 } else { 5 }),
            JsonValue::Number(n) => {
                if n.len() > 1024 {
                    return Err(ERR_INVALID_ARGUMENT.to_string());
                }
                validate_json_number(n)?;
                Ok(n.len())
            }
            JsonValue::String(s) => {
                if s.len() > 256_000 {
                    return Err(ERR_INVALID_ARGUMENT.to_string());
                }
                let esc = escaped_string_size(s)?;
                if esc > 256_000 {
                    return Err(ERR_REQUEST_OVERSIZE.to_string());
                }
                Ok(esc)
            }
            JsonValue::Array(arr) => {
                let mut sz: usize = 2; // '[' and ']'
                for (i, elem) in arr.iter().enumerate() {
                    if i > 0 {
                        sz = sz.checked_add(1).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                        if sz > 256_000 {
                            return Err(ERR_REQUEST_OVERSIZE.to_string());
                        }
                    }
                    let elem_sz = check_bounds_and_size(elem, depth + 1, total_entries)?;
                    sz = sz.checked_add(elem_sz).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                    if sz > 256_000 {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                }
                Ok(sz)
            }
            JsonValue::Object(map) => {
                let mut sz: usize = 2; // '{' and '}'
                for (i, (k, val)) in map.iter().enumerate() {
                    if k.len() > 1024 {
                        return Err(ERR_INVALID_ARGUMENT.to_string());
                    }
                    if i > 0 {
                        sz = sz.checked_add(1).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                        if sz > 256_000 {
                            return Err(ERR_REQUEST_OVERSIZE.to_string());
                        }
                    }
                    let k_esc = escaped_string_size(k)?;
                    sz = sz.checked_add(k_esc).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                    if sz > 256_000 {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                    sz = sz.checked_add(1).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?; // ':'
                    if sz > 256_000 {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                    let val_sz = check_bounds_and_size(val, depth + 1, total_entries)?;
                    sz = sz.checked_add(val_sz).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                    if sz > 256_000 {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                }
                Ok(sz)
            }
        }
    }

    let msgs_size = check_bounds_and_size(messages, 1, &mut total_entries)?;
    let tools_size = check_bounds_and_size(tools, 1, &mut total_entries)?;

    // Root object is sorted by key:
    // "max_tokens": <len(str(max_output_tokens))>
    // "messages": <msgs_size>
    // "model": "<escaped_model>"
    // "reasoning_effort": "<effort>" (optional)
    // "stream": true (4)
    // "stream_options": {"include_usage":true} (25 bytes)
    // "tools": <tools_size>

    let mut root_size: usize = 2; // '{' and '}'
    let mut field_count = 0;

    let mut add_field = |key: &str, val_size: usize| -> Result<(), String> {
        if field_count > 0 {
            root_size = root_size.checked_add(1).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
            if root_size > 256_000 {
                return Err(ERR_REQUEST_OVERSIZE.to_string());
            }
        }
        field_count += 1;
        let k_esc = escaped_string_size(key)?;
        root_size = root_size.checked_add(k_esc).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
        if root_size > 256_000 {
            return Err(ERR_REQUEST_OVERSIZE.to_string());
        }
        root_size = root_size.checked_add(1).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?; // ':'
        if root_size > 256_000 {
            return Err(ERR_REQUEST_OVERSIZE.to_string());
        }
        root_size = root_size.checked_add(val_size).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
        if root_size > 256_000 {
            return Err(ERR_REQUEST_OVERSIZE.to_string());
        }
        Ok(())
    };

    let max_tokens_str = max_output_tokens.to_string();
    add_field("max_tokens", max_tokens_str.len())?;
    add_field("messages", msgs_size)?;
    add_field("model", escaped_string_size(model)?)?;
    if let Some(effort) = reasoning_effort {
        add_field("reasoning_effort", escaped_string_size(effort)?)?;
    }
    add_field("stream", 4)?;
    // {"include_usage":true}
    let stream_options_size = 2 + escaped_string_size("include_usage")? + 1 + 4;
    add_field("stream_options", stream_options_size)?;
    add_field("tools", tools_size)?;

    if root_size > 256_000 {
        return Err(ERR_REQUEST_OVERSIZE.to_string());
    }

    Ok(root_size)
}

fn escaped_string_size(s: &str) -> Result<usize, String> {
    // Each byte can expand to at most 6 bytes (e.g. ASCII control char -> \u00xx), plus 2 quotes.
    // For s.len() <= 256_000, 2 + 256_000 * 6 = 1_536_002 <= usize::MAX.
    let mut size: usize = 2; // quotes
    for ch in s.chars() {
        let delta = match ch {
            '"' | '\\' => 2,
            '\x08' | '\t' | '\n' | '\x0C' | '\r' => 2,
            c if (c as u32) <= 0x1f => 6, // \u00xx
            c => c.len_utf8(),
        };
        size = size.checked_add(delta).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
    }
    Ok(size)
}

fn validate_json_number(s: &str) -> Result<(), String> {
    let parsed = crate::json::parse(s).map_err(|_| ERR_INVALID_ARGUMENT.to_string())?;
    match parsed {
        JsonValue::Number(n) if n == s => Ok(()),
        _ => Err(ERR_INVALID_ARGUMENT.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_overlap_matcher_positive_negative() {
        let key = b"SECRET_API_KEY";
        let mut matcher = StreamingKeyMatcher::new(key);
        // Positive: key spans across chunks
        assert!(matcher.feed(b"data: Hello SEC").is_ok());
        assert!(matcher.feed(b"RET_API_").is_ok());
        let res = matcher.feed(b"KEY and more");
        assert_eq!(res.unwrap_err(), ERR_SECRET_LEAK);

        // Negative: overlap prefix resets correctly
        let mut matcher2 = StreamingKeyMatcher::new(key);
        assert!(matcher2.feed(b"data: Hello SECR").is_ok());
        assert!(matcher2.feed(b"OTHER_WORDS").is_ok());
        assert!(matcher2.feed(b"KEY_NOT_FULL").is_ok());
    }

    #[test]
    fn test_escaped_size_vs_stringify() {
        let sample = "Test \n \t \r \x0c \x08 \" \\ \u{001b} emoji: 🚀 привет";
        let calc_sz = escaped_string_size(sample).unwrap();
        let str_val = JsonValue::String(sample.to_string());
        let serialized = crate::json::stringify(&str_val);
        assert_eq!(calc_sz, serialized.len());

        let model = "test-model";
        let messages = JsonValue::Array(vec![
            JsonValue::Object(vec![
                ("content".to_string(), JsonValue::String("hello \n world".to_string())),
                ("role".to_string(), JsonValue::String("user".to_string())),
            ])
        ]);
        let tools = JsonValue::Array(vec![]);
        let computed = calculate_request_body_size(model, &messages, &tools, 100, Some("low")).unwrap();

        let mut root_fields = Vec::new();
        root_fields.push(("model".to_string(), JsonValue::String(model.to_string())));
        root_fields.push(("messages".to_string(), messages.clone()));
        root_fields.push(("tools".to_string(), tools.clone()));
        root_fields.push(("stream".to_string(), JsonValue::Bool(true)));
        let mut stream_options = Vec::new();
        stream_options.push(("include_usage".to_string(), JsonValue::Bool(true)));
        root_fields.push(("stream_options".to_string(), JsonValue::Object(stream_options)));
        root_fields.push(("max_tokens".to_string(), JsonValue::Number("100".to_string())));
        root_fields.push(("reasoning_effort".to_string(), JsonValue::String("low".to_string())));
        let serialized_body = crate::json::stringify(&JsonValue::Object(root_fields));
        assert_eq!(computed, serialized_body.len());
    }

    #[test]
    fn test_malformed_number_and_combined_root_bound() {
        assert!(validate_json_number("012").is_err());
        assert!(validate_json_number("+12").is_err());
        assert!(validate_json_number("12.").is_err());
        assert!(validate_json_number(".12").is_err());
        assert!(validate_json_number("1e").is_err());
        assert!(validate_json_number("1e+").is_err());
        assert!(validate_json_number("12,3").is_err());
        assert!(validate_json_number("12.3").is_ok());
        assert!(validate_json_number("-0.5e-10").is_ok());

        // Bounded check oversize
        let large_str = "a".repeat(256_001);
        let msgs = JsonValue::Array(vec![JsonValue::String(large_str)]);
        assert!(calculate_request_body_size("m", &msgs, &JsonValue::Array(vec![]), 10, None).is_err());
    }

    #[test]
    fn test_credential_in_string_key_number_preclone() {
        let key = "MY_SECRET_KEY_123";

        // Credential in string
        let msg_str = JsonValue::Array(vec![JsonValue::String(format!("prefix_{}_suffix", key))]);
        assert_eq!(
            validate_request_input("model", &msg_str, &JsonValue::Array(vec![]), 10, None, key).unwrap_err(),
            ERR_SECRET_LEAK
        );

        // Credential in object key
        let msg_key = JsonValue::Array(vec![JsonValue::Object(vec![
            (format!("key_{}", key), JsonValue::String("val".to_string())),
        ])]);
        assert_eq!(
            validate_request_input("model", &msg_key, &JsonValue::Array(vec![]), 10, None, key).unwrap_err(),
            ERR_SECRET_LEAK
        );

        // Credential in Number variant
        let msg_num = JsonValue::Array(vec![JsonValue::Number(key.to_string())]);
        // Number validation fails first if key isn't a valid number, but if key is numeric:
        let num_key = "1234567";
        let msg_num_leak = JsonValue::Array(vec![JsonValue::Number("1234567".to_string())]);
        assert_eq!(
            validate_request_input("model", &msg_num_leak, &JsonValue::Array(vec![]), 10, None, num_key).unwrap_err(),
            ERR_SECRET_LEAK
        );

        // Model contains key
        let clean_msgs = JsonValue::Array(vec![JsonValue::String("hello".to_string())]);
        assert_eq!(
            validate_request_input(&format!("model-{}", key), &clean_msgs, &JsonValue::Array(vec![]), 10, None, key).unwrap_err(),
            ERR_SECRET_LEAK
        );
    }

    #[test]
    fn test_live_deadline_connect_timeout_classification() {
        let cancel = AtomicBool::new(false);
        let now = Instant::now();
        // Live deadline: 10 seconds in the future
        let deadline = now + Duration::from_secs(10);
        let err = std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out");

        // Single connect timeout with live deadline must be classified as NETWORK_ERROR, not DEADLINE_EXCEEDED
        assert_eq!(map_io_error(err, &cancel, deadline), ERR_NETWORK_ERROR);

        // Expired deadline: 10 seconds in the past
        let expired_deadline = now - Duration::from_secs(10);
        let err2 = std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out");
        assert_eq!(map_io_error(err2, &cancel, expired_deadline), ERR_DEADLINE_EXCEEDED);

        // Cancelled
        cancel.store(true, Ordering::Relaxed);
        let err3 = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        assert_eq!(map_io_error(err3, &cancel, deadline), ERR_CANCELLED);
    }
}
/*R12_END*/

fn serialize_request(value: &JsonValue) -> String {
    let mut out = String::new();
    serialize_request_into(value, &mut out);
    out
}

fn serialize_request_into(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {
            out.push_str(&crate::json::stringify(value));
        }
        JsonValue::Array(arr) => {
            out.push('[');
            for (i, v) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                serialize_request_into(v, out);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&crate::json::stringify(&JsonValue::String(k.clone())));
                out.push(':');
                serialize_request_into(v, out);
            }
            out.push('}');
        }
    }
}
