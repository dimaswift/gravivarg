//! The small expression language of panel documents, and `{...}` templates over JSON values.
//!
//! A panel property is JSON. A string in it may hold `{expression}` parts:
//! - a string that is exactly one `{expr}` gives the expression's value with its type
//!   (`"{sim.paused}"` → `true`, `"{catalog.kinds}"` → the array);
//! - otherwise the parts are formatted and joined (`"Tick {sim.tick} at x{sim.timescale}"`);
//! - `{{` and `}}` are literal braces.
//!
//! Expressions: paths (`a.b[0].c`, `a["k"]`), literals (`1.5`, `'text'`, `true`, `null`,
//! `[1, 2]`), `! -`, `* / %`, `+ -`, `== != < <= > >=`, `&&`, `||`, `c ? a : b`, and the
//! functions in [`FUNCTIONS`]. Evaluation never fails: a missing path or a type that does not
//! fit gives `null`, because the data a panel shows may not be there yet. Parsing does fail,
//! with the position, when a panel is defined.
use serde_json::{Map, Number, Value};
use std::borrow::Cow;

/// Longest expression or template source, in bytes.
pub const MAX_SOURCE: usize = 4096;
/// Deepest nesting of an expression (parentheses, calls, operators).
pub const MAX_DEPTH: usize = 48;
/// Longest array `range()` makes and longest string an expression builds.
pub const MAX_RANGE: usize = 10_000;
pub const MAX_STRING: usize = 1 << 20;

/// Name, signature and meaning of every function (also what `ui.kinds` lists).
pub const FUNCTIONS: &[(&str, &str, &str)] = &[
    ("len", "len(x)", "characters of a string, items of an array or object; 0 otherwise"),
    ("str", "str(x)", "x as text"),
    ("num", "num(x)", "x as a number (a numeric string is parsed); null otherwise"),
    ("int", "int(x)", "x as a whole number, rounded toward zero"),
    ("fmt", "fmt(x, digits)", "number with that many decimals, as text"),
    ("round", "round(x, digits = 0)", "rounded number"),
    ("floor", "floor(x)", "largest whole number <= x"),
    ("ceil", "ceil(x)", "smallest whole number >= x"),
    ("abs", "abs(x)", "absolute value"),
    ("min", "min(a, b, ...)", "smallest number"),
    ("max", "max(a, b, ...)", "largest number"),
    ("clamp", "clamp(x, lo, hi)", "x limited to lo..hi"),
    ("contains", "contains(hay, needle)", "text contains text, array contains value, object has key"),
    ("icontains", "icontains(hay, needle)", "text contains text, ignoring case (search boxes)"),
    ("lower", "lower(s)", "lower-case text"),
    ("upper", "upper(s)", "upper-case text"),
    ("starts_with", "starts_with(s, prefix)", "text starts with prefix"),
    ("ends_with", "ends_with(s, suffix)", "text ends with suffix"),
    ("join", "join(array, sep = ', ')", "items as text, joined"),
    ("keys", "keys(object)", "the object's keys, sorted"),
    ("values", "values(object)", "the object's values, in key order"),
    ("has", "has(object, key)", "object has the key"),
    ("get", "get(x, key, fallback = null)", "x[key], or the fallback when missing or null"),
    ("default", "default(x, fallback)", "x, or the fallback when x is null"),
    ("range", "range(n)", "[0, 1, ..., n - 1]"),
    ("find", "find(array, key, value)", "first object in the array whose key equals value; null if none"),
    ("where", "where(array, key, value)", "the objects in the array whose key equals value"),
    ("pluck", "pluck(array, key)", "array of x[key] for every object x"),
    ("index_of", "index_of(array, value)", "position of the value, -1 if absent"),
    ("slice", "slice(x, from, to = len)", "part of an array or text"),
];

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Lit(Value),
    /// A variable and the keys / indices applied to it.
    Path(String, Vec<Seg>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(&'static str, Vec<Expr>),
    Array(Vec<Expr>),
    /// `(expr).key` / `(expr)[i]`: indexing a computed value.
    Index(Box<Expr>, Vec<Seg>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Seg {
    Key(String),
    At(Box<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// What an expression is evaluated against: named values (a panel's data sources, `state`,
/// `ui`) in `vars`, and loop variables (innermost last) in `locals`, which shadow them.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub vars: &'a [(&'a str, &'a Value)],
    pub locals: &'a [(String, Value)],
}

impl<'a> Scope<'a> {
    pub fn lookup(&self, name: &str) -> Option<&'a Value> {
        let local = self.locals.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v);
        local.or_else(|| self.vars.iter().find(|(k, _)| *k == name).map(|(_, v)| *v))
    }
}

/// The fields of a JSON object as [`Scope::vars`] (tests, and callers that hold one object).
pub fn vars_of(root: &Map<String, Value>) -> Vec<(&str, &Value)> {
    root.iter().map(|(k, v)| (k.as_str(), v)).collect()
}

// ------------------------------------------------------------------------------------- parse

#[derive(Clone, Debug, PartialEq)]
pub struct ParseError {
    pub message: String,
    /// Byte offset in the source.
    pub at: usize,
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at character {}", self.message, self.at + 1)
    }
}

struct Parser<'s> {
    src: &'s [u8],
    text: &'s str,
    pos: usize,
    depth: usize,
}

impl Expr {
    /// Parse one expression (the inside of `{...}`).
    pub fn parse(text: &str) -> Result<Expr, ParseError> {
        if text.len() > MAX_SOURCE {
            return Err(ParseError { message: format!("expression longer than {MAX_SOURCE} bytes"), at: 0 });
        }
        let mut p = Parser { src: text.as_bytes(), text, pos: 0, depth: 0 };
        let e = p.expr()?;
        p.ws();
        if p.pos < p.src.len() {
            return Err(p.err("unexpected text after the expression"));
        }
        Ok(e)
    }
}

impl<'s> Parser<'s> {
    fn err(&self, m: &str) -> ParseError {
        ParseError { message: m.to_string(), at: self.pos.min(self.src.len()) }
    }
    fn ws(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.src.get(self.pos).copied()
    }
    fn eat(&mut self, tok: &str) -> bool {
        self.ws();
        if self.src[self.pos..].starts_with(tok.as_bytes()) {
            self.pos += tok.len();
            true
        } else {
            false
        }
    }
    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { Err(self.err(&format!("expression nested deeper than {MAX_DEPTH}"))) } else { Ok(()) }
    }

    fn expr(&mut self) -> Result<Expr, ParseError> {
        self.enter()?;
        let c = self.or()?;
        let e = if self.eat("?") {
            let a = self.expr()?;
            if !self.eat(":") {
                return Err(self.err("expected ':' of 'condition ? a : b'"));
            }
            let b = self.expr()?;
            Expr::Cond(Box::new(c), Box::new(a), Box::new(b))
        } else {
            c
        };
        self.depth -= 1;
        Ok(e)
    }
    fn or(&mut self) -> Result<Expr, ParseError> {
        let mut l = self.and()?;
        while self.eat("||") {
            l = Expr::Bin(Op::Or, Box::new(l), Box::new(self.and()?));
        }
        Ok(l)
    }
    fn and(&mut self) -> Result<Expr, ParseError> {
        let mut l = self.cmp()?;
        while self.eat("&&") {
            l = Expr::Bin(Op::And, Box::new(l), Box::new(self.cmp()?));
        }
        Ok(l)
    }
    fn cmp(&mut self) -> Result<Expr, ParseError> {
        let l = self.add()?;
        for (tok, op) in [("==", Op::Eq), ("!=", Op::Ne), ("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt)] {
            if self.eat(tok) {
                return Ok(Expr::Bin(op, Box::new(l), Box::new(self.add()?)));
            }
        }
        Ok(l)
    }
    fn add(&mut self) -> Result<Expr, ParseError> {
        let mut l = self.mul()?;
        loop {
            if self.eat("+") {
                l = Expr::Bin(Op::Add, Box::new(l), Box::new(self.mul()?));
            } else if self.eat("-") {
                l = Expr::Bin(Op::Sub, Box::new(l), Box::new(self.mul()?));
            } else {
                return Ok(l);
            }
        }
    }
    fn mul(&mut self) -> Result<Expr, ParseError> {
        let mut l = self.unary()?;
        loop {
            if self.eat("*") {
                l = Expr::Bin(Op::Mul, Box::new(l), Box::new(self.unary()?));
            } else if self.eat("/") {
                l = Expr::Bin(Op::Div, Box::new(l), Box::new(self.unary()?));
            } else if self.eat("%") {
                l = Expr::Bin(Op::Rem, Box::new(l), Box::new(self.unary()?));
            } else {
                return Ok(l);
            }
        }
    }
    fn unary(&mut self) -> Result<Expr, ParseError> {
        self.enter()?;
        let e = if self.peek() == Some(b'!') && self.src.get(self.pos + 1) != Some(&b'=') {
            self.pos += 1;
            Expr::Not(Box::new(self.unary()?))
        } else if self.eat("-") {
            Expr::Neg(Box::new(self.unary()?))
        } else {
            self.postfix()?
        };
        self.depth -= 1;
        Ok(e)
    }
    fn ident(&mut self) -> Option<&'s str> {
        self.ws();
        let start = self.pos;
        while self.pos < self.src.len() && (self.src[self.pos].is_ascii_alphanumeric() || self.src[self.pos] == b'_') {
            self.pos += 1;
        }
        (self.pos > start && !self.src[start].is_ascii_digit()).then(|| &self.text[start..self.pos]).or_else(|| {
            self.pos = start;
            None
        })
    }
    fn segs(&mut self) -> Result<Vec<Seg>, ParseError> {
        let mut segs = Vec::new();
        loop {
            if self.peek() == Some(b'.') {
                self.pos += 1;
                // `.0` indexes like `[0]`
                let start = self.pos;
                while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                if self.pos > start && !self.src.get(self.pos).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                    let n: u64 = self.text[start..self.pos].parse().map_err(|_| self.err("index too large"))?;
                    segs.push(Seg::At(Box::new(Expr::Lit(Value::from(n)))));
                    continue;
                }
                self.pos = start;
                let Some(k) = self.ident() else { return Err(self.err("expected a name after '.'")) };
                segs.push(Seg::Key(k.to_string()));
            } else if self.peek() == Some(b'[') {
                self.pos += 1;
                let e = self.expr()?;
                if !self.eat("]") {
                    return Err(self.err("expected ']'"));
                }
                segs.push(Seg::At(Box::new(e)));
            } else {
                return Ok(segs);
            }
        }
    }
    fn args(&mut self, close: &str) -> Result<Vec<Expr>, ParseError> {
        let mut out = Vec::new();
        if self.eat(close) {
            return Ok(out);
        }
        loop {
            out.push(self.expr()?);
            if self.eat(close) {
                return Ok(out);
            }
            if !self.eat(",") {
                return Err(self.err(&format!("expected ',' or '{close}'")));
            }
        }
    }
    fn postfix(&mut self) -> Result<Expr, ParseError> {
        let Some(c) = self.peek() else { return Err(self.err("expected a value")) };
        let prim = match c {
            b'(' => {
                self.pos += 1;
                let e = self.expr()?;
                if !self.eat(")") {
                    return Err(self.err("expected ')'"));
                }
                e
            }
            b'[' => {
                self.pos += 1;
                Expr::Array(self.args("]")?)
            }
            b'\'' | b'"' => Expr::Lit(Value::String(self.string(c)?)),
            b'0'..=b'9' | b'.' => Expr::Lit(self.number()?),
            _ => {
                let at = self.pos;
                let Some(name) = self.ident() else { return Err(self.err("expected a value")) };
                match name {
                    "true" => Expr::Lit(Value::Bool(true)),
                    "false" => Expr::Lit(Value::Bool(false)),
                    "null" => Expr::Lit(Value::Null),
                    _ if self.peek() == Some(b'(') => {
                        self.pos += 1;
                        let Some((f, _, _)) = FUNCTIONS.iter().find(|(f, _, _)| *f == name) else {
                            self.pos = at;
                            let similar = gv_core::registry::similar(name, FUNCTIONS.iter().map(|f| f.0));
                            return Err(self.err(&format!("unknown function '{name}' (similar: {similar:?}; ui.kinds lists them)")));
                        };
                        Expr::Call(f, self.args(")")?)
                    }
                    _ => {
                        let segs = self.segs()?;
                        return Ok(Expr::Path(name.to_string(), segs));
                    }
                }
            }
        };
        let segs = self.segs()?;
        Ok(if segs.is_empty() { prim } else { Expr::Index(Box::new(prim), segs) })
    }
    fn string(&mut self, quote: u8) -> Result<String, ParseError> {
        self.pos += 1;
        let mut out = String::new();
        let mut chars = self.text[self.pos..].char_indices();
        while let Some((i, ch)) = chars.next() {
            match ch {
                c if c as u32 == quote as u32 => {
                    self.pos += i + 1;
                    return Ok(out);
                }
                '\\' => match chars.next() {
                    Some((_, 'n')) => out.push('\n'),
                    Some((_, 't')) => out.push('\t'),
                    Some((_, c)) => out.push(c),
                    None => break,
                },
                c => out.push(c),
            }
        }
        self.pos = self.src.len();
        Err(self.err("text without its closing quote"))
    }
    fn number(&mut self) -> Result<Value, ParseError> {
        let start = self.pos;
        while self.pos < self.src.len() && (self.src[self.pos].is_ascii_digit() || self.src[self.pos] == b'.') {
            // `1.foo` is not a number followed by a key: stop at a '.' that no digit follows
            if self.src[self.pos] == b'.' && !self.src.get(self.pos + 1).is_some_and(u8::is_ascii_digit) {
                break;
            }
            self.pos += 1;
        }
        if self.pos < self.src.len() && (self.src[self.pos] == b'e' || self.src[self.pos] == b'E') {
            let save = self.pos;
            self.pos += 1;
            if self.pos < self.src.len() && (self.src[self.pos] == b'+' || self.src[self.pos] == b'-') {
                self.pos += 1;
            }
            let digits = self.pos;
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == digits {
                self.pos = save;
            }
        }
        let s = &self.text[start..self.pos];
        match s.parse::<f64>() {
            Ok(n) if n.is_finite() && !s.is_empty() => Ok(number(n)),
            _ => {
                self.pos = start;
                Err(self.err("not a number"))
            }
        }
    }
}

// -------------------------------------------------------------------------------------- eval

/// A finite number as JSON: whole numbers in the exact range as integers (`1`, not `1.0`).
pub fn number(n: f64) -> Value {
    if !n.is_finite() {
        Value::Null
    } else if n == n.trunc() && n.abs() < 9_007_199_254_740_992.0 {
        Value::from(n as i64)
    } else {
        Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// A value as display text: strings as they are, whole numbers without a fraction, other
/// numbers with at most 6 decimals, `null` as nothing, arrays and objects as JSON.
pub fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(x) if n.is_f64() => {
                let s = format!("{x:.6}");
                let s = s.trim_end_matches('0').trim_end_matches('.');
                if s == "-0" { "0".to_string() } else { s.to_string() }
            }
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

fn as_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as u8 as f64),
        _ => None,
    }
}

fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

fn index<'a>(v: &'a Value, key: &Value) -> Option<&'a Value> {
    match (v, key) {
        (Value::Object(o), Value::String(k)) => o.get(k),
        (Value::Array(a), Value::Number(n)) => {
            let i = n.as_f64()?;
            if i != i.trunc() {
                return None;
            }
            let i = if i < 0.0 { a.len() as f64 + i } else { i };
            (i >= 0.0 && i < a.len() as f64).then(|| &a[i as usize])
        }
        _ => None,
    }
}

fn capped(mut s: String) -> String {
    if s.len() > MAX_STRING {
        let mut cut = MAX_STRING;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

impl Expr {
    /// Evaluate against `scope`. Never fails: see the module docs.
    pub fn eval<'a>(&'a self, scope: &Scope<'a>) -> Cow<'a, Value> {
        const NULL: &Value = &Value::Null;
        match self {
            Expr::Lit(v) => Cow::Borrowed(v),
            Expr::Path(name, segs) => {
                let Some(mut cur) = scope.lookup(name) else { return Cow::Borrowed(NULL) };
                for s in segs {
                    let next = match s {
                        Seg::Key(k) => match cur {
                            Value::Object(o) => o.get(k),
                            _ => None,
                        },
                        Seg::At(e) => index(cur, &e.eval(scope)),
                    };
                    match next {
                        Some(v) => cur = v,
                        None => return Cow::Borrowed(NULL),
                    }
                }
                Cow::Borrowed(cur)
            }
            Expr::Index(base, segs) => {
                let mut cur = base.eval(scope).into_owned();
                for s in segs {
                    let next = match s {
                        Seg::Key(k) => match &mut cur {
                            Value::Object(o) => o.remove(k),
                            _ => None,
                        },
                        Seg::At(e) => index(&cur, &e.eval(scope)).cloned(),
                    };
                    match next {
                        Some(v) => cur = v,
                        None => return Cow::Borrowed(NULL),
                    }
                }
                Cow::Owned(cur)
            }
            Expr::Not(e) => Cow::Owned(Value::Bool(!truthy(&e.eval(scope)))),
            Expr::Neg(e) => Cow::Owned(as_num(&e.eval(scope)).map_or(Value::Null, |n| number(-n))),
            Expr::Cond(c, a, b) => {
                if truthy(&c.eval(scope)) {
                    a.eval(scope)
                } else {
                    b.eval(scope)
                }
            }
            Expr::Array(items) => Cow::Owned(Value::Array(items.iter().map(|e| e.eval(scope).into_owned()).collect())),
            Expr::Bin(op, l, r) => {
                let a = l.eval(scope);
                match op {
                    Op::And => return if truthy(&a) { r.eval(scope) } else { a },
                    Op::Or => return if truthy(&a) { a } else { r.eval(scope) },
                    _ => {}
                }
                let b = r.eval(scope);
                Cow::Owned(binary(*op, &a, &b))
            }
            Expr::Call(name, args) => {
                let vals: Vec<Cow<'a, Value>> = args.iter().map(|a| a.eval(scope)).collect();
                Cow::Owned(call(name, &vals))
            }
        }
    }
}

fn binary(op: Op, a: &Value, b: &Value) -> Value {
    match op {
        Op::Eq => Value::Bool(equal(a, b)),
        Op::Ne => Value::Bool(!equal(a, b)),
        Op::Lt | Op::Le | Op::Gt | Op::Ge => {
            let ord = match (a, b) {
                (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
                _ => match (as_num(a), as_num(b)) {
                    (Some(x), Some(y)) => x.partial_cmp(&y),
                    _ => None,
                },
            };
            Value::Bool(ord.is_some_and(|o| match op {
                Op::Lt => o.is_lt(),
                Op::Le => o.is_le(),
                Op::Gt => o.is_gt(),
                _ => o.is_ge(),
            }))
        }
        Op::Add => match (a, b) {
            (Value::String(_), _) | (_, Value::String(_)) => Value::String(capped(text(a) + &text(b))),
            (Value::Array(x), Value::Array(y)) if x.len() + y.len() <= MAX_RANGE => Value::Array(x.iter().chain(y).cloned().collect()),
            _ => arith(a, b, |x, y| x + y),
        },
        Op::Sub => arith(a, b, |x, y| x - y),
        Op::Mul => arith(a, b, |x, y| x * y),
        Op::Div => arith(a, b, |x, y| x / y),
        Op::Rem => arith(a, b, |x, y| x % y),
        Op::And | Op::Or => Value::Null,
    }
}

fn arith(a: &Value, b: &Value, f: impl Fn(f64, f64) -> f64) -> Value {
    match (as_num(a), as_num(b)) {
        (Some(x), Some(y)) => number(f(x, y)),
        _ => Value::Null,
    }
}

fn call(name: &str, a: &[Cow<'_, Value>]) -> Value {
    let arg = |i: usize| a.get(i).map_or(&Value::Null, |v| v.as_ref());
    let num = |i: usize| as_num(arg(i));
    let num1 = |f: fn(f64) -> f64| num(0).map_or(Value::Null, |x| number(f(x)));
    let s = |i: usize| text(arg(i));
    match name {
        "len" => Value::from(match arg(0) {
            Value::String(s) => s.chars().count(),
            Value::Array(x) => x.len(),
            Value::Object(o) => o.len(),
            _ => 0,
        }),
        "str" => Value::String(s(0)),
        "num" => match arg(0) {
            Value::String(t) => t.trim().parse::<f64>().map_or(Value::Null, number),
            v => as_num(v).map_or(Value::Null, number),
        },
        "int" => num1(f64::trunc),
        "floor" => num1(f64::floor),
        "ceil" => num1(f64::ceil),
        "abs" => num1(f64::abs),
        "fmt" => match num(0) {
            Some(x) if x.is_finite() => Value::String(format!("{:.*}", num(1).unwrap_or(0.0).clamp(0.0, 12.0) as usize, x)),
            _ => Value::String(String::new()),
        },
        "round" => match num(0) {
            Some(x) => {
                let m = 10f64.powi(num(1).unwrap_or(0.0).clamp(0.0, 12.0) as i32);
                number((x * m).round() / m)
            }
            None => Value::Null,
        },
        "min" | "max" => {
            let mut it = a.iter().filter_map(|v| as_num(v));
            let Some(first) = it.next() else { return Value::Null };
            number(it.fold(first, |m, x| if name == "min" { m.min(x) } else { m.max(x) }))
        }
        "clamp" => match (num(0), num(1), num(2)) {
            (Some(x), Some(lo), Some(hi)) if lo <= hi => number(x.clamp(lo, hi)),
            (Some(x), _, _) => number(x),
            _ => Value::Null,
        },
        "contains" => Value::Bool(match arg(0) {
            Value::String(h) => h.contains(&s(1)),
            Value::Array(x) => x.iter().any(|v| equal(v, arg(1))),
            Value::Object(o) => o.contains_key(&s(1)),
            _ => false,
        }),
        "icontains" => Value::Bool(s(0).to_lowercase().contains(&s(1).to_lowercase())),
        "lower" => Value::String(s(0).to_lowercase()),
        "upper" => Value::String(s(0).to_uppercase()),
        "starts_with" => Value::Bool(s(0).starts_with(&s(1))),
        "ends_with" => Value::Bool(s(0).ends_with(&s(1))),
        "join" => match arg(0) {
            Value::Array(x) => {
                let sep = if a.len() > 1 { s(1) } else { ", ".to_string() };
                Value::String(capped(x.iter().map(text).collect::<Vec<_>>().join(&sep)))
            }
            v => Value::String(text(v)),
        },
        "keys" => match arg(0) {
            Value::Object(o) => Value::Array(o.keys().map(|k| Value::String(k.clone())).collect()),
            _ => Value::Array(Vec::new()),
        },
        "values" => match arg(0) {
            Value::Object(o) => Value::Array(o.values().cloned().collect()),
            _ => Value::Array(Vec::new()),
        },
        "has" => Value::Bool(matches!(arg(0), Value::Object(o) if o.contains_key(&s(1)))),
        "get" => match index(arg(0), arg(1)) {
            Some(v) if !v.is_null() => v.clone(),
            _ => arg(2).clone(),
        },
        "default" => {
            if arg(0).is_null() {
                arg(1).clone()
            } else {
                arg(0).clone()
            }
        }
        "range" => {
            let n = num(0).unwrap_or(0.0).clamp(0.0, MAX_RANGE as f64) as usize;
            Value::Array((0..n).map(Value::from).collect())
        }
        "find" | "where" => {
            let Value::Array(x) = arg(0) else { return if name == "find" { Value::Null } else { Value::Array(Vec::new()) } };
            let mut hits = x.iter().filter(|o| index(o, arg(1)).is_some_and(|v| equal(v, arg(2))));
            if name == "find" { hits.next().cloned().unwrap_or(Value::Null) } else { Value::Array(hits.cloned().collect()) }
        }
        "pluck" => match arg(0) {
            Value::Array(x) => Value::Array(x.iter().map(|o| index(o, arg(1)).cloned().unwrap_or(Value::Null)).collect()),
            _ => Value::Array(Vec::new()),
        },
        "index_of" => match arg(0) {
            Value::Array(x) => Value::from(x.iter().position(|v| equal(v, arg(1))).map_or(-1, |i| i as i64)),
            _ => Value::from(-1),
        },
        "slice" => {
            let bounds = |len: usize| {
                let fix = |v: Option<f64>, d: usize| match v {
                    Some(i) if i < 0.0 => (len as f64 + i).max(0.0) as usize,
                    Some(i) => (i as usize).min(len),
                    None => d,
                };
                let (from, to) = (fix(num(1), 0), fix(if a.len() > 2 { num(2) } else { None }, len));
                (from.min(to), to)
            };
            match arg(0) {
                Value::Array(x) => {
                    let (f, t) = bounds(x.len());
                    Value::Array(x[f..t].to_vec())
                }
                Value::String(t) => {
                    let chars: Vec<char> = t.chars().collect();
                    let (f, e) = bounds(chars.len());
                    Value::String(chars[f..e].iter().collect())
                }
                _ => Value::Null,
            }
        }
        _ => Value::Null,
    }
}

// ---------------------------------------------------------------------------------- template

/// A JSON value whose strings may hold `{expr}` parts, parsed once.
#[derive(Clone, Debug, PartialEq)]
pub enum Template {
    Const(Value),
    /// The whole string is one `{expr}`: the value keeps its type.
    Expr(Expr),
    /// Text and expressions, joined as text.
    Parts(Vec<Part>),
    Array(Vec<Template>),
    Object(Vec<(String, Template)>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    Expr(Expr),
}

impl Template {
    /// Parse the templates inside a JSON value. Errors say which string, and where in it.
    pub fn parse(v: &Value) -> Result<Template, String> {
        Ok(match v {
            Value::String(s) => Self::parse_str(s)?,
            Value::Array(a) => {
                let items = a.iter().map(Self::parse).collect::<Result<Vec<_>, _>>()?;
                if items.iter().all(|t| matches!(t, Template::Const(_))) { Template::Const(v.clone()) } else { Template::Array(items) }
            }
            Value::Object(o) => {
                let fields = o.iter().map(|(k, v)| Self::parse(v).map(|t| (k.clone(), t))).collect::<Result<Vec<_>, _>>()?;
                if fields.iter().all(|(_, t)| matches!(t, Template::Const(_))) {
                    Template::Const(v.clone())
                } else {
                    Template::Object(fields)
                }
            }
            other => Template::Const(other.clone()),
        })
    }

    pub fn parse_str(s: &str) -> Result<Template, String> {
        if s.len() > MAX_SOURCE {
            return Err(format!("text longer than {MAX_SOURCE} bytes"));
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut text = String::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'{' if b.get(i + 1) == Some(&b'{') => {
                    text.push('{');
                    i += 2;
                }
                b'}' if b.get(i + 1) == Some(&b'}') => {
                    text.push('}');
                    i += 2;
                }
                b'{' => {
                    // the closing brace: the first '}' outside quotes
                    let mut j = i + 1;
                    let mut quote = 0u8;
                    while j < b.len() && (quote != 0 || b[j] != b'}') {
                        if quote != 0 {
                            if b[j] == b'\\' {
                                j += 1;
                            } else if b[j] == quote {
                                quote = 0;
                            }
                        } else if b[j] == b'\'' || b[j] == b'"' {
                            quote = b[j];
                        }
                        j += 1;
                    }
                    if j >= b.len() {
                        return Err(format!(
                            "'{{' at character {} of \"{s}\" has no closing '}}' (write '{{{{' for a literal brace)",
                            i + 1
                        ));
                    }
                    let e = Expr::parse(&s[i + 1..j])
                        .map_err(|e| format!("in \"{s}\": {} (the expression starts at character {})", e, i + 2))?;
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text)));
                    }
                    parts.push(Part::Expr(e));
                    i = j + 1;
                }
                b'}' => return Err(format!("'}}' at character {} of \"{s}\" closes nothing (write '}}}}' for a literal brace)", i + 1)),
                _ => {
                    let ch = s[i..].chars().next().expect("in bounds");
                    text.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        Ok(match parts.len() {
            0 => Template::Const(Value::String(String::new())),
            1 => match parts.pop().expect("one part") {
                Part::Text(t) => Template::Const(Value::String(t)),
                Part::Expr(e) => Template::Expr(e),
            },
            _ => Template::Parts(parts),
        })
    }

    pub fn eval(&self, scope: &Scope<'_>) -> Value {
        match self {
            Template::Const(v) => v.clone(),
            Template::Expr(e) => e.eval(scope).into_owned(),
            Template::Parts(parts) => {
                let mut out = String::new();
                for p in parts {
                    match p {
                        Part::Text(t) => out.push_str(t),
                        Part::Expr(e) => out.push_str(&text(&e.eval(scope))),
                    }
                }
                Value::String(capped(out))
            }
            Template::Array(items) => Value::Array(items.iter().map(|t| t.eval(scope)).collect()),
            Template::Object(fields) => Value::Object(fields.iter().map(|(k, t)| (k.clone(), t.eval(scope))).collect()),
        }
    }

    pub fn is_const(&self) -> bool {
        matches!(self, Template::Const(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(src: &str, root: Value) -> Value {
        let root = root.as_object().cloned().unwrap_or_default();
        Expr::parse(src).unwrap_or_else(|e| panic!("{src}: {e}")).eval(&Scope { vars: &vars_of(&root), locals: &[] }).into_owned()
    }
    fn tpl(src: &str, root: Value) -> Value {
        let root = root.as_object().cloned().unwrap_or_default();
        Template::parse_str(src).unwrap_or_else(|e| panic!("{src}: {e}")).eval(&Scope { vars: &vars_of(&root), locals: &[] })
    }

    #[test]
    fn paths_and_literals() {
        let d = json!({"sim": {"tick": 12, "paused": true, "name": "Ada"}, "list": [10, 20, {"k": "v"}], "m": {"a b": 1}});
        assert_eq!(ev("sim.tick", d.clone()), json!(12));
        assert_eq!(ev("list[1]", d.clone()), json!(20));
        assert_eq!(ev("list.1", d.clone()), json!(20));
        assert_eq!(ev("list[-1].k", d.clone()), json!("v"));
        assert_eq!(ev("m['a b']", d.clone()), json!(1));
        assert_eq!(ev("list[sim.tick - 12]", d.clone()), json!(10));
        assert_eq!(ev("nothing.here[3].at_all", d.clone()), json!(null));
        assert_eq!(ev("list[7]", d.clone()), json!(null));
        assert_eq!(ev("sim.tick.deeper", d.clone()), json!(null));
        assert_eq!(ev("[1, 'two', sim.paused]", d.clone()), json!([1, "two", true]));
        assert_eq!(ev("[1, 2, 3][1]", d.clone()), json!(2));
        assert_eq!(ev("\"say \\\"hi\\\"\"", d), json!("say \"hi\""));
    }

    #[test]
    fn operators() {
        let d = json!({"a": 7, "b": 2, "s": "x", "t": true, "n": null});
        assert_eq!(ev("a + b * 2", d.clone()), json!(11));
        assert_eq!(ev("(a + b) * 2", d.clone()), json!(18));
        assert_eq!(ev("a / b", d.clone()), json!(3.5));
        assert_eq!(ev("a % b", d.clone()), json!(1));
        assert_eq!(ev("-a + 1", d.clone()), json!(-6));
        assert_eq!(ev("a / 0", d.clone()), json!(null), "no infinity in JSON");
        assert_eq!(ev("s + a", d.clone()), json!("x7"));
        assert_eq!(ev("a + n", d.clone()), json!(null));
        assert_eq!(ev("a > b && s == 'x'", d.clone()), json!(true));
        assert_eq!(ev("a < b || !t", d.clone()), json!(false));
        assert_eq!(ev("a != 7", d.clone()), json!(false));
        assert_eq!(ev("a == 7.0", d.clone()), json!(true));
        assert_eq!(ev("n || 'fallback'", d.clone()), json!("fallback"));
        assert_eq!(ev("t && a", d.clone()), json!(7));
        assert_eq!(ev("a > 5 ? 'big' : 'small'", d.clone()), json!("big"));
        assert_eq!(ev("n ? 1 : t ? 2 : 3", d.clone()), json!(2));
        assert_eq!(ev("'b' > 'a'", d.clone()), json!(true));
        assert_eq!(ev("s < 3", d), json!(false), "no order between text and a number");
    }

    #[test]
    fn functions() {
        let d = json!({"kinds": [{"name": "gear", "r": 0.03}, {"name": "rod", "r": 0.01}], "q": "GE", "o": {"b": 1, "a": 2}});
        assert_eq!(ev("len(kinds)", d.clone()), json!(2));
        assert_eq!(ev("len('héllo')", d.clone()), json!(5));
        assert_eq!(ev("find(kinds, 'name', 'rod').r", d.clone()), json!(0.01));
        assert_eq!(ev("find(kinds, 'name', 'cam')", d.clone()), json!(null));
        assert_eq!(ev("pluck(kinds, 'name')", d.clone()), json!(["gear", "rod"]));
        assert_eq!(ev("len(where(kinds, 'name', 'gear'))", d.clone()), json!(1));
        assert_eq!(ev("icontains(kinds[0].name, q)", d.clone()), json!(true));
        assert_eq!(ev("contains(pluck(kinds, 'name'), 'rod')", d.clone()), json!(true));
        assert_eq!(ev("keys(o)", d.clone()), json!(["a", "b"]));
        assert_eq!(ev("join(keys(o), '-')", d.clone()), json!("a-b"));
        assert_eq!(ev("fmt(1 / 3, 2)", d.clone()), json!("0.33"));
        assert_eq!(ev("round(2.5)", d.clone()), json!(3));
        assert_eq!(ev("round(1.2345, 2)", d.clone()), json!(1.23));
        assert_eq!(ev("clamp(9, 0, 4)", d.clone()), json!(4));
        assert_eq!(ev("min(3, 1, 2) + max(3, 1, 2)", d.clone()), json!(4));
        assert_eq!(ev("range(3)", d.clone()), json!([0, 1, 2]));
        assert_eq!(ev("len(range(1e12))", d.clone()), json!(MAX_RANGE));
        assert_eq!(ev("slice([1, 2, 3, 4], 1, 3)", d.clone()), json!([2, 3]));
        assert_eq!(ev("slice('héllo', -2)", d.clone()), json!("lo"));
        assert_eq!(ev("default(o.zzz, 5)", d.clone()), json!(5));
        assert_eq!(ev("get(o, 'b', 9) + get(o, 'c', 9)", d.clone()), json!(10));
        assert_eq!(ev("index_of(pluck(kinds, 'name'), 'rod')", d.clone()), json!(1));
        assert_eq!(ev("num('1.5') + int(2.9)", d.clone()), json!(3.5));
        assert_eq!(ev("upper(q) + lower(q)", d), json!("GEge"));
    }

    #[test]
    fn templates() {
        let d = json!({"sim": {"tick": 12, "speed": 0.5, "paused": false}, "list": [1, 2]});
        assert_eq!(tpl("{sim.paused}", d.clone()), json!(false), "one expression keeps its type");
        assert_eq!(tpl("{list}", d.clone()), json!([1, 2]));
        assert_eq!(tpl("Tick {sim.tick} at x{sim.speed}", d.clone()), json!("Tick 12 at x0.5"));
        assert_eq!(tpl("{{literal}} {sim.tick}", d.clone()), json!("{literal} 12"));
        assert_eq!(tpl("{sim.paused ? '}' : '{'}", d.clone()), json!("{"), "braces inside quotes");
        assert_eq!(tpl("plain", d.clone()), json!("plain"));
        assert_eq!(tpl("{1 / 3}", d.clone()).as_f64().map(|x| (x * 1000.0).round()), Some(333.0));
        assert_eq!(tpl("third: {1 / 3}", d.clone()), json!("third: 0.333333"));
        assert_eq!(tpl("{nope}", d.clone()), json!(null));
        assert_eq!(tpl("[{nope}]", d.clone()), json!("[]"), "null is empty text");
        let root = d.as_object().cloned().unwrap();
        let t = Template::parse(&json!({"timescale": "{sim.speed * 2}", "tags": ["a", "{sim.tick}"], "n": 3})).unwrap();
        assert_eq!(t.eval(&Scope { vars: &vars_of(&root), locals: &[] }), json!({"timescale": 1, "tags": ["a", 12], "n": 3}));
        assert!(Template::parse(&json!({"a": [1, "x"]})).unwrap().is_const());
    }

    #[test]
    fn locals_shadow_the_root() {
        let root = json!({"k": "root", "other": 1}).as_object().cloned().unwrap();
        let locals = vec![("k".to_string(), json!({"name": "outer"})), ("k".to_string(), json!({"name": "inner"}))];
        let vars = vars_of(&root);
        let s = Scope { vars: &vars, locals: &locals };
        assert_eq!(Expr::parse("k.name").unwrap().eval(&s).into_owned(), json!("inner"));
        assert_eq!(Expr::parse("other").unwrap().eval(&s).into_owned(), json!(1));
    }

    #[test]
    fn parse_errors_say_where() {
        for (src, needle) in [
            ("a +", "expected a value"),
            ("(a", "expected ')'"),
            ("a ? b", "expected ':'"),
            ("nope(1)", "unknown function 'nope'"),
            ("a b", "unexpected text"),
            ("'open", "closing quote"),
            ("a.", "expected a name"),
            ("len(1", "expected ',' or ')'"),
        ] {
            let e = Expr::parse(src).expect_err(src);
            assert!(e.message.contains(needle), "{src}: {e}");
        }
        assert!(Expr::parse("lenn(1)").unwrap_err().message.contains("len"), "names the similar function");
        assert!(Template::parse_str("a {b").unwrap_err().contains("no closing"));
        assert!(Template::parse_str("a } b").unwrap_err().contains("closes nothing"));
        assert!(Template::parse_str("x {1 +} y").unwrap_err().contains("expected a value"));
    }

    #[test]
    fn hostile_sources_are_refused_not_crashed() {
        let deep = "(".repeat(5000) + "1" + &")".repeat(5000);
        assert!(Expr::parse(&deep).is_err());
        let nested = "(".repeat(MAX_DEPTH * 2) + "1" + &")".repeat(MAX_DEPTH * 2);
        assert!(Expr::parse(&nested).unwrap_err().message.contains("nested deeper"));
        let unary = "!".repeat(MAX_DEPTH * 2) + "1";
        assert!(Expr::parse(&unary).unwrap_err().message.contains("nested deeper"));
        let long = "1 + ".repeat(2000) + "1";
        assert!(Expr::parse(&long).unwrap_err().message.contains("longer than"));
        // growth by doubling stops at the string limit
        let grow = "s + s + s + s + s + s + s + s";
        let root = json!({"s": "x".repeat(MAX_STRING / 4)}).as_object().cloned().unwrap();
        let v = Expr::parse(grow).unwrap().eval(&Scope { vars: &vars_of(&root), locals: &[] }).into_owned();
        assert_eq!(v.as_str().unwrap().len(), MAX_STRING);
    }
}
