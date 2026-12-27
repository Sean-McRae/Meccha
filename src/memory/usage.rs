//! Usage tracking for activation ranking: `.usage.json` keeps the read
//! timestamps of each memory file (path inside the store → RFC 3339
//! times, newest last, at most `MAX_READS`). Ranking uses ACT-R base-level
//! activation, B = ln Σ (now − t_k)^−d with d = 0.5: frequent and recent
//! reads rank higher, and old reads fade without anything being deleted.

use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use std::path::Path;

const FILE: &str = ".usage.json";
const MAX_READS: usize = 64;
const DECAY: f64 = 0.5;

pub type Usage = BTreeMap<String, Vec<String>>;

pub fn load(root: &Path) -> Usage {
    super::read(&super::own::books(root).join(FILE))
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn record_read_at(root: &Path, rel: &str, now: DateTime<Utc>) {
    if !root.is_dir() {
        return;
    }
    let mut usage = load(root);
    let reads = usage.entry(rel.to_string()).or_default();
    reads.push(now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    if reads.len() > MAX_READS {
        let excess = reads.len() - MAX_READS;
        reads.drain(0..excess);
    }
    if let Ok(text) = serde_json::to_string_pretty(&usage) {
        let _ = super::write_atomic(&super::own::books(root).join(FILE), &text);
    }
}

pub fn record_read(root: &Path, rel: &str) {
    record_read_at(root, rel, Utc::now());
}

/// Base-level activation of one file's reads at `now`; `None` when it was
/// never read. Reads in the same second count as one second old.
pub fn activation(reads: &[String], now: DateTime<Utc>) -> Option<f64> {
    let sum: f64 = reads
        .iter()
        .filter_map(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| {
            let age = (now - t.with_timezone(&Utc)).num_seconds().max(1) as f64;
            age.powf(-DECAY)
        })
        .sum();
    (sum > 0.0).then(|| sum.ln())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn ts(t: DateTime<Utc>) -> String {
        t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    #[test]
    fn activation_prefers_frequent_and_recent_reads() {
        let now = Utc::now();
        let once_old = vec![ts(now - Duration::days(30))];
        let once_recent = vec![ts(now - Duration::hours(1))];
        let often_old: Vec<String> = (0..10).map(|i| ts(now - Duration::days(20 + i))).collect();
        let a_old = activation(&once_old, now).unwrap();
        let a_recent = activation(&once_recent, now).unwrap();
        let a_often = activation(&often_old, now).unwrap();
        assert!(a_recent > a_old);
        assert!(a_often > a_old);
        assert_eq!(activation(&[], now), None);
    }

    #[test]
    fn reads_are_recorded_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        for i in 0..70 {
            record_read_at(dir.path(), "notes/a.md", now - Duration::seconds(100 - i));
        }
        let usage = load(dir.path());
        assert_eq!(usage["notes/a.md"].len(), MAX_READS);
        // A store that does not exist is not created by reading.
        record_read(&dir.path().join("missing"), "x.md");
        assert!(!dir.path().join("missing").exists());
    }
}
