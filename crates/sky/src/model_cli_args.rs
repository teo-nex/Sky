// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub struct Options<'a> {
    pub contract: &'a str,
    pub project: &'a str,
    pub operator: &'a str,
    pub state: &'a str,
    pub config: &'a str,
    pub request: &'a str,
}

pub fn parse<'a>(args: &'a [String]) -> Result<Options<'a>, &'static str> {
    if args.len() != 13 {
        return Err("INVALID_ARGUMENT");
    }

    if args[0] != "model" {
        return Err("INVALID_ARGUMENT");
    }

    let mut contract: Option<&'a str> = None;
    let mut project: Option<&'a str> = None;
    let mut operator: Option<&'a str> = None;
    let mut state: Option<&'a str> = None;
    let mut config: Option<&'a str> = None;
    let mut request: Option<&'a str> = None;

    let mut i = 1;
    while i < 13 {
        let flag = args[i].as_str();
        let val = args[i + 1].as_str();

        if val.is_empty() || val.len() > 4096 || val.starts_with('-') {
            return Err("INVALID_ARGUMENT");
        }

        if val.chars().any(|c| c.is_control()) {
            return Err("INVALID_ARGUMENT");
        }

        let target = match flag {
            "--contract" => &mut contract,
            "--project" => &mut project,
            "--operator" => &mut operator,
            "--state" => &mut state,
            "--config" => &mut config,
            "--request" => &mut request,
            _ => return Err("INVALID_ARGUMENT"),
        };

        if target.is_some() {
            return Err("INVALID_ARGUMENT");
        }
        *target = Some(val);

        i += 2;
    }

    Ok(Options {
        contract: contract.ok_or("INVALID_ARGUMENT")?,
        project: project.ok_or("INVALID_ARGUMENT")?,
        operator: operator.ok_or("INVALID_ARGUMENT")?,
        state: state.ok_or("INVALID_ARGUMENT")?,
        config: config.ok_or("INVALID_ARGUMENT")?,
        request: request.ok_or("INVALID_ARGUMENT")?,
    })
}

pub enum Route<'a> {
    Config(&'a str),
    Catalog {
        path: &'a str,
        model: Option<&'a str>,
        reasoning: Option<&'a str>,
    },
}

pub struct NativeOptions<'a> {
    pub contract: &'a str,
    pub project: &'a str,
    pub operator: &'a str,
    pub state: &'a str,
    pub request: &'a str,
    pub route: Route<'a>,
}

pub fn parse_native<'a>(args: &'a [String]) -> Result<NativeOptions<'a>, &'static str> {
    if args.len() < 13 || args.len() > 17 || args.len().is_multiple_of(2) || args[0] != "model" {
        return Err("INVALID_ARGUMENT");
    }

    let mut contract: Option<&'a str> = None;
    let mut project: Option<&'a str> = None;
    let mut operator: Option<&'a str> = None;
    let mut state: Option<&'a str> = None;
    let mut request: Option<&'a str> = None;
    let mut config: Option<&'a str> = None;
    let mut catalog: Option<&'a str> = None;
    let mut model: Option<&'a str> = None;
    let mut reasoning: Option<&'a str> = None;

    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        let val = args[i + 1].as_str();

        if val.is_empty() || val.starts_with('-') || val.chars().any(|c| c.is_control()) {
            return Err("INVALID_ARGUMENT");
        }

        match flag {
            "--contract" => {
                if val.len() > 4096 || contract.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                contract = Some(val);
            }
            "--project" => {
                if val.len() > 4096 || project.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                project = Some(val);
            }
            "--operator" => {
                if val.len() > 4096 || operator.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                operator = Some(val);
            }
            "--state" => {
                if val.len() > 4096 || state.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                state = Some(val);
            }
            "--request" => {
                if val.len() > 4096 || request.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                request = Some(val);
            }
            "--config" => {
                if val.len() > 4096 || config.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                config = Some(val);
            }
            "--catalog" => {
                if val.len() > 4096 || catalog.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                catalog = Some(val);
            }
            "--model" => {
                if val.len() > 128 || model.is_some() {
                    return Err("INVALID_ARGUMENT");
                }
                model = Some(val);
            }
            "--reasoning" => {
                if reasoning.is_some()
                    || (val != "none"
                        && val != "minimal"
                        && val != "low"
                        && val != "medium"
                        && val != "high"
                        && val != "xhigh"
                        && val != "max")
                {
                    return Err("INVALID_ARGUMENT");
                }
                reasoning = Some(val);
            }
            _ => return Err("INVALID_ARGUMENT"),
        }
        i += 2;
    }

    let contract = contract.ok_or("INVALID_ARGUMENT")?;
    let project = project.ok_or("INVALID_ARGUMENT")?;
    let operator = operator.ok_or("INVALID_ARGUMENT")?;
    let state = state.ok_or("INVALID_ARGUMENT")?;
    let request = request.ok_or("INVALID_ARGUMENT")?;

    match (config, catalog) {
        (Some(cfg), None) => {
            if model.is_some() || reasoning.is_some() {
                return Err("INVALID_ARGUMENT");
            }
            Ok(NativeOptions {
                contract,
                project,
                operator,
                state,
                request,
                route: Route::Config(cfg),
            })
        }
        (None, Some(cat)) => Ok(NativeOptions {
            contract,
            project,
            operator,
            state,
            request,
            route: Route::Catalog {
                path: cat,
                model,
                reasoning,
            },
        }),
        _ => Err("INVALID_ARGUMENT"),
    }
}
