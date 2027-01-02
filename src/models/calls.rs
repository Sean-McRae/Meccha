//! Where a session's time goes: one line per model call, with how long it
//! waited for the first token, thought and wrote, how much of the prompt the
//! server reused, and what lay between two calls: the tools, mostly.
//! Kept next to the session (`calls.jsonl`) and summed up in `/cost`. Sizes
//! and times only, never content.

use super::Lane;
use crate::provider::{Delta, Usage};
use serde::Serialize;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const FILE: &str = "calls.jsonl";

/// What an answer consists of, as it comes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Parts {
    /// The first of it that is no thought.
    word: Option<Instant>,
    /// Characters thought, and written.
    thought: usize,
    said: usize,
}

impl Parts {
    pub fn hears(&mut self, delta: &Delta) {
        let said = match delta {
            Delta::Thinking(text) => return self.thought += text.len(),
            Delta::Text(text) => text.len(),
            Delta::ToolInput(more) => *more,
            _ => return,
        };
        self.said += said;
        self.word.get_or_insert_with(Instant::now);
    }
}

/// One finished model call.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Call {
    pub at: String,
    pub lane: &'static str,
    pub model: String,
    /// Until the first token. Of a reply that came in one piece: all but
    /// what it took to write it, as far as that is known.
    pub wait_ms: u64,
    pub total_ms: u64,
    /// The whole prompt, and the part the server had cached.
    pub prompt: u64,
    pub cached: u64,
    pub output: u64,
    /// Of that time from the first token to the first that is no thought, and
    /// about how many tokens it took.
    pub think_ms: u64,
    pub thought: u64,
    /// The pictures that went along, and the size of the whole request.
    pub pictures: u64,
    pub sent_kb: u64,
    /// Of that, what was on its way before the request was whole.
    pub ahead_kb: u64,
    /// In the main conversation: since the call before was answered.
    pub between_ms: u64,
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
            think_ms: 0,
            thought: 0,
            pictures: 0,
            sent_kb: 0,
            ahead_kb: 0,
            between_ms: 0,
        }
    }

    /// `started` and `first`: when it was asked, and when the first token came.
    pub fn with(mut self, parts: Parts, first: Option<Instant>, pictures: usize, sent: usize) -> Call {
        if parts.thought > 0 {
            let until = parts.word.unwrap_or_else(Instant::now);
            self.think_ms = first.map_or(0, |first| until.saturating_duration_since(first).as_millis() as u64);
            self.thought = self.output * parts.thought as u64 / (parts.thought + parts.said) as u64;
        }
        (self.pictures, self.sent_kb) = (pictures as u64, sent as u64 / 1000);
        self
    }

    /// `step 7: model 12.4 s (first token 0.5, thinking 9.1 for ~3100 tokens,
    /// writing 2.8 for 280) · read 31.0k, 96% known · 2 pictures · 210 KB ·
    /// 0.3 s since the step before`.
    fn line(&self, step: u64) -> String {
        let s = |ms: u64| format!("{:.1}", ms as f64 / 1000.0);
        let write = self.total_ms.saturating_sub(self.wait_ms + self.think_ms);
        let mut line = format!("step {step}: model {} s (first token {}", s(self.total_ms), s(self.wait_ms));
        if self.thought > 0 {
            line += &format!(", thinking {} for ~{} tokens", s(self.think_ms), self.thought);
        }
        line += &format!(", writing {} for {}) · read {:.1}k", s(write), self.output.saturating_sub(self.thought), self.prompt as f64 / 1000.0);
        if let Some(known) = (self.cached * 100).checked_div(self.prompt).filter(|_| self.cached > 0) {
            line += &format!(", {known}% known");
        }
        if self.pictures > 0 {
            line += &format!(" · {} picture{}", self.pictures, if self.pictures == 1 { "" } else { "s" });
        }
        line += &format!(" · {} KB", self.sent_kb);
        if self.ahead_kb > 0 {
            line += &format!(" ({} ahead)", self.ahead_kb);
        }
        if step > 1 {
            line += &format!(" · {} s since the step before", s(self.between_ms));
        }
        line
    }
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
    /// Of the main conversation: thinking, and what lay between its calls.
    pub think_ms: u64,
    pub between_ms: u64,
    pub steps: u64,
}

impl Totals {
    fn add(&mut self, call: &Call) {
        self.calls += 1;
        self.side += u64::from(!matches!(call.lane, "main" | "agent"));
        self.wait_ms += call.wait_ms;
        self.write_ms += call.total_ms.saturating_sub(call.wait_ms);
        self.prompt += call.prompt;
        self.cached += call.cached;
        self.think_ms += call.think_ms;
        self.between_ms += call.between_ms;
        self.steps += u64::from(call.lane == "main");
    }

    /// `57 model calls (4 on the side) · waiting 6m 05s · thinking 12m 40s ·
    /// writing 6m 22s · tools 40s · 88% of the prompts reused`; `None` before
    /// the first call. Between two calls lie the tools and the person.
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
        line += &format!(" · waiting {}", time(self.wait_ms));
        if self.think_ms > 0 {
            line += &format!(" · thinking {}", time(self.think_ms));
        }
        line += &format!(" · writing {}", time(self.write_ms.saturating_sub(self.think_ms)));
        if self.between_ms > 0 {
            line += &format!(" · between them {}", time(self.between_ms));
        }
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
    /// When the main conversation's last call was answered, and its line.
    answered: Option<Instant>,
    last: Option<String>,
}

impl Log {
    /// Write to `path` from now on; a new session starts a new count.
    pub fn follow(&mut self, path: PathBuf) {
        if self.path.as_ref() != Some(&path) {
            *self = Log { path: Some(path), ..Log::default() };
        }
    }

    pub fn record(&mut self, mut call: Call) {
        if call.lane == "main" {
            let now = Instant::now();
            if let Some(before) = self.answered.replace(now) {
                call.between_ms = (now.duration_since(before).as_millis() as u64).saturating_sub(call.total_ms);
            }
        }
        self.totals.add(&call);
        if call.lane == "main" {
            self.last = Some(call.line(self.totals.steps));
        }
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

    /// The main conversation's last call in a line, told once.
    pub fn take_last(&mut self) -> Option<String> {
        self.last.take()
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

    #[test]
    fn a_step_says_where_its_time_went() {
        let mut log = Log::default();
        let mut parts = Parts::default();
        let first = Instant::now();
        parts.hears(&Delta::Thinking("a".repeat(300)));
        std::thread::sleep(Duration::from_millis(30));
        parts.hears(&Delta::ToolInput(100));
        let usage = Usage { input_tokens: 500, cache_read_input_tokens: 9_500, output_tokens: 400, ..Usage::default() };
        let call = Call::new(Lane::Main, "m", Duration::from_millis(500), Duration::from_millis(3_000), &usage).with(parts, Some(first), 2, 210_000);
        assert!((30..2_500).contains(&call.think_ms) && call.thought == 300, "{call:?}");
        log.record(Call { think_ms: 1_500, ..call.clone() });
        assert_eq!(log.take_last().unwrap(), "step 1: model 3.0 s (first token 0.5, thinking 1.5 for ~300 tokens, writing 1.0 for 100) · read 10.0k, 95% known · 2 pictures · 210 KB");
        assert_eq!(log.take_last(), None, "told once");
        std::thread::sleep(Duration::from_millis(60));
        log.record(Call { total_ms: 10, wait_ms: 10, think_ms: 0, thought: 0, ..call.clone() });
        assert!(log.take_last().unwrap().ends_with("s since the step before") && log.totals().between_ms >= 40);
        // What runs beside the conversation is none of its steps.
        log.record(Call { lane: "side", ..call });
        assert_eq!((log.take_last(), log.totals().steps), (None, 2));
    }
}
