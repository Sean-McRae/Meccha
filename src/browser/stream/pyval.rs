//! Python conversions the stream ops run on request values, with the
//! exception text the contract puts into op errors (`f'{type(e).__name__}: {e}'`).
//!
//! `/stream` params arrive as JSON and go through `float(...)`, `int(...)`
//! and arithmetic exactly as the Python daemon wrote them, so a bad value
//! fails with the same message (`TypeError: float() argument must be a
//! string or a real number, not 'NoneType'`). Errors are
//! [`ActionError`]s, whose `Display` is that `Type: message` form.

use crate::browser::error::BrowserError;
use crate::browser::pyfmt;
use crate::browser::traits::ActionError;
use crate::browser::CdpError;
use serde_json::Value;

/// Python's `type(v).__name__` for a decoded JSON value.
pub fn type_name(v: &Value) -> &'static str {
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

/// `float(v)`.
pub fn float_of(v: &Value) -> Result<f64, ActionError> {
    match v {
        Value::Number(_) | Value::Bool(_) => Ok(pyfmt::py_float(v).unwrap_or(0.0)),
        Value::String(s) => pyfmt::py_float(v).ok_or_else(|| {
            ActionError::value(format!("could not convert string to float: {}", pyfmt::py_repr_str(s)))
        }),
        other => Err(ActionError::new(
            "TypeError",
            format!(
                "float() argument must be a string or a real number, not '{}'",
                type_name(other)
            ),
        )),
    }
}

/// `int(x)` for a float: truncation toward zero, with Python's errors for
/// infinities and NaN.
pub fn int_of_float(x: f64) -> Result<i64, ActionError> {
    if x.is_nan() {
        return Err(ActionError::value("cannot convert float NaN to integer"));
    }
    if x.is_infinite() {
        return Err(ActionError::new("OverflowError", "cannot convert float infinity to integer"));
    }
    Ok(pyfmt::py_int(x))
}

/// `int(v)` for a decoded JSON value.
pub fn int_of(v: &Value) -> Result<i64, ActionError> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(u) = n.as_u64() {
                Ok(u.min(i64::MAX as u64) as i64)
            } else {
                int_of_float(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => parse_py_int(s).ok_or_else(|| {
            ActionError::value(format!(
                "invalid literal for int() with base 10: {}",
                pyfmt::py_repr_str(s)
            ))
        }),
        other => Err(ActionError::new(
            "TypeError",
            format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                type_name(other)
            ),
        )),
    }
}

/// Python `int(str)` base 10: surrounding whitespace, one sign, digits with
/// single underscores between them.
fn parse_py_int(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return None;
    }
    let digits: String = body.chars().filter(|c| *c != '_').collect();
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mag: i128 = digits.parse().ok()?;
    let v = if neg { -mag } else { mag };
    Some(v.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

/// `v * s` for a float `s` (the frame scale), as Python evaluates it.
pub fn mul_float(v: &Value, s: f64) -> Result<f64, ActionError> {
    match v {
        Value::Number(_) | Value::Bool(_) => Ok(pyfmt::py_float(v).unwrap_or(0.0) * s),
        Value::String(_) | Value::Array(_) => Err(ActionError::new(
            "TypeError",
            "can't multiply sequence by non-int of type 'float'",
        )),
        other => Err(ActionError::new(
            "TypeError",
            format!("unsupported operand type(s) for *: '{}' and 'float'", type_name(other)),
        )),
    }
}

/// Iterating a value the way a Python `for` loop does: lists by element,
/// dicts by key, strings by character; anything else is not iterable.
pub fn iter_of(v: &Value) -> Result<Vec<Value>, ActionError> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        Value::Object(o) => Ok(o.keys().map(|k| Value::String(k.clone())).collect()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        other => Err(ActionError::new(
            "TypeError",
            format!("'{}' object is not iterable", type_name(other)),
        )),
    }
}

/// `x, y = v` (tuple unpacking of exactly two items).
pub fn unpack2(v: &Value) -> Result<(Value, Value), ActionError> {
    let items = match v {
        Value::Array(_) | Value::Object(_) | Value::String(_) => iter_of(v)?,
        other => {
            return Err(ActionError::new(
                "TypeError",
                format!("cannot unpack non-iterable {} object", type_name(other)),
            ))
        }
    };
    match items.len() {
        2 => {
            let mut it = items.into_iter();
            Ok((it.next().unwrap_or(Value::Null), it.next().unwrap_or(Value::Null)))
        }
        n if n < 2 => Err(ActionError::value(format!(
            "not enough values to unpack (expected 2, got {n})"
        ))),
        _ => Err(ActionError::value("too many values to unpack (expected 2)")),
    }
}

/// `p.get(key, default)`: the default only when the key is absent (a JSON
/// `null` is Python `None`, not "missing").
pub fn get_or<'a>(p: &'a serde_json::Map<String, Value>, key: &str, default: &'a Value) -> &'a Value {
    p.get(key).unwrap_or(default)
}

/// The exception class name a browser failure surfaces as
/// (cdp_use raises `RuntimeError` for protocol errors, asyncio
/// `TimeoutError` for bounds, a closed socket `ConnectionError`;
/// browser-use's root client assertion is `AssertionError`).
pub fn exc_name(e: &BrowserError) -> &'static str {
    match e {
        BrowserError::Cdp(CdpError::Timeout { .. }) | BrowserError::Timeout(_) => "TimeoutError",
        BrowserError::Cdp(CdpError::Closed(_)) | BrowserError::BrowserDead(_) => "ConnectionError",
        BrowserError::Cdp(CdpError::Protocol { .. }) | BrowserError::TargetGone { .. } | BrowserError::Js { .. } => {
            "RuntimeError"
        }
        _ => "BrowserError",
    }
}

/// A browser failure as the op error the contract would show.
pub fn browser_exc(e: BrowserError) -> ActionError {
    ActionError::new(exc_name(&e), e.to_string())
}

/// browser-use's assertion when the root CDP client is gone (the window
/// after /stop tore it down; here: no live browser at all).
pub fn no_root_client() -> ActionError {
    ActionError::new("AssertionError", "Root CDP client not initialized")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conversions_match_python_messages() {
        assert_eq!(float_of(&json!("12")).unwrap(), 12.0);
        assert_eq!(float_of(&json!(true)).unwrap(), 1.0);
        assert_eq!(
            float_of(&Value::Null).unwrap_err().to_string(),
            "TypeError: float() argument must be a string or a real number, not 'NoneType'"
        );
        assert_eq!(
            float_of(&json!("abc")).unwrap_err().to_string(),
            "ValueError: could not convert string to float: 'abc'"
        );
        assert_eq!(int_of(&json!(24.9)).unwrap(), 24);
        assert_eq!(int_of(&json!(-0.5)).unwrap(), 0);
        assert_eq!(int_of(&json!(" +2_4 ")).unwrap(), 24);
        assert_eq!(
            int_of(&json!("24.5")).unwrap_err().to_string(),
            "ValueError: invalid literal for int() with base 10: '24.5'"
        );
        assert_eq!(
            int_of(&json!([1])).unwrap_err().to_string(),
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not 'list'"
        );
        assert_eq!(
            mul_float(&json!("a"), 1.0).unwrap_err().to_string(),
            "TypeError: can't multiply sequence by non-int of type 'float'"
        );
        assert_eq!(
            mul_float(&Value::Null, 1.0).unwrap_err().to_string(),
            "TypeError: unsupported operand type(s) for *: 'NoneType' and 'float'"
        );
        assert_eq!(
            unpack2(&json!([1, 2, 3])).unwrap_err().to_string(),
            "ValueError: too many values to unpack (expected 2)"
        );
        assert_eq!(
            unpack2(&json!([1])).unwrap_err().to_string(),
            "ValueError: not enough values to unpack (expected 2, got 1)"
        );
        assert_eq!(
            unpack2(&json!(5)).unwrap_err().to_string(),
            "TypeError: cannot unpack non-iterable int object"
        );
        assert_eq!(
            iter_of(&json!(5)).unwrap_err().to_string(),
            "TypeError: 'int' object is not iterable"
        );
        assert_eq!(unpack2(&json!("ab")).unwrap(), (json!("a"), json!("b")));
    }
}
