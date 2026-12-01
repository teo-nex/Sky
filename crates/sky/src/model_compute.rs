// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! A bounded integer worksheet. No host functions, file handles or dynamic code.
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::json::{self, JsonValue as J};
use crate::session::Session;
use crate::tool_protocol::{error_response, error_response_with_message, ok_response};

#[path = "model_compute_input.rs"]
mod input;

type R<T> = Result<T, &'static str>;
const SYNTAX: &str = "Invalid formula. Use name=expression; ...; final_expression.";
const TYPE: &str = "Invalid value, index, function, or number of arguments.";
const MATH: &str = "Integer overflow or division by zero.";
const LIMIT: &str = "Calculation exceeds the size, depth, or operation limit.";
const INPUT: &str =
    "Expected a small JSON file or a rectangular CSV/TSV file with a unique header.";
const OUTPUT: &str = "Return an integer or a small list of integers.";
const SOURCE_BYTES: usize = 65_536;
const MAX_EXPR: usize = 4096;
const MAX_LIST: usize = 2048;
const DEPTH: usize = 32;
const MAX_RESULT_ITEMS: usize = 128;
const MAX_RESULT_BYTES: usize = 2048;
const MESSAGES: &[&str] = &[SYNTAX, TYPE, MATH, LIMIT, INPUT, OUTPUT];

pub(crate) fn trusted_hint(message: Option<&str>) -> Option<&'static str> {
    MESSAGES.iter().copied().find(|hint| Some(*hint) == message)
}

pub(crate) fn arguments(args: &J) -> R<(&str, Option<&str>)> {
    crate::tool_protocol::reject_unknown(args, &["expr", "path"]).map_err(|_| SYNTAX)?;
    let expr = args.get("expr").and_then(J::as_str).ok_or(SYNTAX)?;
    if expr.is_empty() || expr.len() > MAX_EXPR {
        return Err(LIMIT);
    }
    let path = args
        .get("path")
        .map(|v| v.as_str().ok_or(INPUT))
        .transpose()?;
    if let Some(path) = path {
        crate::contract::validate_path_syntax(path, false).map_err(|_| INPUT)?;
    }
    Ok((expr, path))
}

pub(crate) fn dispatch(session: &mut Session, id: &str, args: &J) -> J {
    let invalid = |hint| error_response_with_message(Some(id), "INVALID_ARGUMENTS", Some(hint));
    let (expr, path) = match arguments(args) {
        Ok(v) => v,
        Err(e) => return invalid(e),
    };
    let mut budget = Budget::new();
    let mut receipt = Vec::new();
    let mut vars = BTreeMap::new();
    if let Some(path) = path {
        if !session.state.selected().iter().any(|grant| grant == path) {
            return error_response(Some(id), "DENIED");
        }
        let snapshot = match session.state.read(path) {
            Ok(Some(s)) => s,
            Ok(None) => return error_response(Some(id), "FILE_NOT_FOUND"),
            Err(_) => {
                session.gate.close();
                return error_response(Some(id), "INTEGRITY_ERROR");
            }
        };
        let data = match input::load(path, &snapshot.bytes, &mut budget) {
            Ok(data) => data,
            Err(e) => return invalid(e),
        };
        vars.insert("data".into(), data);
        receipt.push(("path".into(), J::String(path.into())));
        receipt.push(("sha256".into(), J::String(snapshot.sha256)));
    }
    match calculate(expr, vars, &mut budget) {
        Ok(value) => {
            receipt.push(("value".into(), value));
            ok_response(id, receipt)
        }
        Err(e) => invalid(e),
    }
}

// Lists and rows are immutable. References copy in O(1), including fold state.
#[derive(Clone)]
enum Value {
    Int(i128),
    Text(Rc<str>),
    List(Rc<[Value]>, usize),
    Row(Rc<BTreeMap<Rc<str>, Value>>, usize),
    Other,
}

impl Value {
    fn int(&self) -> R<i128> {
        match self {
            Self::Int(n) => Ok(*n),
            Self::Text(s) => s.parse().map_err(|_| TYPE),
            _ => Err(TYPE),
        }
    }
    fn list(&self) -> R<&[Value]> {
        match self {
            Self::List(items, _) => Ok(items),
            _ => Err(TYPE),
        }
    }
    fn depth(&self) -> usize {
        match self {
            Self::List(_, d) | Self::Row(_, d) => *d,
            _ => 0,
        }
    }
    fn index(&self, key: &Value) -> R<Value> {
        match (self, key) {
            (Self::Row(row, _), Self::Text(s)) => row.get(s.as_ref()).cloned().ok_or(TYPE),
            (Self::List(items, _), _) => items
                .get(usize::try_from(key.int()?).map_err(|_| TYPE)?)
                .cloned()
                .ok_or(TYPE),
            _ => Err(TYPE),
        }
    }
}

struct Budget {
    ops: usize,
    cells: usize,
}
impl Budget {
    fn new() -> Self {
        Self {
            ops: 100_000,
            cells: 65_536,
        }
    }
    fn charge(&mut self, n: usize) -> R<()> {
        self.ops = self.ops.checked_sub(n).ok_or(LIMIT)?;
        Ok(())
    }
    fn cells(&mut self, n: usize) -> R<()> {
        if n > MAX_LIST {
            return Err(LIMIT);
        }
        self.cells = self.cells.checked_sub(n + 1).ok_or(LIMIT)?;
        Ok(())
    }
}

fn list(items: Vec<Value>) -> R<Value> {
    let depth = items.iter().map(Value::depth).max().unwrap_or(0) + 1;
    if depth > DEPTH {
        return Err(LIMIT);
    }
    Ok(Value::List(items.into(), depth))
}

fn tokens(source: &str) -> R<Vec<&str>> {
    let b = source.as_bytes();
    let mut result = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        i += 1;
        match b[start] {
            c if c.is_ascii_whitespace() => continue,
            c if c.is_ascii_alphabetic() || c == b'_' => {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
            }
            c if c.is_ascii_digit() => {
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            b'"' => loop {
                match b.get(i) {
                    Some(b'\\') => i += 2,
                    Some(b'"') => {
                        i += 1;
                        break;
                    }
                    Some(_) => i += 1,
                    None => return Err(SYNTAX),
                }
            },
            b'<' | b'>' | b'=' | b'!' if b.get(i) == Some(&b'=') => i += 1,
            b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'=' | b';' | b'.' | b',' | b'('
            | b')' | b'[' | b']' => (),
            _ => return Err(SYNTAX),
        }
        if result.len() >= 1024 {
            return Err(LIMIT);
        }
        result.push(&source[start..i]);
    }
    Ok(result)
}

fn name(s: &str) -> bool {
    s.as_bytes()
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
}

fn precedence(op: &str) -> u8 {
    match op {
        "==" | "!=" | "<" | ">" | "<=" | ">=" => 1,
        "+" | "-" => 2,
        "*" | "/" | "%" => 3,
        _ => 0,
    }
}

type Id = usize;
enum Expr<'a> {
    Literal(Value),
    Var(&'a str),
    Binary(&'a str, Id, Id),
    Neg(Id),
    Call(&'a str, Vec<Id>),
    List(Vec<Id>),
    Index(Id, Id),
}
struct Parser<'a> {
    tokens: Vec<&'a str>,
    pos: usize,
    nodes: Vec<Expr<'a>>,
}
impl<'a> Parser<'a> {
    fn peek(&self) -> &'a str {
        self.tokens.get(self.pos).copied().unwrap_or("")
    }
    fn next(&mut self) -> R<&'a str> {
        let token = self.tokens.get(self.pos).copied().ok_or(SYNTAX)?;
        self.pos += 1;
        Ok(token)
    }
    fn take(&mut self, token: &str) -> bool {
        if self.peek() != token {
            return false;
        }
        self.pos += 1;
        true
    }
    fn node(&mut self, expression: Expr<'a>) -> R<Id> {
        if self.nodes.len() >= 512 {
            return Err(LIMIT);
        }
        self.nodes.push(expression);
        Ok(self.nodes.len() - 1)
    }
    fn args(&mut self, end: &str, depth: usize) -> R<Vec<Id>> {
        let mut args = Vec::new();
        if self.take(end) {
            return Ok(args);
        }
        loop {
            args.push(self.expr(1, depth)?);
            if self.take(end) {
                return Ok(args);
            }
            if !self.take(",") {
                return Err(SYNTAX);
            }
        }
    }
    fn expr(&mut self, min: u8, depth: usize) -> R<Id> {
        if depth > DEPTH {
            return Err(LIMIT);
        }
        let token = self.next()?;
        let expr = match token {
            "-" => {
                // Parse the magnitude with its sign, including i128::MIN.
                if self
                    .peek()
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_digit)
                {
                    let value = format!("-{}", self.next()?).parse().map_err(|_| MATH)?;
                    Expr::Literal(Value::Int(value))
                } else {
                    Expr::Neg(self.expr(4, depth + 1)?)
                }
            }
            "(" => {
                let id = self.expr(1, depth + 1)?;
                if !self.take(")") {
                    return Err(SYNTAX);
                }
                return self.tail(id, min, depth);
            }
            "[" => Expr::List(self.args("]", depth + 1)?),
            s if name(s) => {
                if self.take("(") {
                    Expr::Call(s, self.args(")", depth + 1)?)
                } else {
                    Expr::Var(s)
                }
            }
            s if s.starts_with('"') => {
                let value = json::parse(s).map_err(|_| SYNTAX)?;
                Expr::Literal(Value::Text(Rc::from(value.as_str().ok_or(SYNTAX)?)))
            }
            s if s.as_bytes()[0].is_ascii_digit() => {
                Expr::Literal(Value::Int(s.parse().map_err(|_| MATH)?))
            }
            _ => return Err(SYNTAX),
        };
        let id = self.node(expr)?;
        self.tail(id, min, depth)
    }
    fn tail(&mut self, mut left: Id, min: u8, depth: usize) -> R<Id> {
        loop {
            if self.take("[") {
                let key = self.expr(1, depth + 1)?;
                if !self.take("]") {
                    return Err(SYNTAX);
                }
                left = self.node(Expr::Index(left, key))?;
            } else if self.take(".") {
                let field = self.next()?;
                if !name(field) {
                    return Err(SYNTAX);
                }
                let key = self.node(Expr::Literal(Value::Text(Rc::from(field))))?;
                left = self.node(Expr::Index(left, key))?;
            } else {
                let op = self.peek();
                let p = precedence(op);
                if p < min {
                    return Ok(left);
                }
                self.pos += 1;
                let right = self.expr(p + 1, depth + 1)?;
                left = self.node(Expr::Binary(op, left, right))?;
            }
        }
    }
}

fn binary(op: &str, a: Value, b: Value) -> R<Value> {
    if matches!(op, "==" | "!=") {
        let equal = match (a.int(), b.int()) {
            (Ok(a), Ok(b)) => a == b,
            _ => match (&a, &b) {
                (Value::Text(a), Value::Text(b)) => a == b,
                (Value::Text(_), Value::Int(_)) | (Value::Int(_), Value::Text(_)) => false,
                _ => return Err(TYPE),
            },
        };
        return Ok(Value::Int((equal == (op == "==")) as i128));
    }
    let (a, b) = (a.int()?, b.int()?);
    let value = match op {
        "+" => a.checked_add(b),
        "-" => a.checked_sub(b),
        "*" => a.checked_mul(b),
        "/" => a.checked_div(b),
        "%" => a.checked_rem(b),
        "<" => Some((a < b) as i128),
        ">" => Some((a > b) as i128),
        "<=" => Some((a <= b) as i128),
        ">=" => Some((a >= b) as i128),
        _ => return Err(SYNTAX),
    };
    Ok(Value::Int(value.ok_or(MATH)?))
}

#[derive(Default)]
struct Frame<'a> {
    x: Option<&'a Value>,
    i: Option<usize>,
    acc: Option<&'a Value>,
}

struct Eval<'a, 'b> {
    ast: &'a [Expr<'a>],
    vars: BTreeMap<String, Value>,
    budget: &'b mut Budget,
}
impl Eval<'_, '_> {
    fn eval(&mut self, id: Id, frame: &Frame, depth: usize) -> R<Value> {
        if depth > DEPTH {
            return Err(LIMIT);
        }
        self.budget.charge(1)?;
        let d = depth + 1;
        match &self.ast[id] {
            Expr::Literal(v) => Ok(v.clone()),
            Expr::Var(key) => match *key {
                "x" => frame.x.cloned().ok_or(TYPE),
                "acc" => frame.acc.cloned().ok_or(TYPE),
                "i" => frame.i.map(|v| Value::Int(v as i128)).ok_or(TYPE),
                key => self.vars.get(key).cloned().ok_or(TYPE),
            },
            Expr::Index(v, k) => self.eval(*v, frame, d)?.index(&self.eval(*k, frame, d)?),
            Expr::Neg(v) => Ok(Value::Int(
                self.eval(*v, frame, d)?.int()?.checked_neg().ok_or(MATH)?,
            )),
            Expr::Binary(op, a, b) => {
                binary(op, self.eval(*a, frame, d)?, self.eval(*b, frame, d)?)
            }
            Expr::List(ids) => {
                self.budget.cells(ids.len())?;
                list(
                    ids.iter()
                        .map(|id| self.eval(*id, frame, d))
                        .collect::<R<_>>()?,
                )
            }
            Expr::Call(f, args) => match (*f, args.as_slice()) {
                ("if", [cond, yes, no]) => {
                    let branch = if self.eval(*cond, frame, d)?.int()? != 0 {
                        yes
                    } else {
                        no
                    };
                    self.eval(*branch, frame, d)
                }
                ("range", [n]) => {
                    let n = usize::try_from(self.eval(*n, frame, d)?.int()?).map_err(|_| TYPE)?;
                    self.budget.cells(n)?;
                    list((0..n).map(|i| Value::Int(i as i128)).collect())
                }
                ("len", [v]) => Ok(Value::Int(self.eval(*v, frame, d)?.list()?.len() as i128)),
                ("sum" | "min" | "max", [v]) => {
                    let value = self.eval(*v, frame, d)?;
                    let items = value.list()?;
                    self.budget.charge(items.len())?;
                    let mut nums = items.iter().map(Value::int);
                    let init = if *f == "sum" {
                        0
                    } else {
                        nums.next().ok_or(TYPE)??
                    };
                    let n = nums.try_fold(init, |acc, n| {
                        let n = n?;
                        match *f {
                            "sum" => acc.checked_add(n).ok_or(MATH),
                            "min" => Ok(acc.min(n)),
                            _ => Ok(acc.max(n)),
                        }
                    })?;
                    Ok(Value::Int(n))
                }
                ("set", [v, k, new]) => {
                    let v = self.eval(*v, frame, d)?;
                    let values = v.list()?;
                    let k = usize::try_from(self.eval(*k, frame, d)?.int()?).map_err(|_| TYPE)?;
                    if k >= values.len() {
                        return Err(TYPE);
                    }
                    self.budget.cells(values.len())?;
                    let mut values = values.to_vec();
                    values[k] = self.eval(*new, frame, d)?;
                    list(values)
                }
                ("fold", [v, init, body]) => {
                    let v = self.eval(*v, frame, d)?;
                    let mut acc = self.eval(*init, frame, d)?;
                    for (i, x) in v.list()?.iter().enumerate() {
                        acc = self.eval(
                            *body,
                            &Frame {
                                x: Some(x),
                                i: Some(i),
                                acc: Some(&acc),
                            },
                            d,
                        )?;
                    }
                    Ok(acc)
                }
                ("map", [v, body]) => {
                    let v = self.eval(*v, frame, d)?;
                    let items = v.list()?;
                    self.budget.cells(items.len())?;
                    list(
                        items
                            .iter()
                            .enumerate()
                            .map(|(i, x)| {
                                self.eval(
                                    *body,
                                    &Frame {
                                        x: Some(x),
                                        i: Some(i),
                                        acc: frame.acc,
                                    },
                                    d,
                                )
                            })
                            .collect::<R<_>>()?,
                    )
                }
                _ => Err(TYPE),
            },
        }
    }
}

// Numerical outputs only. Do not expand shared subtrees before checking limits.
fn result(v: Value) -> R<J> {
    let result = if let Value::List(items, _) = v {
        if items.len() > MAX_RESULT_ITEMS {
            return Err(OUTPUT);
        }
        J::Array(
            items
                .iter()
                .map(|v| Ok(J::Number(v.int().map_err(|_| OUTPUT)?.to_string())))
                .collect::<R<_>>()?,
        )
    } else {
        J::Number(v.int().map_err(|_| OUTPUT)?.to_string())
    };
    if json::stringify(&result).len() > MAX_RESULT_BYTES {
        return Err(OUTPUT);
    }
    Ok(result)
}

fn calculate(expr: &str, vars: BTreeMap<String, Value>, budget: &mut Budget) -> R<J> {
    let mut parser = Parser {
        tokens: tokens(expr)?,
        pos: 0,
        nodes: Vec::new(),
    };
    let mut steps = Vec::new();
    let final_expr = loop {
        let key = parser.peek();
        let assignment = name(key) && parser.tokens.get(parser.pos + 1) == Some(&"=");
        if assignment {
            parser.pos += 2;
        }
        let id = parser.expr(1, 0)?;
        if !assignment {
            if parser.peek() != "" {
                return Err(SYNTAX);
            }
            break id;
        }
        if matches!(key, "acc" | "x" | "i" | "data") || !parser.take(";") {
            return Err(SYNTAX);
        }
        steps.push((key, id));
    };
    let frame = Frame::default();
    let mut eval = Eval {
        ast: &parser.nodes,
        vars,
        budget,
    };
    for (name, id) in steps {
        let value = eval.eval(id, &frame, 0)?;
        eval.vars.insert(name.to_string(), value);
    }
    result(eval.eval(final_expr, &frame, 0)?)
}

pub(crate) fn validate_success(call: &crate::stream_turn::ToolCall, result: &J) -> R<()> {
    let bad = "PROTOCOL_ERROR";
    let (_, path) = arguments(&call.arguments).map_err(|_| bad)?;
    let fields = result.as_object().ok_or(bad)?;
    if fields.len() != if path.is_some() { 5 } else { 3 }
        || result.get("id").and_then(J::as_str) != Some(call.id.as_str())
        || result.get("ok") != Some(&J::Bool(true))
    {
        return Err(bad);
    }
    if let Some(path) = path {
        let hash = result.get("sha256").and_then(J::as_str).ok_or(bad)?;
        if result.get("path").and_then(J::as_str) != Some(path)
            || hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad);
        }
    }
    let value = result.get("value").ok_or(bad)?;
    let integer = |v: &J| {
        v.as_integer_lexeme()
            .and_then(|s| s.parse::<i128>().ok().filter(|n| n.to_string() == s))
            .is_some()
    };
    let valid = match value {
        J::Array(a) => a.len() <= MAX_RESULT_ITEMS && a.iter().all(integer),
        v => integer(v),
    };
    if !valid || json::stringify(value).len() > MAX_RESULT_BYTES {
        return Err(bad);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(s: &str) -> R<J> {
        calculate(s, BTreeMap::new(), &mut Budget::new())
    }
    fn with_file(s: &str, path: &str, bytes: &[u8]) -> R<J> {
        let mut budget = Budget::new();
        let table = input::load(path, bytes, &mut budget)?;
        calculate(s, BTreeMap::from([("data".into(), table)]), &mut budget)
    }

    #[test]
    fn code_compute_exact_primitives_and_sequential_array_state() {
        for (expr, want) in [
            ("9007199254740993*3-2", "27021597764222977"),
            (
                r#"["03"=="3","03"==3,"part"!="03","part"=="part"]"#,
                "[1,1,1,1]",
            ),
            (
                "v=[3,5,7]; fold(v,[10,0],[acc[0]+x,acc[1]+acc[0]])",
                "[25,41]",
            ),
            ("t=[0,1,1,0]; fold(t,[10,30],set(acc,x,acc[x]-1))", "[8,28]"),
            (
                "n=3; k=map(range(n),if(i==2,-7,4)); [sum(k),min(k),max(k)]",
                "[1,-7,4]",
            ),
            ("[(-23)/5,(-23)%5,if(1,8,1/0),sum([])]", "[-4,-3,8,0]"),
            (
                "-170141183460469231731687303715884105728",
                "-170141183460469231731687303715884105728",
            ),
        ] {
            assert_eq!(json::stringify(&run(expr).unwrap()), want, "{expr}");
        }
    }

    #[test]
    fn code_compute_table_formats_and_inline_literals() {
        let csv = b"team,cost,qty\r\n\"R, D\",100,2\r\n\"R, D\",19,3\r\nops,890,1\r\n";
        let j = br#"{"rows":[{"team":"R, D","cost":100,"qty":2},{"team":"R, D","cost":19,"qty":3},{"team":"ops","cost":890,"qty":1}]}"#;
        let expr = r#"fold(data,0,acc+if(x.team=="R, D",x.cost*x.qty,0))"#;
        assert_eq!(
            with_file(expr, "cost.csv", csv).unwrap().as_u64(),
            Some(257)
        );
        assert_eq!(
            with_file(
                &expr.replace("fold(data,", "fold(data.rows,"),
                "cost.json",
                j
            )
            .unwrap()
            .as_u64(),
            Some(257)
        );
        assert_eq!(
            run("sum(map([[100,2],[19,3]], x[0]*x[1]))")
                .unwrap()
                .as_u64(),
            Some(257)
        );
        let tsv = b"label\tqty\r\n\"a\t\"\"b\"\"\n.\"\t37\r\n";
        assert_eq!(
            with_file("data[0].qty", "stock.tsv", tsv).unwrap().as_u64(),
            Some(37)
        );
        for bad in [
            "a,a\n1,2",
            "a,b\n1",
            "a\n\"unclosed",
            "a\n\"v\"after",
            "a\na\"b",
        ] {
            assert_eq!(
                with_file("len(data)", "stock.csv", bad.as_bytes()),
                Err(INPUT)
            );
        }
    }

    #[test]
    fn code_compute_limits_unsupported_operations_and_numeric_faults() {
        for expr in [
            "1/0",
            "170141183460469231731687303715884105727+1",
            "-(-170141183460469231731687303715884105728)",
        ] {
            assert_eq!(run(expr), Err(MATH));
        }
        for expr in [
            "range(2049)",
            "fold(range(512),[],[acc])",
            "map(range(512),sum(range(512)))",
        ] {
            assert_eq!(run(expr), Err(LIMIT), "{expr}");
        }
        assert_eq!(
            run(&format!("{}1{}", "(".repeat(40), ")".repeat(40))),
            Err(LIMIT)
        );
        for expr in ["eval(7)", "open(1)", "data", "[2][4]", "acc"] {
            assert_eq!(run(expr), Err(TYPE));
        }
        assert_eq!(run("range(129)"), Err(OUTPUT));
        assert_eq!(
            with_file("len(data)", "table.json", &vec![b' '; SOURCE_BYTES + 1]),
            Err(LIMIT)
        );
        assert_eq!(with_file("data[0]+1", "table.json", b"[4.5]"), Err(TYPE));
    }
}
