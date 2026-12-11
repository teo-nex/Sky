// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const INVALID_CATALOG: &str = "INVALID_CATALOG";
pub const INVALID_SELECTION: &str = "INVALID_SELECTION";

pub struct Catalog {
    data: crate::json::JsonValue,
}

fn is_valid_effort(effort: &str) -> bool {
    effort == "none"
        || effort == "minimal"
        || effort == "low"
        || effort == "medium"
        || effort == "high"
        || effort == "xhigh"
        || effort == "max"
}

pub fn parse(text: &str) -> Result<Catalog, &'static str> {
    if text.len() > 16384 {
        return Err(INVALID_CATALOG);
    }

    let parsed = crate::json::parse(text).map_err(|_| INVALID_CATALOG)?;
    let root = parsed.as_object().ok_or(INVALID_CATALOG)?;

    if root.len() != 4 {
        return Err(INVALID_CATALOG);
    }

    let mut schema_version_val: Option<&crate::json::JsonValue> = None;
    let mut models_val: Option<&crate::json::JsonValue> = None;
    let mut default_model_val: Option<&crate::json::JsonValue> = None;
    let mut default_reasoning_val: Option<&crate::json::JsonValue> = None;

    for (k, v) in root {
        match k.as_str() {
            "schema_version" => {
                if schema_version_val.is_some() {
                    return Err(INVALID_CATALOG);
                }
                schema_version_val = Some(v);
            }
            "models" => {
                if models_val.is_some() {
                    return Err(INVALID_CATALOG);
                }
                models_val = Some(v);
            }
            "default_model" => {
                if default_model_val.is_some() {
                    return Err(INVALID_CATALOG);
                }
                default_model_val = Some(v);
            }
            "default_reasoning" => {
                if default_reasoning_val.is_some() {
                    return Err(INVALID_CATALOG);
                }
                default_reasoning_val = Some(v);
            }
            _ => return Err(INVALID_CATALOG),
        }
    }

    let schema_ver = schema_version_val.ok_or(INVALID_CATALOG)?;
    let models_raw = models_val.ok_or(INVALID_CATALOG)?;
    let def_model_raw = default_model_val.ok_or(INVALID_CATALOG)?;
    let def_reasoning_raw = default_reasoning_val.ok_or(INVALID_CATALOG)?;

    if schema_ver.as_integer_lexeme() != Some("1") {
        return Err(INVALID_CATALOG);
    }

    let def_model_str = def_model_raw.as_str().ok_or(INVALID_CATALOG)?;
    if def_model_str.is_empty() || def_model_str.len() > 128 {
        return Err(INVALID_CATALOG);
    }

    let def_reasoning_str = def_reasoning_raw.as_str().ok_or(INVALID_CATALOG)?;
    if !is_valid_effort(def_reasoning_str) {
        return Err(INVALID_CATALOG);
    }

    let rows = models_raw.as_array().ok_or(INVALID_CATALOG)?;
    if rows.is_empty() || rows.len() > 8 {
        return Err(INVALID_CATALOG);
    }

    for (i, row_val) in rows.iter().enumerate() {
        let row_obj = row_val.as_object().ok_or(INVALID_CATALOG)?;
        if row_obj.len() != 5 {
            return Err(INVALID_CATALOG);
        }

        let mut id_val: Option<&crate::json::JsonValue> = None;
        let mut base_url_val: Option<&crate::json::JsonValue> = None;
        let mut api_key_env_val: Option<&crate::json::JsonValue> = None;
        let mut max_tokens_val: Option<&crate::json::JsonValue> = None;
        let mut allowed_reasoning_val: Option<&crate::json::JsonValue> = None;

        for (rk, rv) in row_obj {
            match rk.as_str() {
                "id" => {
                    if id_val.is_some() {
                        return Err(INVALID_CATALOG);
                    }
                    id_val = Some(rv);
                }
                "base_url" => {
                    if base_url_val.is_some() {
                        return Err(INVALID_CATALOG);
                    }
                    base_url_val = Some(rv);
                }
                "api_key_env" => {
                    if api_key_env_val.is_some() {
                        return Err(INVALID_CATALOG);
                    }
                    api_key_env_val = Some(rv);
                }
                "max_output_tokens" => {
                    if max_tokens_val.is_some() {
                        return Err(INVALID_CATALOG);
                    }
                    max_tokens_val = Some(rv);
                }
                "allowed_reasoning" => {
                    if allowed_reasoning_val.is_some() {
                        return Err(INVALID_CATALOG);
                    }
                    allowed_reasoning_val = Some(rv);
                }
                _ => return Err(INVALID_CATALOG),
            }
        }

        let id_str = id_val
            .ok_or(INVALID_CATALOG)?
            .as_str()
            .ok_or(INVALID_CATALOG)?;
        if id_str.is_empty() || id_str.len() > 128 {
            return Err(INVALID_CATALOG);
        }

        let base_url_str = base_url_val
            .ok_or(INVALID_CATALOG)?
            .as_str()
            .ok_or(INVALID_CATALOG)?;
        if base_url_str.is_empty() || base_url_str.len() > 64 {
            return Err(INVALID_CATALOG);
        }

        let api_key_str = api_key_env_val
            .ok_or(INVALID_CATALOG)?
            .as_str()
            .ok_or(INVALID_CATALOG)?;
        if api_key_str.is_empty() || api_key_str.len() > 64 {
            return Err(INVALID_CATALOG);
        }

        let max_tokens_lex = max_tokens_val
            .ok_or(INVALID_CATALOG)?
            .as_integer_lexeme()
            .ok_or(INVALID_CATALOG)?;
        let max_tokens_num = match max_tokens_lex.parse::<i64>() {
            Ok(n) => n,
            Err(_) => return Err(INVALID_CATALOG),
        };
        if !(1..=crate::model_client::MAX_OUTPUT_TOKENS_CEILING as i64).contains(&max_tokens_num) {
            return Err(INVALID_CATALOG);
        }

        let allowed_arr = allowed_reasoning_val
            .ok_or(INVALID_CATALOG)?
            .as_array()
            .ok_or(INVALID_CATALOG)?;
        if allowed_arr.is_empty() || allowed_arr.len() > 7 {
            return Err(INVALID_CATALOG);
        }

        let mut seen_efforts: [&str; 7] = ["", "", "", "", "", "", ""];
        for (ei, effort_val) in allowed_arr.iter().enumerate() {
            let effort_str = effort_val.as_str().ok_or(INVALID_CATALOG)?;
            if !is_valid_effort(effort_str) {
                return Err(INVALID_CATALOG);
            }
            for prior in &seen_efforts[..ei] {
                if *prior == effort_str {
                    return Err(INVALID_CATALOG);
                }
            }
            seen_efforts[ei] = effort_str;
        }

        for prior_row in &rows[..i] {
            let prior_obj = match prior_row.as_object() {
                Some(obj) => obj,
                None => return Err(INVALID_CATALOG),
            };
            for (k, v) in prior_obj {
                if k == "id" {
                    if let Some(pid_str) = v.as_str() {
                        if pid_str == id_str {
                            return Err(INVALID_CATALOG);
                        }
                    }
                }
            }
        }
    }

    let mut found_default = false;
    for row_val in rows {
        let row_obj = match row_val.as_object() {
            Some(obj) => obj,
            None => return Err(INVALID_CATALOG),
        };
        let mut row_id: Option<&str> = None;
        let mut row_allowed: Option<&Vec<crate::json::JsonValue>> = None;
        for (rk, rv) in row_obj {
            if rk == "id" {
                row_id = rv.as_str();
            } else if rk == "allowed_reasoning" {
                row_allowed = rv.as_array();
            }
        }

        if row_id == Some(def_model_str) {
            let allowed = row_allowed.ok_or(INVALID_CATALOG)?;
            let mut matches_def = false;
            for a in allowed {
                if a.as_str() == Some(def_reasoning_str) {
                    matches_def = true;
                    break;
                }
            }
            if !matches_def {
                return Err(INVALID_CATALOG);
            }
            found_default = true;
            break;
        }
    }
    if !found_default {
        return Err(INVALID_CATALOG);
    }

    for row_val in rows {
        let row_obj = match row_val.as_object() {
            Some(obj) => obj,
            None => return Err(INVALID_CATALOG),
        };
        let mut row_allowed: Option<&Vec<crate::json::JsonValue>> = None;
        for (rk, rv) in row_obj {
            if rk == "allowed_reasoning" {
                row_allowed = rv.as_array();
            }
        }
        let first_allowed = row_allowed
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .ok_or(INVALID_CATALOG)?;

        let mut profile_fields: Vec<(String, crate::json::JsonValue)> = Vec::with_capacity(6);
        for (rk, rv) in row_obj {
            profile_fields.push((rk.clone(), rv.clone()));
        }
        profile_fields.push((
            "default_reasoning".to_string(),
            crate::json::JsonValue::String(first_allowed.to_string()),
        ));

        let profile_val = crate::json::JsonValue::Object(profile_fields);
        let profile_str = crate::json::stringify(&profile_val);
        crate::model_profile::parse(&profile_str).map_err(|_| INVALID_CATALOG)?;
    }

    Ok(Catalog { data: parsed })
}

impl Catalog {
    pub fn select(
        &self,
        model: Option<&str>,
        reasoning: Option<&str>,
    ) -> Result<crate::model_client::Config, &'static str> {
        if let Some(m) = model {
            if m.is_empty() || m.len() > 128 {
                return Err(INVALID_SELECTION);
            }
        }
        if let Some(r) = reasoning {
            if !is_valid_effort(r) {
                return Err(INVALID_SELECTION);
            }
        }

        let root = match self.data.as_object() {
            Some(obj) => obj,
            None => return Err(INVALID_SELECTION),
        };

        let mut def_model: Option<&str> = None;
        let mut def_reasoning: Option<&str> = None;
        let mut rows: Option<&Vec<crate::json::JsonValue>> = None;

        for (k, v) in root {
            match k.as_str() {
                "default_model" => def_model = v.as_str(),
                "default_reasoning" => def_reasoning = v.as_str(),
                "models" => rows = v.as_array(),
                _ => {}
            }
        }

        let target_model = match model {
            Some(m) => m,
            None => def_model.ok_or(INVALID_SELECTION)?,
        };

        let target_reasoning = match reasoning {
            Some(r) => r,
            None => def_reasoning.ok_or(INVALID_SELECTION)?,
        };

        let rows_vec = rows.ok_or(INVALID_SELECTION)?;
        let mut matching_row: Option<&Vec<(String, crate::json::JsonValue)>> = None;

        for row_val in rows_vec {
            let row_obj = match row_val.as_object() {
                Some(obj) => obj,
                None => continue,
            };
            for (rk, rv) in row_obj {
                if rk == "id" && rv.as_str() == Some(target_model) {
                    matching_row = Some(row_obj);
                    break;
                }
            }
            if matching_row.is_some() {
                break;
            }
        }

        let row_obj = matching_row.ok_or(INVALID_SELECTION)?;

        let mut allowed_arr: Option<&Vec<crate::json::JsonValue>> = None;
        for (rk, rv) in row_obj {
            if rk == "allowed_reasoning" {
                allowed_arr = rv.as_array();
                break;
            }
        }

        let allowed = allowed_arr.ok_or(INVALID_SELECTION)?;
        let mut reasoning_allowed = false;
        for a in allowed {
            if a.as_str() == Some(target_reasoning) {
                reasoning_allowed = true;
                break;
            }
        }
        if !reasoning_allowed {
            return Err(INVALID_SELECTION);
        }

        let mut profile_fields: Vec<(String, crate::json::JsonValue)> = Vec::with_capacity(6);
        for (rk, rv) in row_obj {
            profile_fields.push((rk.clone(), rv.clone()));
        }
        profile_fields.push((
            "default_reasoning".to_string(),
            crate::json::JsonValue::String(target_reasoning.to_string()),
        ));

        let profile_val = crate::json::JsonValue::Object(profile_fields);
        let profile_str = crate::json::stringify(&profile_val);
        crate::model_profile::parse(&profile_str).map_err(|_| INVALID_SELECTION)
    }
}
