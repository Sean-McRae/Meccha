//! Calibration history: past estimates against actuals, done-claims
//! against audits.
//!
//! Agents are overconfident, more so deep into multi-step tasks, and some
//! models use in-context experience of their own failures well. So at the
//! end of every mission the harness appends what it measured to
//! `<config dir>/calibration.jsonl`: the size estimate against the actual
//! wall-clock and tokens, how many done-claims the audit confirmed, and
//! discovery lines' prior and posterior. A one-line measured summary for
//! the model is shown when a mission starts (sizing), in the turn context
//! of a live mission, and in the audit prompt. It is data, never a gate.

use super::{clip, now_iso, parse_time};
use crate::harness::Mission;
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationRecord {
    pub at: String,
    pub model: String,
    /// Short hash of the goal (the goal itself stays in its session).
    pub goal: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub estimate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_secs: Option<u64>,
    pub actual_secs: u64,
    #[serde(default)]
    pub tokens: u64,
    /// Done-claims (audit rounds) and how many the audit did not confirm.
    #[serde(default)]
    pub claims: u64,
    #[serde(default)]
    pub claims_failed: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub first_audit: String,
    /// Median seconds an audit round took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_secs: Option<u64>,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub predictions: Vec<(f64, f64)>,
}

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join("calibration.jsonl")
}

/// `~3h`, `about 2d`, `90m`, `1.5h` → seconds.
pub fn parse_estimate(raw: &str) -> Option<u64> {
    let t = raw.trim().trim_start_matches('~').trim_start_matches("about").trim_start_matches("approx").trim().trim_start_matches('~').trim().to_ascii_lowercase();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (num, unit) = t.split_at(split);
    let n: f64 = num.parse().ok()?;
    let unit = unit.trim();
    let mult = if unit.starts_with("min") || unit == "m" {
        60.0
    } else if unit.starts_with('h') {
        3600.0
    } else if unit.starts_with('d') {
        86_400.0
    } else if unit.starts_with('w') {
        7.0 * 86_400.0
    } else if unit.starts_with('s') {
        1.0
    } else {
        return None;
    };
    Some((n * mult).round() as u64).filter(|s| *s > 0)
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = values.len() / 2;
    Some(if values.len().is_multiple_of(2) { (values[mid - 1] + values[mid]) / 2.0 } else { values[mid] })
}

/// The record for a finished mission.
pub fn record_for(mission: &Mission, model: &str) -> CalibrationRecord {
    let estimate = mission.ext.charter.as_ref().map(|c| c.estimate.clone()).unwrap_or_default();
    let actual = match (parse_time(&mission.created_at), parse_time(&mission.updated_at)) {
        (Some(a), Some(b)) => (b - a).num_seconds().max(0) as u64,
        _ => 0,
    };
    let audits = &mission.autonomy.audits;
    let failed = audits.iter().filter(|a| !matches!(a.verdict.as_str(), "met" | "impossible")).count() as u64;
    CalibrationRecord {
        at: now_iso(),
        model: model.to_string(),
        goal: crate::evidence::sha256_hex(mission.goal.as_bytes())[..12].to_string(),
        estimate_secs: parse_estimate(&estimate),
        estimate,
        actual_secs: actual,
        tokens: mission.ext.tokens_used,
        claims: audits.len() as u64,
        claims_failed: failed,
        first_audit: audits.first().map(|a| a.verdict.clone()).unwrap_or_default(),
        audit_secs: median(audits.iter().map(|a| a.secs as f64).collect()).map(|s| s.round() as u64),
        outcome: mission.status.clone(),
        predictions: mission.ext.lines.iter().filter_map(|l| Some((l.prior?, l.posterior?))).collect(),
    }
}

/// Append the finished mission to the history (once per mission).
pub fn record(config_dir: &Path, mission: &mut Mission, model: &str) -> Option<CalibrationRecord> {
    if mission.autonomy.calibrated || mission.criteria.is_empty() && mission.autonomy.audits.is_empty() {
        return None;
    }
    let rec = record_for(mission, model);
    let p = path(config_dir);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&p).ok()?;
    writeln!(file, "{}", serde_json::to_string(&rec).ok()?).ok()?;
    mission.autonomy.calibrated = true;
    Some(rec)
}

pub fn load(config_dir: &Path) -> Vec<CalibrationRecord> {
    std::fs::read_to_string(path(config_dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Records for `model`, newest last, at most `n`.
pub fn recent<'a>(records: &'a [CalibrationRecord], model: &str, n: usize) -> Vec<&'a CalibrationRecord> {
    let mine: Vec<&CalibrationRecord> = records.iter().filter(|r| r.model == model).collect();
    let skip = mine.len().saturating_sub(n);
    mine.into_iter().skip(skip).collect()
}

/// The one-line measured summary for `model`, or None without history:
/// "your last 12 estimates ran 2.4× long on median; 4 of 15 done-claims
/// failed the audit".
pub fn summary(records: &[CalibrationRecord], model: &str) -> Option<String> {
    let mine = recent(records, model, 20);
    let mut parts = Vec::new();
    let ratios: Vec<f64> = mine.iter().filter_map(|r| Some(r.actual_secs as f64 / r.estimate_secs.filter(|e| *e > 0)? as f64)).collect();
    if !ratios.is_empty() {
        let m = median(ratios.clone()).unwrap_or(1.0);
        let n = ratios.len();
        let word = if n == 1 { "estimate" } else { "estimates" };
        parts.push(if (0.8..=1.25).contains(&m) {
            format!("your last {n} {word} were about right on median ({m:.1}×)")
        } else if m > 1.0 {
            format!("your last {n} {word} ran {m:.1}× long on median")
        } else {
            format!("your last {n} {word} ran {:.1}× short on median", 1.0 / m.max(0.01))
        });
    }
    let claims: u64 = mine.iter().map(|r| r.claims).sum();
    if claims > 0 {
        let failed: u64 = mine.iter().map(|r| r.claims_failed).sum();
        parts.push(format!("{failed} of {claims} done-claims failed the audit"));
    }
    let moves: Vec<f64> = mine.iter().flat_map(|r| r.predictions.iter().map(|(a, b)| (a - b).abs())).collect();
    if !moves.is_empty() {
        parts.push(format!("discovery predictions moved {:.2} on average after their experiment", moves.iter().sum::<f64>() / moves.len() as f64));
    }
    (!parts.is_empty()).then(|| clip(&parts.join("; "), 300))
}

/// Median audit duration for `model` from the history.
pub fn audit_secs(records: &[CalibrationRecord], model: &str) -> Option<u64> {
    median(recent(records, model, 20).iter().filter_map(|r| r.audit_secs.map(|s| s as f64)).collect()).map(|s| s.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_parse_in_common_forms() {
        assert_eq!(parse_estimate("~3h"), Some(10_800));
        assert_eq!(parse_estimate("about 2d"), Some(172_800));
        assert_eq!(parse_estimate("90m"), Some(5_400));
        assert_eq!(parse_estimate("1.5 hours"), Some(5_400));
        assert_eq!(parse_estimate("~45 min"), Some(2_700));
        assert_eq!(parse_estimate("soon"), None);
    }

    #[test]
    fn the_history_is_appended_once_per_mission_and_summarized_per_model() {
        let dir = tempfile::tempdir().unwrap();
        assert!(summary(&load(dir.path()), "m").is_none());
        for (est, actual, claims, failed) in [("~1h", 7_200u64, 2u64, 1u64), ("2h", 18_000, 1, 0), ("30m", 3_600, 3, 2)] {
            let mut m = Mission::new(&format!("goal {est}"));
            m.ext.charter = Some(crate::mission::Charter { estimate: est.into(), ..Default::default() });
            m.created_at = "2026-12-01T00:00:00Z".into();
            m.updated_at = (chrono::DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z").unwrap() + chrono::Duration::seconds(actual as i64)).to_rfc3339();
            for i in 0..claims {
                m.autonomy.audits.push(super::super::audit::AuditRecord { round: i as usize + 1, secs: 120, verdict: if i < failed { "not_met".into() } else { "met".into() }, ..Default::default() });
            }
            m.criteria.push(crate::harness::Criterion::new("x"));
            assert!(record(dir.path(), &mut m, "m").is_some());
            assert!(record(dir.path(), &mut m, "m").is_none(), "once per mission");
        }
        let all = load(dir.path());
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].estimate_secs, Some(3_600));
        let line = summary(&all, "m").unwrap();
        assert_eq!(line, "your last 3 estimates ran 2.0× long on median; 3 of 6 done-claims failed the audit");
        assert_eq!(audit_secs(&all, "m"), Some(120));
        assert!(summary(&all, "other-model").is_none());
    }
}
