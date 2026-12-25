//! The model profile: everything Meccha adapts per (server, model), as
//! data. Every field has a universal default in `assets/models.json`; code
//! reads fields and server responses, never model or host names.
//!
//! `tools` and `harness` are extension sections: other subsystems (tool
//! profiles, harness settings) add their own keys there and read them with
//! [`ModelProfile::extension`]; resolution merges them like every other
//! section.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// One effort setting for the whole session, mapped per profile to whatever
/// field the target understands (`effort.levels`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Off,
    Low,
    Medium,
    High,
    Max,
}

impl Effort {
    pub fn parse(raw: &str) -> Option<Effort> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "no" | "0" => Some(Effort::Off),
            "low" | "minimal" | "1" => Some(Effort::Low),
            "medium" | "med" | "default" | "2" => Some(Effort::Medium),
            "high" | "3" => Some(Effort::High),
            "max" | "maximum" | "xhigh" | "4" => Some(Effort::Max),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Off => "off",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Max => "max",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelProfile {
    /// Table entries that matched, in the order they were applied.
    pub matched: Vec<String>,
    /// The server kind detected (a `servers` entry name), when known.
    pub server: Option<String>,
    pub limits: Limits,
    pub reasoning: Reasoning,
    pub effort: EffortProfile,
    pub sampling: Sampling,
    pub request: RequestShape,
    pub messages: MessageShape,
    pub calls: CallShape,
    pub cache: CacheProfile,
    pub speed: SpeedProfile,
    pub errors: ErrorProfile,
    /// Extension: tool-set settings. `tier` is read here; other keys belong
    /// to the tool subsystem.
    pub tools: ToolsSection,
    /// Extension: harness settings for the autonomy layer.
    pub harness: Map<String, Value>,
}

impl ModelProfile {
    /// An extension section (`tools` or `harness`) as JSON.
    pub fn extension(&self, section: &str) -> Value {
        match section {
            "tools" => serde_json::to_value(&self.tools).unwrap_or(Value::Null),
            "harness" => Value::Object(self.harness.clone()),
            _ => Value::Null,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Limits {
    /// What the table, a user file or the config says.
    pub context_window: Option<usize>,
    /// What the server reported or was observed to enforce: a ceiling no
    /// other layer can raise.
    pub served_window: Option<usize>,
    /// The model's trained length (an upper bound only).
    pub trained_window: Option<usize>,
    /// Used when nothing above is known.
    pub fallback_window: usize,
    pub max_output: Option<u32>,
    pub default_output: Option<u32>,
    pub fallback_output: u32,
    /// The fixed prefix (system prompt and tools) aims to stay within this
    /// share of the window.
    pub prefix_budget_pct: u32,
    /// And the tool list within this share.
    pub tool_budget_pct: u32,
    /// Reported prompt tokens over Meccha's chars/4 estimate, learned.
    pub token_ratio: f64,
}

impl Limits {
    /// The window Meccha plans for: the configured or tabled window, else
    /// the served one, else the fallback; never above what the server
    /// serves (or, when that is unknown, above the trained length).
    pub fn window(&self) -> usize {
        let base = self
            .context_window
            .filter(|w| *w > 0)
            .or(self.served_window)
            .unwrap_or(self.fallback_window.max(1024));
        let mut window = base;
        if let Some(served) = self.served_window.filter(|w| *w > 0) {
            window = window.min(served);
        } else if let Some(trained) = self.trained_window.filter(|w| *w > 0) {
            window = window.min(trained);
        }
        window.max(1024)
    }

    /// Where the window number came from, for `/status` and `doctor`.
    pub fn window_basis(&self) -> &'static str {
        let window = self.window();
        if self.served_window == Some(window) {
            "served"
        } else if self.context_window == Some(window) {
            "configured"
        } else if self.trained_window == Some(window) {
            "trained length"
        } else {
            "fallback"
        }
    }

    /// The output budget per request: the profile's default (else the
    /// fallback, or a sixteenth of a large window: a whole file with the
    /// thinking before it has to fit), never above the model's maximum or
    /// half the window.
    pub fn output_budget(&self) -> u32 {
        let mut budget = self.default_output.filter(|v| *v > 0).unwrap_or(self.fallback_output.max(256).max((self.window() / 16).min(65_536) as u32));
        if let Some(max) = self.max_output.filter(|v| *v > 0) {
            budget = budget.min(max);
        }
        budget.min((self.window() / 2).max(256) as u32)
    }

    pub fn ratio(&self) -> f64 {
        if self.token_ratio.is_finite() && self.token_ratio > 0.0 {
            self.token_ratio.clamp(0.5, 2.0)
        } else {
            1.0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Replay {
    /// Never send reasoning back.
    None,
    /// Only within the current tool loop (since the last real prompt).
    #[default]
    CurrentLoop,
    /// What was sent stays, so a new prompt changes nothing the server has
    /// read; older loops' reasoning goes when the history is rewritten.
    UntilCompaction,
    /// Every turn (template-rendering servers decide what to show).
    All,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Reasoning {
    pub replay: Replay,
    /// Openers and closers of reasoning written inline in the content.
    pub inline_tags: Vec<(String, String)>,
    /// Replay thinking that carries no signature on the Anthropic protocol.
    pub replay_unsigned: bool,
    /// The OpenAI-protocol field for thinking that arrived without one (for
    /// example from another protocol). Unset: such thinking is not sent, so
    /// no field the server never used is invented.
    pub field: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EffortProfile {
    /// The session's effort when the config sets none. Unset: nothing is
    /// sent and the server decides.
    pub default: Option<Effort>,
    /// Effort for side calls (summaries, titles) that do not share the main
    /// prefix, when `levels` maps it.
    pub side_calls: Option<Effort>,
    /// Effort for a step in the middle of work: the model has a result in
    /// front of it and says what to do next. Nothing limits how many steps
    /// there are; what a step does not settle, the next one sees settled.
    /// Unset: like the rest of the session.
    pub steps: Option<Effort>,
    /// Effort level → JSON merge patch applied to the request body.
    pub levels: BTreeMap<String, Value>,
}

impl EffortProfile {
    /// The effort for the next call of the main loop. An effort the person
    /// chose holds for every call.
    pub fn step(&self, after_a_result: bool) -> Option<Effort> {
        self.steps.filter(|_| after_a_result && self.default.is_none())
    }

    /// As [`EffortProfile::step`], or less where the caller asks for less and
    /// this model is paced at all.
    pub fn paced(&self, after_a_result: bool, less: Option<Effort>) -> Option<Effort> {
        less.filter(|_| self.step(true).is_some()).or_else(|| self.step(after_a_result))
    }

    pub fn patch(&self, effort: Effort) -> Option<&Value> {
        self.levels.get(effort.as_str()).filter(|v| v.is_object())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SamplingMode {
    /// Send the profile's values.
    #[default]
    Set,
    /// Send nothing the user did not configure: the server applies the
    /// model's own defaults.
    ServerDefault,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Sampling {
    pub mode: SamplingMode,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub min_p: Option<f64>,
    pub presence_penalty: Option<f64>,
    /// The server rejects temperature and top_p together: send only one.
    pub exclusive_temperature_top_p: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RequestShape {
    /// `max_tokens` or `max_completion_tokens` (OpenAI protocol).
    pub max_tokens_field: String,
    /// `stream_options.include_usage` (OpenAI protocol).
    pub stream_usage: bool,
    /// Ask for several tool calls per reply. Unset sends nothing.
    pub parallel_tool_calls: Option<bool>,
    /// Pin the main loop and side calls to their own server slots when the
    /// server reports more than one.
    pub slot_pinning: bool,
    /// Merged into every request body.
    pub extra_body: Map<String, Value>,
    /// Top-level body fields never sent (learned rejections land here).
    pub drop_fields: Vec<String>,
    /// Sent as `tool_choice` when tools are present.
    pub tool_choice: Option<Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdFormat {
    /// Sent as stored.
    Any,
    /// `[A-Za-z0-9_-]{1,40}`; anything else is mapped.
    #[default]
    Portable,
    /// At most 40 characters.
    Max40,
    /// Exactly nine letters and digits.
    Alnum9,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MessageShape {
    pub id_format: IdFormat,
    /// An assistant message with this text goes between tool results and a
    /// following user message (servers that require strict alternation).
    pub assistant_after_tool: Option<String>,
    /// Consecutive user messages are sent as one.
    pub merge_user_turns: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallMode {
    /// Tools go in the request's tool list; the server parses calls.
    #[default]
    Native,
    /// Tools are described in the system prompt and calls are read from
    /// the text (for serving stacks whose native parser misses them).
    Text,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CallShape {
    pub mode: CallMode,
    /// Repair malformed argument JSON and tool names before giving up.
    pub repair: bool,
    /// Recover calls written inside the reasoning of a reply that has none.
    pub recover_from_reasoning: bool,
    /// Other harnesses' tool names → Meccha's.
    pub aliases: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CacheProfile {
    pub monitor: bool,
    /// Reported reuse below this share of the expected reuse is a shortfall.
    pub shortfall_ratio: f64,
    pub min_expected_tokens: usize,
    /// Shortfalls in a row before the one quiet notice.
    pub notice_after: u32,
    /// Any divergence re-reads the whole prompt (hybrid, SWA, recurrent).
    pub fragile_prefix: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SpeedProfile {
    /// Measured generation below this many tokens a second counts as slow.
    pub slow_below_tps: f64,
    /// Set from the ledger at session start.
    pub slow: Option<bool>,
    pub generation_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    /// A slow model's effort when none is configured.
    pub slow_effort: Option<Effort>,
    /// A slow model's largest prompt tier.
    pub slow_max_tier: Option<String>,
    /// A slow model's inline tool-output limit, as a share of the usual one.
    pub slow_inline_output_factor: f64,
}

impl SpeedProfile {
    pub fn is_slow(&self) -> bool {
        self.slow.unwrap_or(false)
    }

    /// `≈ 40 s/turn` for a reply of `output_tokens` after `new_prompt_tokens`
    /// of prompt the cache does not hold.
    pub fn turn_seconds(&self, new_prompt_tokens: usize, output_tokens: usize) -> Option<f64> {
        let gen = self.generation_tps.filter(|v| *v > 0.0)?;
        let prefill = self.prefill_tps.filter(|v| *v > 0.0).map(|p| new_prompt_tokens as f64 / p).unwrap_or(0.0);
        Some(prefill + output_tokens as f64 / gen)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ErrorProfile {
    /// Regexes on an error body that mean the prompt did not fit; named
    /// groups `limit` and `used` carry the numbers when present.
    pub overflow: Vec<String>,
    /// Regexes that only read the figures (`limit`, `used`) of an overflow.
    pub overflow_numbers: Vec<String>,
    /// Reported prompt tokens below this share of the estimate mean the
    /// server cut the prompt without saying so.
    pub truncation_ratio: f64,
    /// How to give the server a bigger window, shown with truncation.
    pub window_fix_hint: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolsSection {
    /// `auto` (fit the budgets) or a tier: `full`, `standard`, `compact`,
    /// `lean`, `minimal`. The rest of the section is a tool profile
    /// (`load`, `defer`, `scriptMode`; see `tools::registry::ToolProfile`).
    pub tier: String,
    /// Keys owned by the tool subsystem.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_never_exceeds_what_the_server_serves() {
        let mut limits = Limits { fallback_window: 32_768, ..Limits::default() };
        assert_eq!((limits.window(), limits.window_basis()), (32_768, "fallback"));
        limits.context_window = Some(524_288);
        assert_eq!(limits.window(), 524_288);
        limits.served_window = Some(131_072);
        assert_eq!((limits.window(), limits.window_basis()), (131_072, "served"));
        limits.context_window = None;
        assert_eq!(limits.window(), 131_072);
        let trained = Limits { fallback_window: 32_768, trained_window: Some(8_192), ..Limits::default() };
        assert_eq!(trained.window(), 8_192);
    }

    #[test]
    fn output_budgets_follow_the_profile_within_the_window() {
        let limits = Limits { fallback_window: 32_768, fallback_output: 8_192, default_output: Some(32_768), ..Limits::default() };
        assert_eq!(limits.output_budget(), 16_384, "half the window at most");
        let roomy = Limits { context_window: Some(262_144), ..limits.clone() };
        assert_eq!(roomy.output_budget(), 32_768);
        let capped = Limits { max_output: Some(4_096), ..roomy };
        assert_eq!(capped.output_budget(), 4_096);
    }

    #[test]
    fn effort_names_parse_loosely() {
        assert_eq!(Effort::parse("High"), Some(Effort::High));
        assert_eq!(Effort::parse("none"), Some(Effort::Off));
        assert_eq!(Effort::parse("xhigh"), Some(Effort::Max));
        assert_eq!(Effort::parse("turbo"), None);
    }
}
