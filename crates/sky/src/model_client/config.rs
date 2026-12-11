// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
use crate::json::Parser;
pub fn valid_model_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b))
}

pub struct Config {
    pub(super) port: u16,
    pub(super) model: String,
    pub(super) api_key_env: String,
    pub(super) max_output_tokens: u64,
    pub(super) reasoning_effort: Option<String>,
    omit_none_effort: bool,
    pub(super) reasoning_routing: crate::reasoning_routing::Mode,
    reasoning_profile: Option<crate::reasoning_routing::Profile>,
    pub(super) economy: crate::model_economy::Policy,
}
impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let json = Parser::new(text)
            .map_err(|_| ERR_INVALID_CONFIG.to_string())?
            .parse()
            .map_err(|_| ERR_INVALID_CONFIG.to_string())?;
        let obj = json
            .as_object()
            .ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
        let mut base_url_val: Option<&str> = None;
        let mut model_val: Option<&str> = None;
        let mut api_key_env_val: Option<&str> = None;
        let mut max_output_tokens_val: Option<u64> = None;
        let mut reasoning_effort_val: Option<&str> = None;
        let mut economy_val = None;
        let mut omit_none_effort = None;
        let mut routing_val = None;
        let mut profile_val = None;
        for (k, v) in obj {
            match k.as_str() {
                "omit_none_effort" => {
                    if omit_none_effort.is_some() {
                        return Err(ERR_INVALID_CONFIG.into());
                    }
                    omit_none_effort = Some(v.as_bool().ok_or(ERR_INVALID_CONFIG)?);
                }
                "reasoning_routing" => {
                    if routing_val.is_some() {
                        return Err(ERR_INVALID_CONFIG.into());
                    }
                    routing_val =
                        Some(crate::reasoning_routing::Mode::parse(v).map_err(str::to_string)?);
                }
                "reasoning_profile" => {
                    if profile_val.is_some() {
                        return Err(ERR_INVALID_CONFIG.into());
                    }
                    profile_val =
                        Some(crate::reasoning_routing::Profile::parse(v).map_err(str::to_string)?);
                }
                "economy" => {
                    if economy_val.is_some() {
                        return Err(ERR_INVALID_CONFIG.into());
                    }
                    economy_val =
                        Some(crate::model_economy::Policy::parse(v).map_err(str::to_string)?);
                }
                "base_url" => {
                    let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
                    base_url_val = Some(s);
                }
                "model" => {
                    let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
                    model_val = Some(s);
                }
                "api_key_env" => {
                    let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
                    api_key_env_val = Some(s);
                }
                "max_output_tokens" => {
                    let lex = v
                        .as_integer_lexeme()
                        .ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
                    if lex.starts_with('+')
                        || lex.starts_with('-')
                        || (lex.starts_with('0') && lex.len() > 1)
                    {
                        return Err(ERR_INVALID_CONFIG.to_string());
                    }
                    let num = lex
                        .parse::<u64>()
                        .map_err(|_| ERR_INVALID_CONFIG.to_string())?;
                    if num == 0 || num > MAX_OUTPUT_TOKENS_CEILING {
                        return Err(ERR_INVALID_CONFIG.to_string());
                    }
                    max_output_tokens_val = Some(num);
                }
                "reasoning_effort" => {
                    let s = v.as_str().ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
                    if s != "none"
                        && s != "minimal"
                        && s != "low"
                        && s != "medium"
                        && s != "high"
                        && s != "xhigh"
                        && s != "max"
                    {
                        return Err(ERR_INVALID_CONFIG.to_string());
                    }
                    reasoning_effort_val = Some(s);
                }
                _ => {
                    return Err(ERR_INVALID_CONFIG.to_string());
                }
            }
        }
        let base_url_str = base_url_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
        let model_str = model_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
        let api_key_env_str = api_key_env_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
        let max_output_tokens =
            max_output_tokens_val.ok_or_else(|| ERR_INVALID_CONFIG.to_string())?;
        let prefix = "http://127.0.0.1:";
        let suffix = "/v1";
        if !base_url_str.starts_with(prefix) || !base_url_str.ends_with(suffix) {
            return Err(ERR_INVALID_CONFIG.to_string());
        }
        let port_part = &base_url_str[prefix.len()..base_url_str.len() - suffix.len()];
        if port_part.is_empty() || (port_part.starts_with('0') && port_part.len() > 1) {
            return Err(ERR_INVALID_CONFIG.to_string());
        }
        if !port_part.chars().all(|c| c.is_ascii_digit()) {
            return Err(ERR_INVALID_CONFIG.to_string());
        }
        let port = port_part
            .parse::<u16>()
            .map_err(|_| ERR_INVALID_CONFIG.to_string())?;
        if port == 0 {
            return Err(ERR_INVALID_CONFIG.to_string());
        }
        if !valid_model_name(model_str) {
            return Err(ERR_INVALID_CONFIG.into());
        }
        if api_key_env_str.is_empty() || api_key_env_str.len() > 64 {
            return Err(ERR_INVALID_CONFIG.to_string());
        }
        let mut chars = api_key_env_str.chars();
        let first = chars.next().unwrap();
        if !first.is_ascii_uppercase() {
            return Err(ERR_INVALID_CONFIG.to_string());
        }
        for c in chars {
            if !c.is_ascii_uppercase() && !c.is_ascii_digit() && c != '_' {
                return Err(ERR_INVALID_CONFIG.to_string());
            }
        }
        let reasoning_routing = routing_val.unwrap_or_default();
        if reasoning_routing != crate::reasoning_routing::Mode::Fixed && profile_val.is_none() {
            return Err(ERR_INVALID_CONFIG.into());
        }
        Ok(Config {
            omit_none_effort: omit_none_effort.unwrap_or(false),
            reasoning_routing,
            reasoning_profile: profile_val,
            port,
            model: model_str.to_string(),
            api_key_env: api_key_env_str.to_string(),
            max_output_tokens,
            reasoning_effort: reasoning_effort_val.map(|s| s.to_string()),
            economy: economy_val.unwrap_or_default(),
        })
    }
    pub fn model(&self) -> &str {
        &self.model
    }

    pub(super) fn resolve_effort<'a>(
        &'a self,
        requested: Option<&'a str>,
    ) -> crate::reasoning_routing::Resolved<'a> {
        let resolved =
            crate::reasoning_routing::resolve(requested, self.reasoning_profile.as_ref());
        if self.omit_none_effort && resolved.effort == Some("none") {
            crate::reasoning_routing::Resolved {
                effort: None,
                status: "omitted",
                source: "provider_default",
            }
        } else {
            resolved
        }
    }
}
