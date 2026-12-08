//! Does a JSON value fit a JSON schema (the subset `schemars` generates for method params and
//! results)? Used to check that methods return what they declare ([`crate::MethodSpec::returns`])
//! and to explain params that fit none of an untagged enum's forms ([`crate::api`]).
//!
//! Supported: `type` (with `null`), `$ref` into `$defs`, `anyOf` / `oneOf` / `allOf`, `const`,
//! `enum`, `properties` / `required` / `additionalProperties`, `items` / `prefixItems` /
//! `minItems` / `maxItems`, integers, `minimum` / `maximum`. Ignored: `pattern`, `format` and
//! the rest (nothing generated here relies on them to tell values apart).
use serde_json::{Map, Value, json};

/// One way a value does not fit.
#[derive(Debug, Clone)]
pub struct Mismatch {
    /// Where, as a program writes it: `from.at[1]`, `entities[0].name` ("" = the value itself).
    pub path: String,
    /// What is wrong there: `expected number, got "x"`, `missing field \`at\``.
    pub problem: String,
    /// Set when the value is one of several forms (an untagged enum) and fits none of them.
    pub union: Option<Union>,
    /// How far the check got before this (deeper = further; a wrong type scores below a wrong
    /// value at the same depth): picks a union's closest form.
    score: u32,
}

/// A value that fits none of the forms of a union, and the form it came closest to.
#[derive(Debug, Clone)]
pub struct Union {
    /// Where the union's value is.
    pub path: String,
    /// The union's type name (`RopePoint`), when it has one.
    pub name: Option<String>,
    /// How many forms it has (null not counted).
    pub forms: usize,
    /// Which one came closest, from 1.
    pub closest: usize,
    /// That form's schema, standalone (with the `$defs` it uses).
    pub schema: Value,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() { write!(f, "{}", self.problem) } else { write!(f, "{}: {}", self.path, self.problem) }
    }
}

/// Every way `value` does not fit `schema` (empty: it fits). `$defs` are taken from the schema's
/// root. `strict`: an object's fields must all be declared (unless `additionalProperties` says
/// otherwise); otherwise only `additionalProperties: false` refuses undeclared fields.
pub fn mismatches(schema: &Value, value: &Value, strict: bool) -> Vec<Mismatch> {
    let defs = schema.get("$defs").cloned().unwrap_or(Value::Null);
    let cx = Cx { defs: &defs, strict };
    let mut out = Vec::new();
    cx.check(schema, value, "", None, 0, &mut out);
    out
}

/// `schema` with the `$defs` it uses (taken from `defs`), so it stands alone.
pub fn standalone(schema: &Value, defs: &Value) -> Value {
    let mut used = Map::new();
    let mut todo = vec![schema.clone()];
    while let Some(s) = todo.pop() {
        refs(&s, &mut |name| {
            if !used.contains_key(name)
                && let Some(d) = defs.get(name)
            {
                used.insert(name.to_string(), d.clone());
                todo.push(d.clone());
            }
        });
    }
    let mut out = schema.clone();
    if let Some(o) = out.as_object_mut() {
        o.remove("$defs");
        if !used.is_empty() {
            o.insert("$defs".into(), Value::Object(used));
        }
    }
    out
}

fn refs(s: &Value, f: &mut dyn FnMut(&str)) {
    match s {
        Value::Object(o) => {
            for (k, v) in o {
                if k == "$ref"
                    && let Some(name) = v.as_str().and_then(|r| r.strip_prefix("#/$defs/"))
                {
                    f(name);
                } else if k != "$defs" {
                    refs(v, f);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|v| refs(v, f)),
        _ => {}
    }
}

struct Cx<'a> {
    defs: &'a Value,
    strict: bool,
}

/// A value's kind and a short rendering: `string "x"`, `object`, `array of 3`.
fn got(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => format!("boolean {b}"),
        Value::Number(n) => format!("number {n}"),
        Value::String(s) if s.len() > 40 => format!("string \"{}...\"", &s[..s.floor_char_boundary(37)]),
        Value::String(s) => format!("string {}", Value::String(s.clone())),
        Value::Array(a) => format!("array of {}", a.len()),
        Value::Object(_) => "object".into(),
    }
}

fn depth_of(path: &str) -> u32 {
    if path.is_empty() { 0 } else { 1 + path.matches(['.', '[']).count() as u32 }
}

fn field_path(path: &str, k: &str) -> String {
    if path.is_empty() { k.to_string() } else { format!("{path}.{k}") }
}

fn fits_type(t: &str, v: &Value) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "string" => v.is_string(),
        "number" => v.is_number(),
        "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    }
}

impl Cx<'_> {
    fn push(&self, out: &mut Vec<Mismatch>, path: &str, problem: String, wrong_type: bool) {
        let score = 2 * depth_of(path) + u32::from(!wrong_type);
        out.push(Mismatch { path: path.to_string(), problem, union: None, score });
    }

    fn check(&self, s: &Value, v: &Value, path: &str, name: Option<&str>, depth: u32, out: &mut Vec<Mismatch>) {
        if depth > 64 {
            return;
        }
        let o = match s {
            Value::Bool(true) => return,
            Value::Bool(false) => return self.push(out, path, "nothing is allowed here".into(), false),
            Value::Object(o) => o,
            _ => return,
        };
        if let Some(r) = o.get("$ref").and_then(Value::as_str) {
            let n = r.strip_prefix("#/$defs/").unwrap_or(r);
            if let Some(d) = self.defs.get(n) {
                self.check(d, v, path, Some(n), depth + 1, out);
            }
        }
        if let Some(all) = o.get("allOf").and_then(Value::as_array) {
            for s in all {
                self.check(s, v, path, None, depth + 1, out);
            }
        }
        for k in ["anyOf", "oneOf"] {
            if let Some(forms) = o.get(k).and_then(Value::as_array) {
                self.union(forms, v, path, name, depth, out);
            }
        }
        if let Some(c) = o.get("const")
            && c != v
        {
            return self.push(out, path, format!("expected {c}, got {}", got(v)), !v.is_string());
        }
        if let Some(e) = o.get("enum").and_then(Value::as_array)
            && !e.contains(v)
        {
            let list = e.iter().map(Value::to_string).collect::<Vec<_>>().join(" | ");
            return self.push(out, path, format!("expected one of {list}, got {}", got(v)), false);
        }
        let types: Vec<&str> = match o.get("type") {
            Some(Value::String(t)) => vec![t.as_str()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if !types.is_empty() && !types.iter().any(|t| fits_type(t, v)) {
            let want = types.iter().map(|t| if *t == "integer" { "whole number" } else { t }).collect::<Vec<_>>().join(" or ");
            return self.push(out, path, format!("expected {want}, got {}", got(v)), true);
        }
        match v {
            Value::Number(n) => {
                let x = n.as_f64().unwrap_or(0.0);
                if let Some(min) = o.get("minimum").and_then(Value::as_f64)
                    && x < min
                {
                    self.push(out, path, format!("must be >= {min}, got {n}"), false);
                }
                if let Some(max) = o.get("maximum").and_then(Value::as_f64)
                    && x > max
                {
                    self.push(out, path, format!("must be <= {max}, got {n}"), false);
                }
            }
            Value::Array(a) => self.array(o, a, path, depth, out),
            Value::Object(m) => self.object(o, m, path, depth, out),
            _ => {}
        }
    }

    fn array(&self, o: &Map<String, Value>, a: &[Value], path: &str, depth: u32, out: &mut Vec<Mismatch>) {
        let min = o.get("minItems").and_then(Value::as_u64);
        let max = o.get("maxItems").and_then(Value::as_u64);
        let n = a.len() as u64;
        if min == max
            && let Some(want) = min
            && n != want
        {
            self.push(out, path, format!("expected {want} items, got {n}"), false);
        } else if let Some(min) = min.filter(|m| n < *m) {
            self.push(out, path, format!("expected at least {min} items, got {n}"), false);
        } else if let Some(max) = max.filter(|m| n > *m) {
            self.push(out, path, format!("expected at most {max} items, got {n}"), false);
        }
        let prefix = o.get("prefixItems").and_then(Value::as_array);
        for (i, x) in a.iter().enumerate() {
            let p = format!("{path}[{i}]");
            match (prefix.and_then(|p| p.get(i)), o.get("items")) {
                (Some(s), _) => self.check(s, x, &p, None, depth + 1, out),
                (None, Some(Value::Array(items))) => {
                    if let Some(s) = items.get(i) {
                        self.check(s, x, &p, None, depth + 1, out);
                    }
                }
                (None, Some(s)) => self.check(s, x, &p, None, depth + 1, out),
                (None, None) => {}
            }
        }
    }

    fn object(&self, o: &Map<String, Value>, m: &Map<String, Value>, path: &str, depth: u32, out: &mut Vec<Mismatch>) {
        let props = o.get("properties").and_then(Value::as_object);
        if let Some(req) = o.get("required").and_then(Value::as_array) {
            for k in req.iter().filter_map(Value::as_str) {
                if !m.contains_key(k) {
                    self.push(out, &field_path(path, k), format!("missing field `{k}`"), false);
                }
            }
        }
        let extra = o.get("additionalProperties");
        for (k, x) in m {
            let p = field_path(path, k);
            if let Some(s) = props.and_then(|ps| ps.get(k)) {
                self.check(s, x, &p, None, depth + 1, out);
                continue;
            }
            match extra {
                Some(Value::Bool(false)) => self.unknown(props, k, &p, out),
                Some(s @ Value::Object(_)) => self.check(s, x, &p, None, depth + 1, out),
                None if self.strict && props.is_some() => self.unknown(props, k, &p, out),
                _ => {}
            }
        }
    }

    fn unknown(&self, props: Option<&Map<String, Value>>, k: &str, path: &str, out: &mut Vec<Mismatch>) {
        let known = props.map(|p| p.keys().map(String::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        let known = if known.is_empty() { "none".into() } else { known };
        self.push(out, path, format!("unknown field `{k}` (known: {known})"), false);
    }

    /// The value must fit one of `forms`. If it fits none, report the closest form's mismatches,
    /// marked with the union.
    fn union(&self, forms: &[Value], v: &Value, path: &str, name: Option<&str>, depth: u32, out: &mut Vec<Mismatch>) {
        let null = |f: &Value| f.get("type").and_then(Value::as_str) == Some("null") && f.as_object().is_some_and(|o| o.len() <= 2);
        let real: Vec<&Value> = forms.iter().filter(|f| !null(f)).collect();
        if v.is_null() && real.len() < forms.len() {
            return;
        }
        // Forms that are single values (a unit enum written as oneOf consts): one list.
        let values: Option<Vec<&Value>> = real.iter().map(|f| f.get("const").or_else(|| f.get("enum")?.as_array()?.first())).collect();
        if let Some(values) = values.filter(|_| real.iter().all(|f| f.get("enum").and_then(Value::as_array).is_none_or(|e| e.len() == 1))) {
            if !values.contains(&v) {
                let list = values.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" | ");
                self.push(out, path, format!("expected one of {list}, got {}", got(v)), false);
            }
            return;
        }
        let mut best: Option<(u32, usize, usize, Vec<Mismatch>)> = None; // (score, -count, index, ...)
        for (i, f) in real.iter().enumerate() {
            let mut m = Vec::new();
            self.check(f, v, path, None, depth + 1, &mut m);
            if m.is_empty() {
                return;
            }
            let score = m.iter().map(|x| x.score).min().unwrap_or(0);
            let better = match &best {
                None => true,
                Some((s, n, _, _)) => score > *s || (score == *s && m.len() < *n),
            };
            if better {
                best = Some((score, m.len(), i, m));
            }
        }
        let Some((_, _, i, mut m)) = best else { return };
        if real.len() > 1 {
            let u = Union {
                path: path.to_string(),
                name: name.map(str::to_string),
                forms: real.len(),
                closest: i + 1,
                schema: standalone(real[i], self.defs),
            };
            for x in &mut m {
                x.union.get_or_insert_with(|| u.clone());
            }
        }
        out.extend(m);
    }
}

impl Union {
    /// For messages: `` `from` fits none of the 2 forms of RopePoint; the closest is form 2 (The
    /// point on a given body) ``.
    pub fn describe(&self) -> String {
        let at = if self.path.is_empty() { "the value".to_string() } else { format!("`{}`", self.path) };
        let of = match &self.name {
            Some(n) => format!("the {} forms of {n}", self.forms),
            None => format!("its {} forms", self.forms),
        };
        let doc = self.schema.get("description").and_then(Value::as_str).map(|d| {
            let d = d.split("\n\n").next().unwrap_or(d).replace('\n', " ");
            format!(" ({})", d.trim().trim_end_matches('.'))
        });
        format!("{at} fits none of {of}; the closest is form {}{}", self.closest, doc.unwrap_or_default())
    }
    /// As JSON for an error's `data`.
    pub fn to_json(&self) -> Value {
        json!({"path": self.path, "name": self.name, "forms": self.forms, "closest": self.closest, "schema": self.schema})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_fit_or_say_where_they_do_not() {
        let s = json!({"type": "object", "properties": {
            "n": {"type": "integer", "minimum": 0},
            "xy": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
            "e": {"$ref": "#/$defs/E"},
            "o": {"type": ["string", "null"]}
        }, "required": ["n"], "$defs": {"E": {"type": "string", "enum": ["a", "b"]}}});
        assert!(mismatches(&s, &json!({"n": 3, "xy": [1, 2.5], "e": "a", "o": null}), true).is_empty());
        let m = mismatches(&s, &json!({"n": -1.5, "xy": [1, "x", 3], "e": "c", "z": 1}), true);
        let text: Vec<String> = m.iter().map(ToString::to_string).collect();
        assert_eq!(
            text,
            [
                "e: expected one of \"a\" | \"b\", got string \"c\"",
                "n: expected whole number, got number -1.5",
                "xy: expected 2 items, got 3",
                "xy[1]: expected number, got string \"x\"",
                "z: unknown field `z` (known: e, n, o, xy)"
            ]
        );
        // Not strict: undeclared fields are fine unless the schema refuses them.
        assert_eq!(mismatches(&s, &json!({"n": 1, "z": 1}), false).len(), 0);
        assert_eq!(mismatches(&s, &json!({"xy": [0, 0]}), false)[0].to_string(), "n: missing field `n`");
    }

    #[test]
    fn a_value_that_fits_no_form_reports_the_closest_one() {
        let s = json!({"type": "object", "properties": {"p": {"$ref": "#/$defs/P"}, "q": {"anyOf": [{"$ref": "#/$defs/P"}, {"type": "null"}]}},
            "$defs": {"P": {"anyOf": [
                {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "A point."},
                {"type": "object", "description": "A point on a body.", "properties": {"at": {"$ref": "#/$defs/V"}, "body": {"type": ["string", "null"]}},
                 "required": ["at"], "additionalProperties": false}
            ]}, "V": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}}});
        let m = mismatches(&s, &json!({"p": {"at": [0, 1], "entity": "3v0"}}), false);
        assert_eq!(m.len(), 1, "{m:?}");
        assert_eq!(m[0].to_string(), "p.entity: unknown field `entity` (known: at, body)");
        let u = m[0].union.as_ref().unwrap();
        assert_eq!((u.path.as_str(), u.name.as_deref(), u.forms, u.closest), ("p", Some("P"), 2, 2));
        assert_eq!(u.describe(), "`p` fits none of the 2 forms of P; the closest is form 2 (A point on a body)");
        // The form stands alone: it brings the definitions it uses.
        assert_eq!(u.schema["$defs"]["V"]["minItems"], 2);
        // Too short an array is closer to the array form than to the object form.
        let m = mismatches(&s, &json!({"p": [0.5]}), false);
        assert_eq!(m[0].to_string(), "p: expected 2 items, got 1");
        assert_eq!(m[0].union.as_ref().unwrap().closest, 1);
        // An optional value (anyOf with null) is not a union of its own: null fits, and a wrong
        // value names the inner union.
        assert!(mismatches(&s, &json!({"p": [0, 0], "q": null}), false).is_empty());
        let m = mismatches(&s, &json!({"p": [0, 0], "q": {"body": "1v0"}}), false);
        assert_eq!(m[0].to_string(), "q.at: missing field `at`");
        assert_eq!(m[0].union.as_ref().unwrap().name.as_deref(), Some("P"));
        // Unit enums written as consts: one list of the values.
        let s = json!({"oneOf": [{"const": "lt", "description": "<"}, {"const": "gt"}]});
        assert_eq!(mismatches(&s, &json!("le"), false)[0].to_string(), "expected one of \"lt\" | \"gt\", got string \"le\"");
        assert!(mismatches(&s, &json!("gt"), false).is_empty());
    }
}
