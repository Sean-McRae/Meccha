//! Where a session's time goes: one line per model call, with how long it
//! waited for the first token and how much of the prompt the server reused.
//! Kept next to the session (`calls.jsonl`) and summed up in `/cost`. Sizes
//! and times only, never content.

use super::Lane;
use crate::provider::Usage;
use serde::Serialize;
use std::path::PathBuf;
use std::time::Duration;

pub const FILE: &str = "calls.jsonl";

/// One finished model call.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Call {
    pub at: String,
    pub lane: &'static str,
    pub model: String,
    /// Until the first token (all of it when nothing streamed).
    pub wait_ms: u64,
    pub total_ms: u64,
    /// The whole prompt, and the part the server had cached.
    pub prompt: u64,
    pub cached: u64,
    pub output: u64,
    /// Bytes of the request, and how many of them were on their way before it
    /// was due (see `provider::ahead`).
    pub sent: u64,
    pub early: u64,
    /// Bytes sent early since the last call that no request made use of.
    pub lost: u64,
}

impl Call {
    pub fn new(lane: Lane, model: &str, wait: Duration, total: Duration, usage: &Usage) -> Call {
        Call {
            at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            lane: lane.label(),
            model: model.to_string(),
            wait_ms: wait.as_millis() as u64,
            total_ms: total.as_millis() as u64,
            prompt: usage.input_tokens + usage.cache_read_input_tokens + usage.cache_creation_input_tokens,
            cached: usage.cache_read_input_tokens,
            output: usage.output_tokens,
            sent: 0,
            early: 0,
            lost: 0,
        }
    }
}

/// When the last call of `lane` in the log at `path` was answered.
pub fn last(path: &std::path::Path, lane: Lane) -> Option<chrono::DateTime<chrono::Utc>> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|line| {
        let call: serde_json::Value = serde_json::from_str(line).ok()?;
        (call["lane"] == lane.label()).then(|| call["at"].as_str()?.parse().ok()).flatten()
    })
}

/// This session's calls so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub calls: u64,
    /// Calls beside the main conversation and its subagents.
    pub side: u64,
    pub wait_ms: u64,
    pub write_ms: u64,
    pub prompt: u64,
    pub cached: u64,
}

impl Totals {
    fn add(&mut self, call: &Call) {
        self.calls += 1;
        self.side += u64::from(!matches!(call.lane, "main" | "agent"));
        self.wait_ms += call.wait_ms;
        self.write_ms += call.total_ms.saturating_sub(call.wait_ms);
        self.prompt += call.prompt;
        self.cached += call.cached;
    }

    /// `57 model calls (4 on the side) · waiting 6m 05s · writing 19m 02s ·
    /// 88% of the prompts reused`; `None` before the first call.
    pub fn line(&self) -> Option<String> {
        if self.calls == 0 {
            return None;
        }
        let time = |ms: u64| match ms / 1000 {
            s if s < 60 => format!("{s}s"),
            s => format!("{}m {:02}s", s / 60, s % 60),
        };
        let mut line = format!("{} model call{}", self.calls, if self.calls == 1 { "" } else { "s" });
        if self.side > 0 {
            line += &format!(" ({} on the side)", self.side);
        }
        line += &format!(" · waiting {} · writing {}", time(self.wait_ms), time(self.write_ms));
        if self.cached > 0 && self.prompt > 0 {
            line += &format!(" · {}% of the prompts reused", self.cached * 100 / self.prompt);
        }
        Some(line)
    }
}

#[derive(Default)]
pub struct Log {
    path: Option<PathBuf>,
    totals: Totals,
}

impl Log {
    /// Write to `path` from now on; a new session starts a new count.
    pub fn follow(&mut self, path: PathBuf) {
        if self.path.as_ref() != Some(&path) {
            *self = Log { path: Some(path), totals: Totals::default() };
        }
    }

    pub fn record(&mut self, call: Call) {
        self.totals.add(&call);
        let Some(path) = &self.path else { return };
        let Ok(line) = serde_json::to_string(&call) else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // A log that cannot be written must never stop the work.
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            use std::io::Write;
            let _ = file.write_all(format!("{line}\n").as_bytes());
        }
    }

    pub fn totals(&self) -> Totals {
        self.totals.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_add_up_and_are_written_without_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.files").join(FILE);
        let mut log = Log::default();
        assert_eq!(log.totals().line(), None);
        log.follow(path.clone());
        let usage = Usage { input_tokens: 200, cache_read_input_tokens: 800, output_tokens: 50, ..Usage::default() };
        log.record(Call::new(Lane::Main, "m", Duration::from_millis(2_000), Duration::from_millis(5_000), &usage));
        log.record(Call::new(Lane::Side, "m", Duration::from_millis(61_000), Duration::from_millis(62_000), &usage));
        assert_eq!(log.totals().line().unwrap(), "2 model calls (1 on the side) · waiting 1m 03s · writing 4s · 80% of the prompts reused");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2);
        let first: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!((first["lane"].as_str(), first["prompt"].as_u64(), first["cached"].as_u64()), (Some("main"), Some(1000), Some(800)));
        log.follow(path);
        assert_eq!(log.totals().calls, 2, "the same session keeps its count");
        log.follow(dir.path().join("other").join(FILE));
        assert_eq!(log.totals().calls, 0);
    }
}
