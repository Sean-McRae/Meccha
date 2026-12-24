//! A Python number as `the input package` computes with it: `int` or `float`.
//!
//! The contract prints coordinates with `f'({cx},{cy})'` and `json.dumps`, so an
//! `int` prints `100` and a `float` prints `100.0`; which one a value is
//! depends on where it came from (an `int` param, a CDP JSON number that was
//! integral, `/ 2`, a clamp to `vw - 1`). [`PyNum`] carries that type through
//! the same arithmetic Python does: `+ - *` keep `int` only when both sides
//! are `int`, `/` is always `float`, and `min`/`max` return the *first*
//! extreme argument unchanged (Python's tie rule).

use super::super::pyfmt::py_float_str;
use super::super::traits::ActionError;
use serde_json::{Number, Value};
use std::cmp::Ordering;
use std::fmt;

/// A Python `int` or `float`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PyNum {
    Int(i64),
    Float(f64),
}

impl PyNum {
    /// The value as `f64` (what CDP and the arithmetic see).
    pub fn f(self) -> f64 {
        match self {
            PyNum::Int(i) => i as f64,
            PyNum::Float(x) => x,
        }
    }

    pub fn is_int(self) -> bool {
        matches!(self, PyNum::Int(_))
    }

    /// `json.loads` typing: an integral JSON literal (`8`) is an `int`, one
    /// with a fraction or exponent (`8.5`, `8.0`, `1e3`) a `float`.
    pub fn from_json(v: &Value) -> Option<PyNum> {
        match v {
            Value::Number(n) => Some(Self::from_number(n)),
            _ => None,
        }
    }

    pub fn from_number(n: &Number) -> PyNum {
        if let Some(i) = n.as_i64() {
            PyNum::Int(i)
        } else if n.is_u64() {
            // Beyond i64: Python keeps an exact int; f64 is the closest we have.
            PyNum::Float(n.as_f64().unwrap_or(0.0))
        } else {
            PyNum::Float(n.as_f64().unwrap_or(0.0))
        }
    }

    /// The JSON number `json.dumps` would write (`100` vs `100.0`).
    pub fn to_json(self) -> Value {
        match self {
            PyNum::Int(i) => Value::Number(i.into()),
            PyNum::Float(x) => Number::from_f64(x).map(Value::Number).unwrap_or(Value::Null),
        }
    }

    /// `str(x)` / `repr(x)`.
    pub fn repr(self) -> String {
        match self {
            PyNum::Int(i) => i.to_string(),
            PyNum::Float(x) => py_float_str(x),
        }
    }

    fn arith(self, other: PyNum, int_op: fn(i64, i64) -> Option<i64>, float_op: fn(f64, f64) -> f64) -> PyNum {
        match (self, other) {
            (PyNum::Int(a), PyNum::Int(b)) => match int_op(a, b) {
                Some(r) => PyNum::Int(r),
                None => PyNum::Float(float_op(a as f64, b as f64)),
            },
            (a, b) => PyNum::Float(float_op(a.f(), b.f())),
        }
    }

    pub fn py_add(self, other: PyNum) -> PyNum {
        self.arith(other, i64::checked_add, |a, b| a + b)
    }
    pub fn py_sub(self, other: PyNum) -> PyNum {
        self.arith(other, i64::checked_sub, |a, b| a - b)
    }
    pub fn py_mul(self, other: PyNum) -> PyNum {
        self.arith(other, i64::checked_mul, |a, b| a * b)
    }

    /// `a / b`: always a float; `ZeroDivisionError` like Python (`division
    /// by zero` for int / 0, `float division by zero` for float / 0).
    pub fn py_div(self, other: PyNum) -> Result<PyNum, ActionError> {
        if other.f() == 0.0 {
            let msg = if self.is_int() && other.is_int() {
                "division by zero"
            } else {
                "float division by zero"
            };
            return Err(ActionError::new("ZeroDivisionError", msg));
        }
        Ok(PyNum::Float(self.f() / other.f()))
    }

    /// `a / 2` for a nonzero literal divisor (cannot fail).
    pub fn half(self) -> PyNum {
        PyNum::Float(self.f() / 2.0)
    }

    fn cmp_num(self, other: PyNum) -> Option<Ordering> {
        match (self, other) {
            (PyNum::Int(a), PyNum::Int(b)) => Some(a.cmp(&b)),
            (a, b) => a.f().partial_cmp(&b.f()),
        }
    }

    pub fn lt(self, other: PyNum) -> bool {
        self.cmp_num(other) == Some(Ordering::Less)
    }
    pub fn gt(self, other: PyNum) -> bool {
        self.cmp_num(other) == Some(Ordering::Greater)
    }
    pub fn le(self, other: PyNum) -> bool {
        matches!(self.cmp_num(other), Some(Ordering::Less | Ordering::Equal))
    }

    /// `min(a, b)`: `a` unless `b < a`.
    pub fn py_min(a: PyNum, b: PyNum) -> PyNum {
        if b.lt(a) {
            b
        } else {
            a
        }
    }

    /// `max(a, b)`: `a` unless `b > a`.
    pub fn py_max(a: PyNum, b: PyNum) -> PyNum {
        if b.gt(a) {
            b
        } else {
            a
        }
    }

    /// `min(seq)`: the first minimal element. `None` for an empty sequence.
    pub fn min_of(items: &[PyNum]) -> Option<PyNum> {
        let mut it = items.iter().copied();
        let first = it.next()?;
        Some(it.fold(first, PyNum::py_min))
    }

    /// `max(seq)`: the first maximal element.
    pub fn max_of(items: &[PyNum]) -> Option<PyNum> {
        let mut it = items.iter().copied();
        let first = it.next()?;
        Some(it.fold(first, PyNum::py_max))
    }

    /// `min(max(v, 0), max(hi, 0))`: the contract's viewport clamp.
    pub fn clamp_viewport(v: PyNum, hi: i64) -> PyNum {
        PyNum::py_min(PyNum::py_max(v, PyNum::Int(0)), PyNum::py_max(PyNum::Int(hi), PyNum::Int(0)))
    }
}

impl fmt::Display for PyNum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.repr())
    }
}

impl From<i64> for PyNum {
    fn from(i: i64) -> Self {
        PyNum::Int(i)
    }
}

impl From<f64> for PyNum {
    fn from(x: f64) -> Self {
        PyNum::Float(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn python_typing_rules() {
        let i = PyNum::Int(7);
        let f = PyNum::Float(2.5);
        assert_eq!(i.py_add(PyNum::Int(1)), PyNum::Int(8));
        assert_eq!(i.py_add(f), PyNum::Float(9.5));
        assert_eq!(i.half(), PyNum::Float(3.5));
        assert_eq!(PyNum::Int(8).half().repr(), "4.0");
        assert_eq!(PyNum::Int(1).py_div(PyNum::Int(0)).unwrap_err().to_string(), "ZeroDivisionError: division by zero");
        assert_eq!(
            PyNum::Float(1.0).py_div(PyNum::Int(0)).unwrap_err().message,
            "float division by zero"
        );
        // First-wins ties.
        assert_eq!(PyNum::py_max(PyNum::Float(0.0), PyNum::Int(0)), PyNum::Float(0.0));
        assert_eq!(PyNum::py_max(PyNum::Float(-0.0), PyNum::Int(0)), PyNum::Float(-0.0));
        assert_eq!(PyNum::py_max(PyNum::Float(-1.0), PyNum::Int(0)), PyNum::Int(0));
        assert_eq!(PyNum::py_min(PyNum::Float(30.0), PyNum::Int(30)), PyNum::Float(30.0));
        assert_eq!(PyNum::py_min(PyNum::Float(31.0), PyNum::Int(30)), PyNum::Int(30));
        assert_eq!(PyNum::clamp_viewport(PyNum::Float(1500.5), 1279), PyNum::Int(1279));
        assert_eq!(PyNum::clamp_viewport(PyNum::Float(-3.0), 1279), PyNum::Int(0));
        assert_eq!(PyNum::clamp_viewport(PyNum::Float(3.0), 1279), PyNum::Float(3.0));
        assert_eq!(PyNum::min_of(&[PyNum::Int(8), PyNum::Float(8.0), PyNum::Int(9)]), Some(PyNum::Int(8)));
        assert_eq!(PyNum::from_json(&json!(8)), Some(PyNum::Int(8)));
        assert_eq!(PyNum::from_json(&json!(8.0)), Some(PyNum::Float(8.0)));
        assert_eq!(PyNum::Float(100.0).to_json().to_string(), "100.0");
        assert_eq!(format!("({},{})", PyNum::Int(100), PyNum::Float(360.0)), "(100,360.0)");
    }
}
