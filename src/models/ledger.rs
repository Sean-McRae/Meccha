//! What Meccha has observed a (server, model) do: native and text-written
//! calls, repairs, cut-offs, empty replies, fields the server rejected,
//! measured speed, cache reuse, the token-estimate ratio and a learned
//! window. Counted during a session, written at the end of each turn, and
//! turned into a profile layer at the next session start, never in the
//! middle of one. It only adjusts settings: it never injects messages and
//! is not a loop detector.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// A window learned from a refusal, and when.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RefusedWindow {
    pub tokens: usize,
    /// Unix seconds.
    pub at: i64,
}

/// How long a refusal shapes new sessions. Servers get restarted with other
/// windows; learning it again costs one refused request.
const REFUSAL_TTL_SECS: i64 = 24 * 3600;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LedgerEntry {
    pub server: String,
    pub model: String,
    pub template_hash: Option<String>,
    pub turns: u64,
    pub native_calls: u64,
    pub text_calls: u64,
    pub reasoning_calls: u64,
    /// Repairs by kind (`escape`, `name`, `trailing_comma`…).
    pub repaired: BTreeMap<String, u64>,
    pub malformed: u64,
    pub cut_offs: u64,
    pub empty_replies: u64,
    pub overflows: u64,
    pub truncations: u64,
    pub rejected_fields: BTreeSet<String>,
    /// The size at which the server last refused a prompt. (Older files
    /// hold a `learned_window` that could be a miscount; it is not read.)
    pub refused_window: Option<RefusedWindow>,
    /// Exponential moving averages.
    pub generation_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    /// The same two when this session last wrote them down: what is measured
    /// next goes on from there.
    #[serde(skip)]
    pub before: (Option<f64>, Option<f64>),
    /// Replies the generation rate was measured on.
    pub rate_samples: u64,
    pub token_ratio: Option<f64>,
    /// Bytes a second to the server, as large requests went out, and when.
    pub line: Option<f64>,
    pub line_at: i64,
    /// How the server is silent, and when that was last seen.
    pub signs: Option<crate::provider::silence::Signs>,
    pub signs_at: i64,
    /// The longest it took to begin an answer, in milliseconds, and when.
    pub wait: Option<u64>,
    pub wait_at: i64,
    pub cache_expected: u64,
    pub cache_reported: u64,
    /// Active `doctor --probe` findings.
    pub probe: BTreeMap<String, Value>,
    pub updated_at: i64,
}

const EMA: f64 = 0.3;

/// Measured replies before speed shapes a session: one short reply says
/// little about a server.
const RATE_SAMPLES: u64 = 3;

fn ema(old: Option<f64>, new: Option<f64>) -> Option<f64> {
    match (old, new) {
        (Some(o), Some(n)) => Some(o * (1.0 - EMA) + n * EMA),
        (o, n) => n.or(o),
    }
}

impl LedgerEntry {
    pub fn is_empty(&self) -> bool {
        let blank = LedgerEntry { server: self.server.clone(), model: self.model.clone(), template_hash: self.template_hash.clone(), before: self.before, ..Default::default() };
        *self == blank
    }

    /// Add a session's counts to the stored ones.
    pub fn absorb(&mut self, delta: &LedgerEntry) {
        self.turns += delta.turns;
        self.native_calls += delta.native_calls;
        self.text_calls += delta.text_calls;
        self.reasoning_calls += delta.reasoning_calls;
        for (kind, n) in &delta.repaired {
            *self.repaired.entry(kind.clone()).or_default() += n;
        }
        self.malformed += delta.malformed;
        self.cut_offs += delta.cut_offs;
        self.empty_replies += delta.empty_replies;
        self.overflows += delta.overflows;
        self.truncations += delta.truncations;
        self.rejected_fields.extend(delta.rejected_fields.iter().cloned());
        self.refused_window = delta.refused_window.or(self.refused_window);
        self.generation_tps = ema(self.generation_tps, delta.generation_tps);
        self.prefill_tps = ema(self.prefill_tps, delta.prefill_tps);
        self.rate_samples += delta.rate_samples;
        if delta.line.is_some() {
            // Another day it may be another network.
            let old = self.line.filter(|_| delta.line_at - self.line_at < REFUSAL_TTL_SECS);
            (self.line, self.line_at) = (ema(old, delta.line), delta.line_at);
        }
        if delta.signs.is_some() {
            (self.signs, self.signs_at) = (delta.signs, delta.signs_at);
        }
        if delta.wait.is_some() && delta.wait >= self.wait_now() {
            (self.wait, self.wait_at) = (delta.wait, delta.wait_at);
        }
        self.token_ratio = ema(self.token_ratio, delta.token_ratio);
        self.cache_expected += delta.cache_expected;
        self.cache_reported += delta.cache_reported;
        for (k, v) in &delta.probe {
            self.probe.insert(k.clone(), v.clone());
        }
        if delta.template_hash.is_some() {
            self.template_hash = delta.template_hash.clone();
        }
    }

    pub fn record_rate(&mut self, generation_tps: Option<f64>, prefill_tps: Option<f64>) {
        let generation_tps = generation_tps.filter(|v| v.is_finite() && *v > 0.0);
        self.rate_samples += generation_tps.is_some() as u64;
        let prefill_tps = prefill_tps.filter(|v| v.is_finite() && *v > 0.0);
        if generation_tps.is_some() {
            self.generation_tps = ema(self.generation_tps.or(self.before.0), generation_tps);
        }
        if prefill_tps.is_some() {
            self.prefill_tps = ema(self.prefill_tps.or(self.before.1), prefill_tps);
        }
    }

    /// Tokens a second the server read in this session.
    pub fn reading(&self) -> Option<f64> {
        self.prefill_tps.or(self.before.1)
    }

    /// What is to be written down now; what comes next is counted anew.
    pub fn take(&mut self) -> LedgerEntry {
        let next = LedgerEntry { server: self.server.clone(), model: self.model.clone(), before: (self.generation_tps.or(self.before.0), self.reading()), ..Default::default() };
        std::mem::replace(self, next)
    }

    pub fn record_line(&mut self, rate: f64) {
        // Many requests are in it already. Behind a relay on this machine the
        // first of them seem to go out at the pace of memory.
        self.line = Some(rate);
        self.line_at = chrono::Utc::now().timestamp();
    }

    /// The line as measured within the last day.
    pub fn line_now(&self) -> Option<f64> {
        self.line.filter(|_| chrono::Utc::now().timestamp() - self.line_at < REFUSAL_TTL_SECS)
    }

    /// The signs as seen within the last day: another program may answer
    /// under the address by then.
    pub fn signs_now(&self) -> Option<crate::provider::silence::Signs> {
        self.signs.filter(|_| chrono::Utc::now().timestamp() - self.signs_at < REFUSAL_TTL_SECS)
    }

    /// The longest wait of the last day: how busy it is changes.
    pub fn wait_now(&self) -> Option<u64> {
        self.wait.filter(|_| chrono::Utc::now().timestamp() - self.wait_at < REFUSAL_TTL_SECS)
    }

    pub fn record_ratio(&mut self, ratio: f64) {
        if ratio.is_finite() && ratio > 0.2 && ratio < 5.0 {
            self.token_ratio = ema(self.token_ratio, Some(ratio));
        }
    }

    /// The profile layer these observations justify. `current` is the
    /// profile as resolved by the layers before this one.
    pub fn layer(&self, current: &super::profile::ModelProfile) -> Value {
        let mut layer = json!({});
        if !self.rejected_fields.is_empty() {
            let mut fields: Vec<String> = current.request.drop_fields.clone();
            for f in &self.rejected_fields {
                if !fields.contains(f) {
                    fields.push(f.clone());
                }
            }
            layer["request"] = json!({"drop_fields": fields});
        }
        // Only while the server does not state its window itself.
        if let (Some(refused), None) = (self.refused_window, current.limits.served_window) {
            layer["limits"]["served_window"] = json!(refused.tokens);
        }
        if let Some(ratio) = self.token_ratio {
            layer["limits"]["token_ratio"] = json!((ratio * 1000.0).round() / 1000.0);
        }
        // Mostly text-written calls: the serving stack's parser misses this
        // model's format, so describe the tools in the prompt instead.
        if self.text_calls >= 5 && self.text_calls > self.native_calls.saturating_mul(2) {
            layer["calls"] = json!({"mode": "text"});
        }
        // Replies keep hitting the output limit: give them more room.
        if self.cut_offs >= 3 && self.cut_offs.saturating_mul(5) >= self.turns.max(1) {
            let now = current.limits.output_budget();
            let max = current.limits.max_output.unwrap_or(u32::MAX);
            layer["limits"]["default_output"] = json!(now.saturating_mul(2).min(max).min(131_072));
        }
        // `doctor --probe` saw the model make one call where two were asked
        // for together: do not ask for parallel calls.
        if self.probe.get("parallel").and_then(Value::as_bool) == Some(false) {
            layer["request"]["parallel_tool_calls"] = json!(false);
        }
        if self.generation_tps.is_some() || self.prefill_tps.is_some() {
            let gen = self.generation_tps;
            let slow = gen.filter(|_| self.rate_samples >= RATE_SAMPLES).map(|g| g < current.speed.slow_below_tps);
            layer["speed"] = json!({"generation_tps": gen.map(round1), "prefill_tps": self.prefill_tps.map(round1), "slow": slow});
            if slow == Some(true) && current.effort.default.is_none() {
                if let Some(effort) = current.speed.slow_effort {
                    layer["effort"] = json!({"default": effort});
                }
            }
        }
        layer
    }

    /// Human lines for `doctor --model`.
    pub fn summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.is_empty() {
            return lines;
        }
        let count = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        lines.push(format!(
            "{} · {} · {} written as text · {} from reasoning",
            count(self.turns, "turn", "turns"),
            count(self.native_calls, "native call", "native calls"),
            self.text_calls,
            self.reasoning_calls
        ));
        if !self.repaired.is_empty() || self.malformed > 0 {
            let kinds: Vec<String> = self.repaired.iter().map(|(k, n)| format!("{k} {n}")).collect();
            lines.push(format!("repaired: {} · not repairable: {}", if kinds.is_empty() { "none".to_string() } else { kinds.join(", ") }, self.malformed));
        }
        if self.cut_offs + self.empty_replies + self.overflows + self.truncations > 0 {
            lines.push(format!(
                "cut off {} · empty {} · overflow {} · silent truncation {}",
                self.cut_offs, self.empty_replies, self.overflows, self.truncations
            ));
        }
        if !self.rejected_fields.is_empty() {
            lines.push(format!("fields the server rejected: {}", self.rejected_fields.iter().cloned().collect::<Vec<_>>().join(", ")));
        }
        if let Some(refused) = self.refused_window {
            lines.push(format!("refused a prompt over {} tokens", refused.tokens));
        }
        if let Some(gen) = self.generation_tps {
            let prefill = self.prefill_tps.map(|p| format!(" · prefill {p:.0} tok/s")).unwrap_or_default();
            lines.push(format!("generation {gen:.1} tok/s{prefill}"));
        }
        if self.cache_expected > 0 {
            lines.push(format!(
                "prompt cache: {}% of the expected reuse reported",
                (self.cache_reported as f64 / self.cache_expected as f64 * 100.0).round().min(999.0)
            ));
        }
        if let Some(ratio) = self.token_ratio {
            lines.push(format!("tokens per estimate: {ratio:.2}"));
        }
        for (k, v) in &self.probe {
            lines.push(format!("probe {k}: {v}"));
        }
        lines
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn slug(text: &str) -> String {
    let mut out: String = text
        .trim_end_matches('/')
        .split("://")
        .last()
        .unwrap_or(text)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c.to_ascii_lowercase() } else { '_' })
        .collect();
    out.truncate(80);
    if out.is_empty() {
        out.push('_');
    }
    out
}

pub fn ledger_dir() -> PathBuf {
    super::state_dir().join("ledger")
}

pub fn path_for(base_url: &str, model: &str) -> PathBuf {
    ledger_dir().join(slug(base_url)).join(format!("{}.json", slug(model)))
}

pub fn load(base_url: &str, model: &str) -> Option<LedgerEntry> {
    let text = std::fs::read_to_string(path_for(base_url, model)).ok()?;
    let mut entry: LedgerEntry = serde_json::from_str(&text).ok()?;
    let now = chrono::Utc::now().timestamp();
    entry.refused_window = entry.refused_window.filter(|r| (0..REFUSAL_TTL_SECS).contains(&(now - r.at)));
    Some(entry)
}

/// Add `delta` to the stored entry (other processes may write too, so the
/// file is re-read first).
pub fn flush(base_url: &str, model: &str, delta: &LedgerEntry) {
    if delta.is_empty() {
        return;
    }
    let mut entry = load(base_url, model).unwrap_or_else(|| LedgerEntry {
        server: base_url.trim_end_matches('/').to_string(),
        model: model.to_string(),
        ..Default::default()
    });
    entry.absorb(delta);
    entry.updated_at = chrono::Utc::now().timestamp();
    super::write_atomic(&path_for(base_url, model), &serde_json::to_string_pretty(&entry).unwrap_or_default());
}

/// Forget everything observed for this server (all models) or one model.
pub fn reset(base_url: &str, model: Option<&str>) -> usize {
    match model {
        Some(model) => usize::from(std::fs::remove_file(path_for(base_url, model)).is_ok()),
        None => {
            let dir = ledger_dir().join(slug(base_url));
            let count = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
            let _ = std::fs::remove_dir_all(&dir);
            count
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::profile::ModelProfile;

    fn base() -> ModelProfile {
        let defaults = crate::models::table::builtin().defaults.clone();
        serde_json::from_value(defaults).unwrap()
    }

    #[test]
    fn observations_become_a_layer_for_the_next_session() {
        let mut entry = LedgerEntry { server: "http://x".into(), model: "m".into(), ..Default::default() };
        assert!(entry.layer(&base()) == json!({}));
        entry.text_calls = 9;
        entry.native_calls = 1;
        entry.turns = 10;
        entry.cut_offs = 4;
        entry.rejected_fields.insert("parallel_tool_calls".into());
        entry.refused_window = Some(RefusedWindow { tokens: 4096, at: 0 });
        entry.record_rate(Some(12.0), Some(300.0));
        assert_eq!(entry.layer(&base())["speed"]["slow"], Value::Null, "one reply is not a measurement");
        entry.record_rate(Some(12.0), None);
        entry.record_rate(Some(12.0), None);
        let layer = entry.layer(&base());
        assert_eq!(layer["calls"]["mode"], "text");
        assert_eq!(layer["request"]["drop_fields"], json!(["parallel_tool_calls"]));
        assert_eq!(layer["limits"]["served_window"], 4096);
        assert_eq!(layer["limits"]["default_output"], 16_384, "twice the budget it kept hitting");
        let mut told = base();
        told.limits.served_window = Some(65_536);
        assert_eq!(entry.layer(&told)["limits"]["served_window"], Value::Null, "the server's own word outranks a memory");
        assert_eq!(layer["speed"]["slow"], true);
        assert_eq!(layer["effort"], Value::Null, "slow is no reason to think less");
    }

    #[test]
    fn deltas_add_up_and_rates_average() {
        let mut stored = LedgerEntry { native_calls: 3, generation_tps: Some(20.0), refused_window: Some(RefusedWindow { tokens: 6000, at: 1 }), ..Default::default() };
        let delta = LedgerEntry { native_calls: 2, generation_tps: Some(10.0), refused_window: Some(RefusedWindow { tokens: 8000, at: 2 }), ..Default::default() };
        stored.absorb(&delta);
        assert_eq!(stored.native_calls, 5);
        assert_eq!(stored.refused_window.unwrap().tokens, 8000, "the latest, larger or smaller");
        let old: LedgerEntry = serde_json::from_str(r#"{"turns": 3, "learned_window": 81213}"#).unwrap();
        assert_eq!((old.turns, old.refused_window), (3, None));
        assert!((stored.generation_tps.unwrap() - 17.0).abs() < 1e-9);
        assert!(LedgerEntry { server: "s".into(), ..Default::default() }.is_empty());
    }
}
