//! JSON and tables: compared by value, not by how they are written.

use crate::{percent, plural, Report, TOP};
use serde_json::{Map, Value};
use std::path::Path;

pub fn parse(path: &Path, text: &str) -> Option<Value> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "csv" => Some(table(text, ',')),
        "tsv" => Some(table(text, '\t')),
        "jsonl" | "ndjson" => text.lines().filter(|l| !l.trim().is_empty()).map(serde_json::from_str).collect::<Result<Vec<Value>, _>>().ok().map(Value::Array),
        _ if text.trim_start().starts_with(['{', '[']) => serde_json::from_str(text).ok(),
        _ => None,
    }
}

/// Rows as objects keyed by the header, quoted fields included.
fn table(text: &str, sep: char) -> Value {
    let (mut rows, mut row, mut cell, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            c if c == sep && !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    let mut rows = rows.into_iter();
    let header = rows.next().unwrap_or_default();
    let cell = |s: String| s.trim().parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or(Value::String(s));
    Value::Array(
        rows.map(|r| {
            Value::Object(r.into_iter().enumerate().map(|(i, v)| (header.get(i).cloned().unwrap_or_else(|| format!("column {}", i + 1)), cell(v))).collect::<Map<_, _>>())
        })
        .collect(),
    )
}

struct Diff {
    at: String,
    wanted: Option<Value>,
    got: Option<Value>,
    weight: usize,
}

fn leaves(v: &Value) -> usize {
    match v {
        Value::Array(a) => a.iter().map(leaves).sum::<usize>().max(1),
        Value::Object(o) => o.values().map(leaves).sum::<usize>().max(1),
        _ => 1,
    }
}

fn walk(at: &str, a: &Value, b: &Value, out: &mut Vec<Diff>) {
    let mut missing = |at: String, wanted: Option<&Value>, got: Option<&Value>| {
        let weight = wanted.or(got).map(leaves).unwrap_or(1);
        out.push(Diff { at, wanted: wanted.cloned(), got: got.cloned(), weight });
    };
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, v) in y.iter().filter(|(k, _)| !x.contains_key(*k)) {
                missing(format!("{at}.{k}"), None, Some(v));
            }
            for (k, v) in x.iter().filter(|(k, _)| !y.contains_key(*k)) {
                missing(format!("{at}.{k}"), Some(v), None);
            }
            for (k, v) in x {
                if let Some(w) = y.get(k) {
                    walk(&format!("{at}.{k}"), v, w, out);
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            for i in 0..x.len().max(y.len()) {
                match (x.get(i), y.get(i)) {
                    (Some(v), Some(w)) => walk(&format!("{at}[{i}]"), v, w, out),
                    (v, w) => {
                        let weight = v.or(w).map(leaves).unwrap_or(1);
                        out.push(Diff { at: format!("{at}[{i}]"), wanted: v.cloned(), got: w.cloned(), weight });
                    }
                }
            }
        }
        (Value::Number(x), Value::Number(y)) if x.as_f64() == y.as_f64() => {}
        (x, y) if x == y => {}
        (x, y) => missing(at.to_string(), Some(x), Some(y)),
    }
}

pub fn compare(reference: (&Path, &str), result: (&Path, &str)) -> Report {
    let (Some(a), Some(b)) = (parse(reference.0, reference.1), parse(result.0, result.1)) else {
        return Report::new("Not readable as data.".to_string(), 0.0, false);
    };
    let mut diffs = Vec::new();
    walk("$", &a, &b, &mut diffs);
    if diffs.is_empty() {
        return Report::new("The same data; only how it is written differs (spacing, key order or number format).".to_string(), 1.0, true);
    }
    let total = leaves(&a).max(leaves(&b));
    let likeness = 1.0 - (diffs.iter().map(|d| d.weight).sum::<usize>() as f64 / total as f64).min(1.0);
    let mut out = format!("Data: {} of {} the same, {}.", percent(likeness, false), plural(total, "value"), plural(diffs.len(), "difference"));
    diffs.sort_by_key(|d| std::cmp::Reverse(d.weight));
    let show = |v: &Option<Value>| v.as_ref().map(|v| { let s = v.to_string(); if s.chars().count() > 120 { format!("{}…", s.chars().take(120).collect::<String>()) } else { s } }).unwrap_or_else(|| "(missing)".into());
    for (n, d) in diffs.iter().take(TOP * 2).enumerate() {
        out.push_str(&format!("\n{}. {}: reference {}, result {}", n + 1, d.at, show(&d.wanted), show(&d.got)));
    }
    if diffs.len() > TOP * 2 {
        out.push_str(&format!("\n… and {} more.", diffs.len() - TOP * 2));
    }
    Report::new(out, likeness, false)
}
