//! Python semantics that leak into the contract's wire text. The contract builds many
//! strings with `repr()`, `str(float)`, `round()`, `int()` and `json.dumps`
//! defaults, and tests compare them; use these helpers instead of Rust's
//! formatting wherever a contract string or JSON body is reproduced.
//!
//! - [`py_repr_str`]: `repr(str)` (quote choice and escapes).
//! - [`py_repr`]: `repr()`/`str()` of a JSON value as Python would print the
//!   decoded object (`{'a': 1.0, 'b': [True, None]}`).
//! - [`py_str`]: `str(value)` (a string is itself; everything else `repr`).
//! - [`py_float_str`]: `repr(float)` (`1.0`, `1e-05`, `1e+16`, `inf`, `nan`).
//! - [`py_round`] / [`py_round_int`]: `round(x, n)` / `round(x)`, half to even.
//! - [`py_int`]: `int(float)`, truncation toward zero.
//! - [`py_float`]: `float(x)` for a JSON value (strings parsed like Python).
//! - [`py_json`]: `json.dumps(v)` defaults (`ensure_ascii`, `", "`/`": "`).
//! - [`truthy`]: Python truthiness of a JSON value.
//! - [`py_trunc_chars`]: `s[:n]` (code points, not bytes).

use serde_json::Value;

/// Python truthiness: `null`, `false`, `0`, `0.0`, `""`, `[]`, `{}` are false.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `s[:n]`: the first `n` code points.
pub fn py_trunc_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `int(x)` for a float: truncation toward zero (saturating).
pub fn py_int(x: f64) -> i64 {
    x.trunc() as i64
}

/// `round(x)`: nearest integer, ties to even.
pub fn py_round_int(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `round(x, ndigits)` for `ndigits >= 0`: correctly rounded on the exact
/// binary value, ties (only possible when exactly representable) to even.
pub fn py_round(x: f64, ndigits: u32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let s = format_fixed_half_even(x, ndigits as usize);
    s.parse().unwrap_or(x)
}

/// Fixed-point text of `x` with `digits` decimals, ties to even on the exact
/// binary value (Rust's `{:.N}` rounds ties away from zero).
fn format_fixed_half_even(x: f64, digits: usize) -> String {
    // A tie at `digits` decimals needs the exact value to end in 5 right
    // after; detect it from the exact expansion (f64 has at most 1074
    // fractional binary digits, so 1100 decimals is exact).
    let exact = format!("{:.1100}", x);
    let (int_part, frac) = exact.split_once('.').unwrap_or((&exact, ""));
    let frac_bytes = frac.as_bytes();
    let is_tie = frac_bytes.get(digits) == Some(&b'5')
        && frac_bytes[digits + 1..].iter().all(|&b| b == b'0');
    if !is_tie {
        return format!("{:.*}", digits, x);
    }
    // Truncate, then round the last kept digit to even.
    let kept = format!("{}.{}", int_part, &frac[..digits]);
    let last_digit = if digits == 0 {
        int_part.bytes().last().map(|b| b - b'0').unwrap_or(0)
    } else {
        frac_bytes[digits - 1] - b'0'
    };
    if last_digit % 2 == 0 {
        return kept.trim_end_matches('.').to_string();
    }
    // Odd: move one unit in the last place away from zero.
    let unit = 10f64.powi(-(digits as i32));
    let truncated: f64 = kept.trim_end_matches('.').parse().unwrap_or(x);
    let bumped = if x < 0.0 { truncated - unit } else { truncated + unit };
    format!("{:.*}", digits, bumped)
}

/// `repr(float)` (also `str(float)`): shortest round-trip digits, positional
/// for exponents -4..16, else scientific with a two-digit exponent.
pub fn py_float_str(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // Rust's `{:e}` gives the shortest round-trip digits: "1.2345e-5".
    let sci = format!("{:e}", x);
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let point = exp + 1; // digits before the decimal point
        let s = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        format!("{sign}{s}")
    } else {
        let m = if digits.len() == 1 {
            digits.clone()
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{m}e{esign}{:02}", exp.abs())
    }
}

fn is_printable(c: char) -> bool {
    let u = c as u32;
    !(u < 0x20
        || (0x7f..=0xa0).contains(&u)
        || u == 0xad
        || u == 0x1680
        || (0x2000..=0x200f).contains(&u)
        || (0x2028..=0x202f).contains(&u)
        || (0x205f..=0x2064).contains(&u)
        || (0x2066..=0x206f).contains(&u)
        || u == 0x3000
        || u == 0xfeff
        || (0xd800..=0xdfff).contains(&u)
        || (0xe000..=0xf8ff).contains(&u)
        || (0xfff9..=0xfffb).contains(&u)
        || u == 0xfffe
        || u == 0xffff
        || (0xf0000..=0x10ffff).contains(&u))
}

/// `repr(str)`: single quotes unless the text has `'` and no `"`; escapes
/// `\\`, the quote, `\n`, `\r`, `\t`, and non-printable characters as
/// `\xhh`/`\uhhhh`/`\Uhhhhhhhh`. Printability follows `str.isprintable`
/// for the common categories (controls, separators, format characters,
/// private use, surrogates); rare unassigned code points print as-is.
pub fn py_repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c == ' ' || is_printable(c) => out.push(c),
            c => {
                let u = c as u32;
                if u <= 0xff {
                    out.push_str(&format!("\\x{u:02x}"));
                } else if u <= 0xffff {
                    out.push_str(&format!("\\u{u:04x}"));
                } else {
                    out.push_str(&format!("\\U{u:08x}"));
                }
            }
        }
    }
    out.push(quote);
    out
}

fn py_number(n: &serde_json::Number) -> String {
    if n.is_f64() {
        py_float_str(n.as_f64().unwrap_or(0.0))
    } else {
        n.to_string()
    }
}

/// `repr()` of the Python object a JSON value decodes to.
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => py_number(n),
        Value::String(s) => py_repr_str(s),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(py_repr).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(o) => {
            let parts: Vec<String> = o
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

/// `str()` of the decoded object: strings are themselves, the rest `repr`.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `float(x)` for a JSON value: numbers, booleans (`True` is 1.0) and
/// strings (stripped; `inf`, `nan`, `infinity`, `1e3`, `1_000`). `None`
/// where Python raises (null, lists, objects, unparseable text).
pub fn py_float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => {
            let t = s.trim();
            let lower = t.to_ascii_lowercase();
            let body = lower.trim_start_matches(['+', '-']);
            let neg = lower.starts_with('-');
            let special = match body {
                "inf" | "infinity" => Some(f64::INFINITY),
                "nan" => Some(f64::NAN),
                _ => None,
            };
            if let Some(x) = special {
                return Some(if neg { -x } else { x });
            }
            // Underscores only between digits.
            if t.contains("__") || t.starts_with('_') || t.ends_with('_') {
                return None;
            }
            let cleaned = t.replace('_', "");
            if cleaned.is_empty()
                || !cleaned
                    .chars()
                    .all(|c| c.is_ascii_digit() || "+-.eE".contains(c))
            {
                return None;
            }
            cleaned.parse::<f64>().ok()
        }
        _ => None,
    }
}

fn json_escape_into(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn py_json_into(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_f64() {
                let f = n.as_f64().unwrap_or(0.0);
                // json.dumps writes floats with float.__repr__.
                out.push_str(&py_float_str(f));
            } else {
                out.push_str(&n.to_string());
            }
        }
        Value::String(s) => json_escape_into(out, s),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_json_into(out, x);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                json_escape_into(out, k);
                out.push_str(": ");
                py_json_into(out, x);
            }
            out.push('}');
        }
    }
}

/// `json.dumps(v)` with Python's defaults: `ensure_ascii=True` (`\uXXXX`,
/// surrogate pairs above the BMP), separators `", "` and `": "`, floats as
/// `repr(float)`, keys in insertion order (serde_json `preserve_order`).
/// `json.dumps` writes NaN/Infinity bare, but a JSON value cannot hold them.
pub fn py_json(v: &Value) -> String {
    let mut out = String::new();
    py_json_into(&mut out, v);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_like_python() {
        let cases = [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (-2.5, "-2.5"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1e16, "1e+16"),
            (1234567890123456.0, "1234567890123456.0"),
            (1.5e300, "1.5e+300"),
            (123.456, "123.456"),
            (60.0, "60.0"),
            (-0.0, "-0.0"),
            (f64::INFINITY, "inf"),
            (f64::from_bits(1), "5e-324"),
        ];
        for (x, want) in cases {
            assert_eq!(py_float_str(x), want, "{x:e}");
        }
    }

    #[test]
    fn rounding_like_python() {
        assert_eq!(py_round_int(0.5), 0);
        assert_eq!(py_round_int(1.5), 2);
        assert_eq!(py_round_int(2.5), 2);
        assert_eq!(py_round_int(-2.5), -2);
        assert_eq!(py_round(2.675, 2), 2.67); // binary value is below the tie
        assert_eq!(py_round(0.125, 2), 0.12); // exact tie, to even
        assert_eq!(py_round(0.375, 2), 0.38);
        assert_eq!(py_round(-0.125, 2), -0.12);
        assert_eq!(py_round(12.34567, 1), 12.3);
        assert_eq!(py_round(1.25, 1), 1.2);
        assert_eq!(py_round(1.35, 1), 1.4);
        assert_eq!(py_int(-2.9), -2);
        assert_eq!(py_int(2.9), 2);
    }

    #[test]
    fn repr_like_python() {
        assert_eq!(py_repr_str("abc"), "'abc'");
        assert_eq!(py_repr_str("it's"), "\"it's\"");
        assert_eq!(py_repr_str("both ' and \""), "'both \\' and \"'");
        assert_eq!(py_repr_str("a\nb\\c\t"), "'a\\nb\\\\c\\t'");
        assert_eq!(py_repr_str("\u{0}\u{7f}\u{a0}é漢"), "'\\x00\\x7f\\xa0é漢'");
        assert_eq!(py_repr_str("\u{200b}\u{feff}"), "'\\u200b\\ufeff'");
        assert_eq!(
            py_repr(&json!({"a": 1, "b": [true, null, 2.0], "c": "x"})),
            "{'a': 1, 'b': [True, None, 2.0], 'c': 'x'}"
        );
        assert_eq!(py_str(&json!("plain")), "plain");
        assert_eq!(py_str(&json!(1.0)), "1.0");
        assert_eq!(py_str(&Value::Null), "None");
    }

    #[test]
    fn json_like_python() {
        let v = json!({"z": 1, "a": [1.0, "é", "\u{1F600}"], "q": "\"\n", "n": null});
        assert_eq!(
            py_json(&v),
            r#"{"z": 1, "a": [1.0, "\u00e9", "\ud83d\ude00"], "q": "\"\n", "n": null}"#
        );
    }

    #[test]
    fn truthiness_and_float() {
        for (v, t) in [
            (json!(null), false),
            (json!(0), false),
            (json!(0.0), false),
            (json!(""), false),
            (json!([]), false),
            (json!({}), false),
            (json!("false"), true),
            (json!(-1), true),
            (json!([0]), true),
        ] {
            assert_eq!(truthy(&v), t, "{v}");
        }
        assert_eq!(py_float(&json!("5")), Some(5.0));
        assert_eq!(py_float(&json!(" 1_000.5 ")), Some(1000.5));
        assert_eq!(py_float(&json!(true)), Some(1.0));
        assert_eq!(py_float(&json!("inf")), Some(f64::INFINITY));
        assert!(py_float(&json!("-nan")).unwrap().is_nan());
        assert_eq!(py_float(&json!("abc")), None);
        assert_eq!(py_float(&json!(null)), None);
        assert_eq!(py_trunc_chars("héllo", 2), "hé");
    }
}
