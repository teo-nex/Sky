// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{
    Budget, DEPTH, DEPTH_LIMIT, INPUT, J, LIST_SIZE, MAX_LIST, R, Rc, SOURCE_BYTES, SOURCE_SIZE,
    STRING_SIZE, Value, list,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn load(path: &str, bytes: &[u8], budget: &mut Budget) -> R<Value> {
    if bytes.len() > SOURCE_BYTES {
        return Err(SOURCE_SIZE);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| INPUT)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match path.rsplit('.').next() {
        Some("json") => convert(&crate::json::parse(text).map_err(|_| INPUT)?, budget, 0),
        Some("csv") => list(table(text, ',', budget)?.rows),
        Some("tsv") => list(table(text, '\t', budget)?.rows),
        _ => Err(INPUT),
    }
}

fn string(s: &str) -> R<Rc<str>> {
    if s.len() > 1024 {
        return Err(STRING_SIZE);
    }
    Ok(Rc::from(s))
}

fn convert(v: &J, budget: &mut Budget, depth: usize) -> R<Value> {
    if depth > DEPTH {
        return Err(DEPTH_LIMIT);
    }
    Ok(match v {
        J::Bool(v) => Value::Int(*v as i128),
        J::String(s) => Value::Text(string(s)?),
        J::Number(_) => v
            .as_integer_lexeme()
            .and_then(|n| n.parse().ok())
            .map(Value::Int)
            .unwrap_or(Value::Other),
        J::Null => Value::Other,
        J::Array(a) => {
            budget.cells(a.len())?;
            list(
                a.iter()
                    .map(|v| convert(v, budget, depth + 1))
                    .collect::<R<_>>()?,
            )?
        }
        J::Object(o) => {
            budget.cells(o.len())?;
            let row = o
                .iter()
                .map(|(k, v)| Ok((string(k)?, convert(v, budget, depth + 1)?)))
                .collect::<R<BTreeMap<_, _>>>()?;
            let depth = row.values().map(Value::depth).max().unwrap_or(0) + 1;
            if depth > DEPTH {
                return Err(DEPTH_LIMIT);
            }
            Value::Row(Rc::new(row), depth)
        }
    })
}

// A doubled quote inside a quoted field is literal. Embedded CR/LF and blank
// fields are preserved. Reject ragged rows, ambiguous headers and stray quotes.
pub(super) struct Table {
    pub(super) headers: Vec<Rc<str>>,
    pub(super) rows: Vec<Value>,
}

pub(super) fn table(text: &str, separator: char, budget: &mut Budget) -> R<Table> {
    let mut chars = text.chars().peekable();
    let mut headers: Option<Vec<Rc<str>>> = None;
    let mut rows = Vec::new();
    while chars.peek().is_some() {
        let mut fields = Vec::new();
        loop {
            let mut field = String::new();
            if chars.peek() == Some(&'"') {
                chars.next();
                loop {
                    match chars.next() {
                        Some('"') if chars.peek() == Some(&'"') => {
                            chars.next();
                            field.push('"');
                        }
                        Some('"') => break,
                        Some(c) => field.push(c),
                        None => return Err(INPUT),
                    }
                }
            } else {
                while let Some(&c) = chars.peek() {
                    if c == separator || matches!(c, '\r' | '\n') {
                        break;
                    }
                    if c == '"' {
                        return Err(INPUT);
                    }
                    chars.next();
                    field.push(c);
                }
            }
            if fields.len() >= MAX_LIST {
                return Err(LIST_SIZE);
            }
            fields.push(string(&field)?);
            match chars.next() {
                Some(c) if c == separator => continue,
                Some('\r') => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                Some('\n') | None => (),
                _ => return Err(INPUT),
            }
            break;
        }
        budget.cells(fields.len())?;
        if let Some(keys) = &headers {
            if keys.len() != fields.len() {
                return Err(INPUT);
            }
            if rows.len() >= MAX_LIST {
                return Err(LIST_SIZE);
            }
            let row = keys
                .iter()
                .cloned()
                .zip(fields.into_iter().map(Value::Text))
                .collect();
            rows.push(Value::Row(Rc::new(row), 1));
        } else {
            if fields.iter().any(|key| key.is_empty())
                || fields.iter().collect::<BTreeSet<_>>().len() != fields.len()
            {
                return Err(INPUT);
            }
            headers = Some(fields);
        }
    }
    budget.cells(rows.len())?;
    Ok(Table {
        headers: headers.ok_or(INPUT)?,
        rows,
    })
}
