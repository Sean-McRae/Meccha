//! Param models: browser-use's pydantic models (Type 1, `tools/views.py`)
//! and the auto-generated `{func}_Params` models (Type 2, `ActionModel`
//! with `extra='forbid'`), validated with pydantic 2.13's lax-mode rules and
//! rendered with pydantic's exact `ValidationError` text (§0.4).
//!
//! Validated params come back as `model_dump()`: every field in declaration
//! order, defaults filled in, values coerced (`"5"` -> `5` for `int`,
//! `2` -> `2.0` for `float`, `"yes"` -> `true` for `bool`), extra keys
//! dropped (Type 1) or rejected (Type 2).
//!
//! A JSON value cannot hold `inf`/`nan`, which pydantic accepts for a plain
//! `float` field (`"inf"`, `"nan"`, `"1e400"`): such values are carried as
//! the strings `"inf"`, `"-inf"`, `"nan"`; read floats with [`param_f64`].

use crate::pyfmt::{py_float_str, py_repr};
use crate::traits::{ParamKind, ParamSpec};
use serde_json::{Map, Number, Value};
use std::fmt;

/// A field's (non-null) type.
#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    Str,
    Int,
    Float,
    Bool,
    /// `list[T]`.
    List(Box<Ty>),
    /// `dict` (any keys/values).
    Dict,
    /// `Any` / unannotated-as-object: no validation.
    Any,
}

/// One model field (`pydantic.Field`).
#[derive(Debug, Clone)]
pub struct Field {
    pub name: &'static str,
    pub ty: Ty,
    /// `T | None`.
    pub nullable: bool,
    /// `None` = required.
    pub default: Option<Value>,
    pub description: &'static str,
    /// `ge=` (value, as pydantic prints it).
    pub ge: Option<(f64, &'static str)>,
    /// `le=` (value, as pydantic prints it).
    pub le: Option<(f64, &'static str)>,
    pub min_length: Option<usize>,
    pub max_length: Option<usize>,
}

impl Field {
    pub fn required(name: &'static str, ty: Ty) -> Field {
        Field {
            name,
            ty,
            nullable: false,
            default: None,
            description: "",
            ge: None,
            le: None,
            min_length: None,
            max_length: None,
        }
    }
    pub fn with_default(name: &'static str, ty: Ty, default: Value) -> Field {
        Field {
            default: Some(default),
            ..Field::required(name, ty)
        }
    }
    pub fn nullable(mut self) -> Field {
        self.nullable = true;
        self
    }
    pub fn desc(mut self, d: &'static str) -> Field {
        self.description = d;
        self
    }
    pub fn ge(mut self, v: f64, shown: &'static str) -> Field {
        self.ge = Some((v, shown));
        self
    }
    pub fn le(mut self, v: f64, shown: &'static str) -> Field {
        self.le = Some((v, shown));
        self
    }
    pub fn len_between(mut self, min: usize, max: usize) -> Field {
        self.min_length = Some(min);
        self.max_length = Some(max);
        self
    }
    pub fn is_required(&self) -> bool {
        self.default.is_none()
    }

    /// The JSON-schema type name (`prompt_description`'s `=type`).
    fn schema_type(&self) -> Option<&'static str> {
        if self.nullable {
            // `anyOf` schemas carry no top-level `type`.
            return None;
        }
        Some(match self.ty {
            Ty::Str => "string",
            Ty::Int => "integer",
            Ty::Float => "number",
            Ty::Bool => "boolean",
            Ty::List(_) => "array",
            Ty::Dict => "object",
            Ty::Any => return None,
        })
    }
}

/// A param model.
#[derive(Debug, Clone)]
pub struct ParamModel {
    /// Class name (`ClickElementAction`, `wait_Params`), the
    /// `ValidationError` title.
    pub title: String,
    /// `extra='forbid'` (Type 2) vs pydantic's default `extra='ignore'`.
    pub forbid_extra: bool,
    pub fields: Vec<Field>,
}

impl ParamModel {
    /// A Type-1 model (`extra='ignore'`).
    pub fn type1(title: &str, fields: Vec<Field>) -> ParamModel {
        ParamModel {
            title: title.to_string(),
            forbid_extra: false,
            fields,
        }
    }
    /// A Type-2 model: `create_model(f'{name}_Params', __base__=ActionModel, ...)`.
    pub fn type2(action_name: &str, fields: Vec<Field>) -> ParamModel {
        ParamModel {
            title: format!("{action_name}_Params"),
            forbid_extra: true,
            fields,
        }
    }

    /// The Type-2 model of an action declared only by its [`ParamSpec`]s
    /// (every contract custom action).
    pub fn from_specs(action_name: &str, specs: &[ParamSpec]) -> ParamModel {
        let fields = specs
            .iter()
            .map(|s| {
                let ty = match s.kind {
                    ParamKind::Int => Ty::Int,
                    ParamKind::Float => Ty::Float,
                    ParamKind::Str => Ty::Str,
                    ParamKind::Bool => Ty::Bool,
                    ParamKind::List => Ty::List(Box::new(Ty::Any)),
                    ParamKind::Object => Ty::Dict,
                    ParamKind::Any => Ty::Any,
                };
                let default = match s.default_value() {
                    Some(v) => Some(v),
                    None if s.optional => Some(Value::Null),
                    None => None,
                };
                Field {
                    nullable: s.optional,
                    default,
                    description: s.description,
                    ..Field::required(s.name, ty)
                }
            })
            .collect();
        ParamModel::type2(action_name, fields)
    }

    /// `list(param_model.model_fields.keys())`.
    pub fn field_names(&self) -> Vec<String> {
        self.fields.iter().map(|f| f.name.to_string()).collect()
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// `RegisteredAction.prompt_description()` param list entries.
    pub fn prompt_params(&self) -> Vec<String> {
        self.fields
            .iter()
            .map(|f| {
                let mut s = f.name.to_string();
                if let Some(t) = f.schema_type() {
                    s.push('=');
                    s.push_str(t);
                }
                if !f.description.is_empty() {
                    s.push_str(&format!(" ({})", f.description));
                }
                s
            })
            .collect()
    }

    /// `param_model(**params).model_dump()`, or pydantic's error.
    pub fn validate(&self, input: &Map<String, Value>) -> Result<Map<String, Value>, ValidationError> {
        let mut out = Map::new();
        let mut errors = Vec::new();
        for f in &self.fields {
            match input.get(f.name) {
                None => match &f.default {
                    Some(d) => {
                        out.insert(f.name.to_string(), d.clone());
                    }
                    None => errors.push(LineError {
                        loc: f.name.to_string(),
                        kind: "missing",
                        msg: "Field required".into(),
                        input: ErrInput::Whole(Value::Object(input.clone())),
                    }),
                },
                Some(v) => match validate_field(f, v, f.name) {
                    Ok(v) => {
                        out.insert(f.name.to_string(), v);
                    }
                    Err(mut e) => errors.append(&mut e),
                },
            }
        }
        if self.forbid_extra {
            for (k, v) in input {
                // One left empty asks for nothing.
                if self.field(k).is_none() && !v.is_null() && v.as_str() != Some("") {
                    errors.push(LineError {
                        loc: k.clone(),
                        kind: "extra_forbidden",
                        msg: "Extra inputs are not permitted".into(),
                        input: ErrInput::Value(v.clone()),
                    });
                }
            }
        }
        if errors.is_empty() {
            Ok(out)
        } else {
            Err(ValidationError {
                title: self.title.clone(),
                errors,
            })
        }
    }
}

/// Read a validated float param (finite numbers, or the `"inf"`/`"-inf"`/
/// `"nan"` carriers).
pub fn param_f64(params: &Map<String, Value>, name: &str) -> Option<f64> {
    match params.get(name)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => match s.as_str() {
            "inf" => Some(f64::INFINITY),
            "-inf" => Some(f64::NEG_INFINITY),
            "nan" => Some(f64::NAN),
            _ => None,
        },
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// A float as a validated param value.
pub fn float_value(x: f64) -> Value {
    match Number::from_f64(x) {
        Some(n) => Value::Number(n),
        None if x.is_nan() => Value::String("nan".into()),
        None if x > 0.0 => Value::String("inf".into()),
        None => Value::String("-inf".into()),
    }
}

// ---------------------------------------------------------------------------
// Errors

#[derive(Debug, Clone, PartialEq)]
enum ErrInput {
    Value(Value),
    /// `missing`: pydantic shows the whole input dict.
    Whole(Value),
}

#[derive(Debug, Clone, PartialEq)]
struct LineError {
    loc: String,
    kind: &'static str,
    msg: String,
    input: ErrInput,
}

/// pydantic's `ValidationError`. A model is shown [`ValidationError::lines`];
/// the whole text is what the rules are checked against.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationError {
    pub title: String,
    errors: Vec<LineError>,
}

impl ValidationError {
    pub fn error_count(&self) -> usize {
        self.errors.len()
    }

    /// Each fault in a few words: the parameter, what is wrong, what came.
    pub fn lines(&self) -> Vec<String> {
        self.errors
            .iter()
            .map(|e| match &e.input {
                ErrInput::Whole(_) => format!("{}: {}", e.loc, e.msg),
                ErrInput::Value(_) if e.kind == "extra_forbidden" => format!("{}: not one of its parameters", e.loc),
                ErrInput::Value(v) => format!("{}: {}, got {}", e.loc, e.msg, truncate_repr(&py_repr(v))),
            })
            .collect()
    }
}

/// `type(x).__name__` of the decoded JSON value.
fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// pydantic-core's `input_value` rendering: `repr`, cut to
/// `first 25 bytes...last 24 bytes` (on char boundaries) past 50 bytes.
fn truncate_repr(s: &str) -> String {
    if s.len() <= 50 {
        return s.to_string();
    }
    let mut head = 25;
    while !s.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = s.len() - 24;
    while !s.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}...{}", &s[..head], &s[tail..])
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.errors.len();
        write!(
            f,
            "{} validation error{} for {}",
            n,
            if n == 1 { "" } else { "s" },
            self.title
        )?;
        for e in &self.errors {
            let v = match &e.input {
                ErrInput::Value(v) | ErrInput::Whole(v) => v,
            };
            write!(
                f,
                "\n{}\n  {} [type={}, input_value={}, input_type={}]\n    For further information visit https://errors.pydantic.dev/2.13/v/{}",
                e.loc,
                e.msg,
                e.kind,
                truncate_repr(&py_repr(v)),
                py_type_name(v),
                e.kind
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for ValidationError {}

// ---------------------------------------------------------------------------
// Lax-mode validators

fn err(loc: &str, kind: &'static str, msg: impl Into<String>, v: &Value) -> Vec<LineError> {
    vec![LineError {
        loc: loc.to_string(),
        kind,
        msg: msg.into(),
        input: ErrInput::Value(v.clone()),
    }]
}

fn validate_field(f: &Field, v: &Value, loc: &str) -> Result<Value, Vec<LineError>> {
    if v.is_null() && f.nullable {
        return Ok(Value::Null);
    }
    let out = validate_ty(&f.ty, v, loc)?;
    check_constraints(f, v, &out, loc)?;
    Ok(out)
}

fn check_constraints(f: &Field, input: &Value, out: &Value, loc: &str) -> Result<(), Vec<LineError>> {
    if f.ge.is_some() || f.le.is_some() {
        let x = match out {
            Value::Number(n) => n.as_f64(),
            Value::String(_) => param_f64(&Map::from_iter([("x".to_string(), out.clone())]), "x"),
            _ => None,
        };
        if let Some(x) = x {
            // pydantic-core checks `le` before `ge`.
            if let Some((le, shown)) = f.le {
                // NaN fails the constraint, as in pydantic-core.
                if !matches!(x.partial_cmp(&le), Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)) {
                    return Err(err(
                        loc,
                        "less_than_equal",
                        format!("Input should be less than or equal to {shown}"),
                        input,
                    ));
                }
            }
            if let Some((ge, shown)) = f.ge {
                if !matches!(x.partial_cmp(&ge), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)) {
                    return Err(err(
                        loc,
                        "greater_than_equal",
                        format!("Input should be greater than or equal to {shown}"),
                        input,
                    ));
                }
            }
        }
    }
    if let Value::String(s) = out {
        let n = s.chars().count();
        if let Some(min) = f.min_length {
            if n < min {
                return Err(err(
                    loc,
                    "string_too_short",
                    format!(
                        "String should have at least {min} character{}",
                        if min == 1 { "" } else { "s" }
                    ),
                    input,
                ));
            }
        }
        if let Some(max) = f.max_length {
            if n > max {
                return Err(err(
                    loc,
                    "string_too_long",
                    format!(
                        "String should have at most {max} character{}",
                        if max == 1 { "" } else { "s" }
                    ),
                    input,
                ));
            }
        }
    }
    Ok(())
}

fn validate_ty(ty: &Ty, v: &Value, loc: &str) -> Result<Value, Vec<LineError>> {
    match ty {
        Ty::Any => Ok(v.clone()),
        Ty::Str => match v {
            Value::String(_) => Ok(v.clone()),
            _ => Err(err(loc, "string_type", "Input should be a valid string", v)),
        },
        Ty::Int => validate_int(v, loc),
        Ty::Float => validate_float(v, loc),
        Ty::Bool => validate_bool(v, loc),
        Ty::Dict => match v {
            Value::Object(_) => Ok(v.clone()),
            _ => Err(err(loc, "dict_type", "Input should be a valid dictionary", v)),
        },
        Ty::List(item) => match v {
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                let mut errors = Vec::new();
                for (i, it) in items.iter().enumerate() {
                    match validate_ty(item, it, &format!("{loc}.{i}")) {
                        Ok(x) => out.push(x),
                        Err(mut e) => errors.append(&mut e),
                    }
                }
                if errors.is_empty() {
                    Ok(Value::Array(out))
                } else {
                    Err(errors)
                }
            }
            _ => Err(err(loc, "list_type", "Input should be a valid list", v)),
        },
    }
}

const INT_PARSING: &str = "Input should be a valid integer, unable to parse string as an integer";
const INT_SIZE: &str = "Unable to parse input string as an integer, exceeded maximum size";

fn validate_int(v: &Value, loc: &str) -> Result<Value, Vec<LineError>> {
    match v {
        Value::Bool(b) => Ok(Value::from(*b as i64)),
        Value::Number(n) if !n.is_f64() => Ok(v.clone()),
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or(f64::NAN);
            if !x.is_finite() {
                return Err(err(loc, "finite_number", "Input should be a finite number", v));
            }
            if x.fract() != 0.0 {
                return Err(err(
                    loc,
                    "int_from_float",
                    "Input should be a valid integer, got a number with a fractional part",
                    v,
                ));
            }
            if x < i64::MIN as f64 || x > i64::MAX as f64 {
                return Err(err(loc, "int_parsing_size", INT_SIZE, v));
            }
            Ok(Value::from(x as i64))
        }
        Value::String(s) => match parse_int_str(s) {
            IntParse::Ok(n) => Ok(n),
            IntParse::Bad => Err(err(loc, "int_parsing", INT_PARSING, v)),
            IntParse::TooBig => Err(err(loc, "int_parsing_size", INT_SIZE, v)),
        },
        _ => Err(err(loc, "int_type", "Input should be a valid integer", v)),
    }
}

enum IntParse {
    Ok(Value),
    Bad,
    TooBig,
}

/// pydantic-core's `str -> int`: surrounding whitespace, an optional sign,
/// ASCII digits with single `_` between digits, and an optional `.0...`.
fn parse_int_str(s: &str) -> IntParse {
    let t = s.trim();
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let body = match body.split_once('.') {
        Some((int, frac)) if !frac.is_empty() && frac.bytes().all(|b| b == b'0') => int,
        Some(_) => return IntParse::Bad,
        None => body,
    };
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return IntParse::Bad;
    }
    if body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return IntParse::Bad;
    }
    let digits: String = body.chars().filter(|c| *c != '_').collect();
    let signed = if neg { format!("-{digits}") } else { digits };
    match signed.parse::<i64>() {
        Ok(n) => IntParse::Ok(Value::from(n)),
        Err(_) => match signed.parse::<u64>() {
            Ok(n) => IntParse::Ok(Value::from(n)),
            // Python ints are unbounded; a JSON value is not.
            Err(_) => IntParse::TooBig,
        },
    }
}

const FLOAT_PARSING: &str = "Input should be a valid number, unable to parse string as a number";

fn validate_float(v: &Value, loc: &str) -> Result<Value, Vec<LineError>> {
    match v {
        Value::Bool(b) => Ok(float_value(if *b { 1.0 } else { 0.0 })),
        Value::Number(n) => Ok(float_value(n.as_f64().unwrap_or(f64::NAN))),
        Value::String(s) => match parse_float_str(s) {
            Some(x) => Ok(float_value(x)),
            None => Err(err(loc, "float_parsing", FLOAT_PARSING, v)),
        },
        _ => Err(err(loc, "float_type", "Input should be a valid number", v)),
    }
}

/// pydantic-core's `str -> float`: Python `float()` syntax after trimming,
/// `_` only between two non-`_` characters.
fn parse_float_str(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || t.starts_with('_') || t.ends_with('_') || t.contains("__") {
        return None;
    }
    let clean: String = t.chars().filter(|c| *c != '_').collect();
    let body = clean.trim_start_matches(['+', '-']);
    if clean.len() - body.len() > 1 {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    let special = matches!(lower.as_str(), "inf" | "infinity" | "nan");
    if !special {
        // Python's grammar: digits, one '.', an exponent; nothing else
        // (Rust's parser agrees on these once specials are excluded).
        if !body
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
        {
            return None;
        }
    }
    clean.parse::<f64>().ok()
}

const BOOL_PARSING: &str = "Input should be a valid boolean, unable to interpret input";

fn validate_bool(v: &Value, loc: &str) -> Result<Value, Vec<LineError>> {
    match v {
        Value::Bool(_) => Ok(v.clone()),
        Value::Number(n) if !n.is_f64() => match n.as_i64() {
            Some(0) => Ok(Value::Bool(false)),
            Some(1) => Ok(Value::Bool(true)),
            _ => Err(err(loc, "bool_parsing", BOOL_PARSING, v)),
        },
        Value::Number(n) => match n.as_f64() {
            Some(0.0) => Ok(Value::Bool(false)),
            Some(1.0) => Ok(Value::Bool(true)),
            _ => Err(err(loc, "bool_type", "Input should be a valid boolean", v)),
        },
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(Value::Bool(false)),
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(Value::Bool(true)),
            _ => Err(err(loc, "bool_parsing", BOOL_PARSING, v)),
        },
        _ => Err(err(loc, "bool_type", "Input should be a valid boolean", v)),
    }
}

/// `repr(float)` of a validated float param (for messages).
pub fn float_repr(params: &Map<String, Value>, name: &str) -> String {
    param_f64(params, name).map(py_float_str).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn m(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn model() -> ParamModel {
        ParamModel::type1(
            "M",
            vec![
                Field::with_default("i", Ty::Int, json!(0)),
                Field::with_default("f", Ty::Float, json!(1.0)),
                Field::with_default("s", Ty::Float, json!(1.0)).ge(0.1, "0.1").le(2.0, "2"),
                Field::with_default("b", Ty::Bool, json!(true)),
            ],
        )
    }

    fn e(v: Value) -> String {
        model().validate(&m(v)).unwrap_err().to_string().replace('\n', " | ")
    }

    #[test]
    fn golden_errors_match_pydantic() {
        // Strings captured from pydantic 2.13.5.
        assert_eq!(
            e(json!({"i": 9.3e18})),
            "1 validation error for M | i |   Unable to parse input string as an integer, exceeded maximum size [type=int_parsing_size, input_value=9.3e+18, input_type=float] |     For further information visit https://errors.pydantic.dev/2.13/v/int_parsing_size"
        );
        assert_eq!(
            e(json!({"f": "1__0"})),
            "1 validation error for M | f |   Input should be a valid number, unable to parse string as a number [type=float_parsing, input_value='1__0', input_type=str] |     For further information visit https://errors.pydantic.dev/2.13/v/float_parsing"
        );
        assert_eq!(
            e(json!({"s": "inf"})),
            "1 validation error for M | s |   Input should be less than or equal to 2 [type=less_than_equal, input_value='inf', input_type=str] |     For further information visit https://errors.pydantic.dev/2.13/v/less_than_equal"
        );
        assert_eq!(
            e(json!({"s": 0.05})),
            "1 validation error for M | s |   Input should be greater than or equal to 0.1 [type=greater_than_equal, input_value=0.05, input_type=float] |     For further information visit https://errors.pydantic.dev/2.13/v/greater_than_equal"
        );
        assert_eq!(
            e(json!({"s": 5})),
            "1 validation error for M | s |   Input should be less than or equal to 2 [type=less_than_equal, input_value=5, input_type=int] |     For further information visit https://errors.pydantic.dev/2.13/v/less_than_equal"
        );
        assert_eq!(
            e(json!({"b": " true"})),
            "1 validation error for M | b |   Input should be a valid boolean, unable to interpret input [type=bool_parsing, input_value=' true', input_type=str] |     For further information visit https://errors.pydantic.dev/2.13/v/bool_parsing"
        );
        assert_eq!(
            e(json!({"b": 1.5})),
            "1 validation error for M | b |   Input should be a valid boolean [type=bool_type, input_value=1.5, input_type=float] |     For further information visit https://errors.pydantic.dev/2.13/v/bool_type"
        );
        assert_eq!(
            e(json!({"b": null})),
            "1 validation error for M | b |   Input should be a valid boolean [type=bool_type, input_value=None, input_type=NoneType] |     For further information visit https://errors.pydantic.dev/2.13/v/bool_type"
        );
        assert_eq!(
            e(json!({"i": "12.0e0"})),
            "1 validation error for M | i |   Input should be a valid integer, unable to parse string as an integer [type=int_parsing, input_value='12.0e0', input_type=str] |     For further information visit https://errors.pydantic.dev/2.13/v/int_parsing"
        );
    }

    #[test]
    fn lax_coercions_match_pydantic() {
        let ok = |v: Value| model().validate(&m(v)).unwrap();
        assert_eq!(ok(json!({"i": true}))["i"], json!(1));
        for (s, n) in [("0005", 5), ("5.000", 5), ("-0", 0), ("1_000", 1000), (" 12 ", 12)] {
            assert_eq!(ok(json!({ "i": s }))["i"], json!(n), "{s}");
        }
        assert_eq!(ok(json!({"i": 9.2e18}))["i"], json!(9200000000000000000i64));
        for (s, x) in [("1_e5", 100000.0), ("1e_5", 100000.0), ("1_000.5", 1000.5), (".5", 0.5), ("5.", 5.0), ("  5.5 ", 5.5), ("+5", 5.0), ("1_0.5_5", 10.55)] {
            assert_eq!(param_f64(&ok(json!({ "f": s })), "f"), Some(x), "{s}");
        }
        for s in ["-inf", "infinity", "INF", "1e400"] {
            assert!(param_f64(&ok(json!({ "f": s })), "f").unwrap().is_infinite(), "{s}");
        }
        for s in ["nAn", "+nan", "-nan"] {
            assert!(param_f64(&ok(json!({ "f": s })), "f").unwrap().is_nan(), "{s}");
        }
        for s in ["1__0", "_1", "1_", "0x10", "1,5", "5e", "e5", ""] {
            assert!(model().validate(&m(json!({ "f": s }))).is_err(), "{s}");
        }
        assert_eq!(ok(json!({"f": 2}))["f"], json!(2.0));
        assert_eq!(ok(json!({"b": "TRUE"}))["b"], json!(true));
        assert_eq!(ok(json!({"b": "oN"}))["b"], json!(true));
        assert_eq!(ok(json!({"b": 0.0}))["b"], json!(false));
        // Defaults filled, declaration order, extras ignored for Type 1.
        let out = ok(json!({"zzz": 1, "b": false}));
        assert_eq!(Value::Object(out), json!({"i": 0, "f": 1.0, "s": 1.0, "b": false}));
    }

    #[test]
    fn type2_forbids_extra_and_reports_missing() {
        let m2 = ParamModel::type2(
            "find_text",
            vec![Field::required("text", Ty::Str)],
        );
        let err = m2.validate(&m(json!({"txt": "a"}))).unwrap_err().to_string();
        assert_eq!(
            err,
            "2 validation errors for find_text_Params\ntext\n  Field required [type=missing, input_value={'txt': 'a'}, input_type=dict]\n    For further information visit https://errors.pydantic.dev/2.13/v/missing\ntxt\n  Extra inputs are not permitted [type=extra_forbidden, input_value='a', input_type=str]\n    For further information visit https://errors.pydantic.dev/2.13/v/extra_forbidden"
        );
    }

    #[test]
    fn long_input_values_are_cut_like_pydantic() {
        let s = "x".repeat(60);
        assert_eq!(
            truncate_repr(&py_repr(&json!(s))),
            format!("'{}...{}'", "x".repeat(24), "x".repeat(23))
        );
        let lists = ParamModel::type1(
            "L",
            vec![Field::with_default("a", Ty::List(Box::new(Ty::Str)), Value::Null).nullable()],
        );
        let err = lists.validate(&m(json!({"a": ["ok", 3]}))).unwrap_err().to_string();
        assert!(err.contains("\na.1\n  Input should be a valid string [type=string_type, input_value=3, input_type=int]"), "{err}");
        assert!(lists.validate(&m(json!({"a": null}))).is_ok());
    }
}
