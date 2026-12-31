//! Prompt polish: whatever the person types is translated into a clear,
//! proportionate prompt before it reaches the agent.
//!
//! The translation keeps the intent and every concrete detail, states vague
//! asks ("make it better", "try harder") in the precise terms of the request's
//! own field, resolves references from the conversation, and leaves what it
//! cannot resolve as an explicit open question. It never adds scope: a small
//! ask stays one sentence, only a big or many-part ask gets a list.
//!
//! What the person typed is what is sent, stored, shown and rewound to; the
//! rewording only goes along with it for the agent (see [`reading_block`]).
//! Any failure (error, timeout, an answer that is no rewording: one that
//! drops a detail, balloons, argues or asks back) leaves it out.
//!
//! [`polish_message`] is the one entry point for every caller: the composer,
//! and what is typed while an agent works ([`PolishKind::Steer`]). It uses
//! whatever model the caller runs on (or `polish.model` from the config), through the
//! ordinary provider client, so it works with any provider. It goes out as a
//! side call: on its own slot, without reasoning where the model's profile
//! can turn it off.
//!
//! What is typed while an agent works is delivered as typed, at once; its
//! rewording runs beside the work and joins when it is ready
//! (`agent::steer_reading`).

use crate::config::AppConfigFile;
use crate::provider::{Block, ChatRequest, Message, ProviderClient};
use crate::runtime::Runtime;
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// When the composer polishes what is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolishMode {
    /// Send everything as typed.
    Off,
    /// Polish and send; the transcript shows what was sent.
    On,
    /// Polish, then show it and ask: send, edit, or send as typed.
    Preview,
}

impl PolishMode {
    pub fn parse(raw: &str) -> Option<PolishMode> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "on" | "auto" | "true" | "yes" => Some(PolishMode::On),
            "off" | "false" | "no" | "none" => Some(PolishMode::Off),
            "preview" | "confirm" | "ask" => Some(PolishMode::Preview),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PolishMode::Off => "off",
            PolishMode::On => "on",
            PolishMode::Preview => "preview",
        }
    }
}

/// Settings from the config's `polish` key: a mode string, or
/// `{"mode": "on", "model": "small", "timeoutSecs": 4}`.
#[derive(Clone, Debug, PartialEq)]
pub struct PolishSettings {
    pub mode: PolishMode,
    /// `None` (or `inherit`): the session's model. `small`/`fast`: the
    /// provider's `small_model`. Anything else: that model id.
    pub model: Option<String>,
    pub timeout: Duration,
}

/// The longest a prompt waits for its rewrite. One that takes longer is not
/// worth the wait: the original is what counts, and it goes out as typed.
pub const DEFAULT_TIMEOUT_SECS: u64 = 4;

impl Default for PolishSettings {
    fn default() -> Self {
        Self { mode: PolishMode::On, model: None, timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS) }
    }
}

impl PolishSettings {
    pub fn from_value(value: Option<&Value>) -> Self {
        let mut settings = Self::default();
        match value {
            Some(Value::String(mode)) => {
                if let Some(mode) = PolishMode::parse(mode) {
                    settings.mode = mode;
                }
            }
            Some(Value::Bool(on)) => settings.mode = if *on { PolishMode::On } else { PolishMode::Off },
            Some(Value::Object(map)) => {
                if let Some(mode) = map.get("mode").and_then(Value::as_str).and_then(PolishMode::parse) {
                    settings.mode = mode;
                }
                settings.model = map
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|m| !m.is_empty() && !matches!(*m, "inherit" | "default"))
                    .map(str::to_string);
                if let Some(secs) = map.get("timeoutSecs").and_then(Value::as_u64) {
                    settings.timeout = Duration::from_secs(secs.clamp(1, 300));
                }
            }
            _ => {}
        }
        settings
    }
}

/// The mode chosen with `/polish` in this process (the saved config is only
/// read at start).
static MODE_OVERRIDE: Mutex<Option<PolishMode>> = Mutex::new(None);

pub fn settings(app: &AppConfigFile) -> PolishSettings {
    let mut settings = PolishSettings::from_value(app.polish.as_ref());
    // Scripted mock conversations in tests must not lose replies to
    // translation requests: there, polish runs only when a test sets it.
    if cfg!(test) && app.polish.is_none() {
        settings.mode = PolishMode::Off;
    }
    if let Some(mode) = *MODE_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) {
        settings.mode = mode;
    }
    settings
}

/// Switch the mode now and save it, keeping any other `polish` keys.
pub fn set_mode(mode: PolishMode) -> anyhow::Result<()> {
    *MODE_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) = Some(mode);
    crate::config::update_app_config(|app| {
        app.polish = Some(match app.polish.take() {
            Some(Value::Object(mut map)) => {
                map.insert("mode".to_string(), Value::String(mode.name().to_string()));
                Value::Object(map)
            }
            _ => Value::String(mode.name().to_string()),
        })
    })
}

/// Who wrote the message and who reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolishKind {
    /// A person's prompt to the agent.
    Prompt,
    /// A person's message while the agent works.
    Steer,
    /// An agent's message rewritten for a person: plain words, outcome first.
    PlainSummary,
}

/// Why a message was sent as it was, without asking the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    Off,
    Empty,
    /// A slash command, `!` shell line or `#` memory line.
    Command,
    /// A short reply that needs no translation: "yes", "continue", "2".
    Reply,
    /// Already well formed and specific.
    Clean,
    /// Mostly pasted material; translating it would cost more than it helps.
    Large,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PolishOutcome {
    Polished { polished: String },
    /// The model judged the message already clear.
    Unchanged,
    Skipped(Skip),
    /// Timeout or a rejected answer: the original is sent.
    Failed(String),
    /// The server refused the call. The original is sent, and that call says
    /// what is wrong.
    Refused(String),
}

impl PolishOutcome {
    pub fn polished(&self) -> Option<&str> {
        match self {
            PolishOutcome::Polished { polished } => Some(polished),
            _ => None,
        }
    }
}

/// Messages over this many characters are sent as typed.
pub const MAX_POLISH_CHARS: usize = 12_000;

/// Replies that carry their whole meaning in the conversation already.
const REPLIES: &[&str] = &[
    "y", "n", "yes", "no", "yep", "nope", "yeah", "ok", "okay", "k", "sure", "thanks", "thank you", "thx", "ty",
    "continue", "go", "go on", "go ahead", "proceed", "do it", "stop", "wait", "lgtm", "looks good", "sounds good",
    "ship it", "next", "done", "retry", "again", "keep going", "perfect", "great", "nice", "cool", "good",
];

/// Chat shorthand and filler that a careful prompt does not contain.
const SLANG: &[&str] = &[
    "u", "ur", "pls", "plz", "idk", "imo", "imho", "lol", "lmao", "gonna", "wanna", "gotta", "kinda", "sorta", "ya",
    "tho", "rn", "bc", "cuz", "smth", "sth", "w/", "w/o", "dont", "cant", "wont", "im", "ive", "doesnt", "isnt",
    "didnt", "thats", "whats", "theres", "youre", "basically", "literally", "stuff", "whatever", "etc", "asap", "omg",
    "wtf", "ugh", "btw", "nvm", "ofc", "tbh", "fr",
];

/// Words that leave the agent guessing what is meant or what "good" is.
const VAGUE: &[&str] = &[
    "it", "this", "that", "these", "those", "thing", "things", "better", "harder", "nicer", "cleaner", "improve",
    "fix", "properly", "somehow", "something", "anything", "everything", "same", "again", "more", "less", "work",
    "working", "broken", "weird", "wrong", "good", "bad", "ugly", "slow", "faster",
];

fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '\'').to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// The prose of a message: fenced code blocks removed.
fn prose(text: &str) -> String {
    let mut out = String::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// A message that is already a good prompt: it starts and ends like a
/// sentence, has no chat shorthand or vague words, and no run-on sentence.
pub fn looks_clean(text: &str) -> bool {
    let prose = prose(text);
    let trimmed = prose.trim();
    let Some(first) = trimmed.chars().next() else { return true };
    let starts_well = first.is_uppercase() || matches!(first, '`' | '@' | '"' | '/' | '-' | '*' | '#') || first.is_ascii_digit();
    let ends_well = trimmed.ends_with(['.', '?', '!', '`', ')', ':', '"']);
    if !starts_well || !ends_well {
        return false;
    }
    let all = words(trimmed);
    if all.iter().any(|w| SLANG.contains(&w.as_str()) || VAGUE.contains(&w.as_str())) {
        return false;
    }
    // A lowercase " i " or a doubled word reads as typed in a hurry.
    if trimmed.contains(" i ") || all.windows(2).any(|p| p[0] == p[1] && p[0].len() > 2) {
        return false;
    }
    if trimmed.contains("??") || trimmed.contains("!!") || trimmed.contains("...") {
        return false;
    }
    trimmed
        .split(['.', '?', '!', '\n'])
        .all(|sentence| sentence.split_whitespace().count() <= 35)
}

/// A few plain words: nothing in them to put in order. Whether they need the
/// model cannot be asked of the model, that call is the wait being saved. The
/// numbers are a judgement, not a measurement: three words name a thing and
/// what to do with it, and 24 characters is about as much in writing without
/// spaces. Being wrong is cheap: the words reach the agent as typed, as they
/// do beside every polished prompt.
fn is_brief(text: &str) -> bool {
    text.chars().count() <= 24 && text.split_whitespace().count() <= 3 && !words(text).iter().any(|w| SLANG.contains(&w.as_str()) || VAGUE.contains(&w.as_str()))
}

/// Whether to send `text` as typed without asking the model, and why.
pub fn skip_reason(text: &str, kind: PolishKind) -> Option<Skip> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Skip::Empty);
    }
    if kind != PolishKind::PlainSummary && trimmed.starts_with(['/', '!', '#']) {
        return Some(Skip::Command);
    }
    if trimmed.len() > MAX_POLISH_CHARS {
        return Some(Skip::Large);
    }
    let prose = prose(trimmed);
    let lowered = prose.trim().trim_end_matches(['.', '!', '?']).to_ascii_lowercase();
    if lowered.is_empty() || REPLIES.contains(&lowered.as_str()) || lowered.chars().all(|c| c.is_ascii_digit() || c.is_whitespace()) {
        return Some(Skip::Reply);
    }
    if kind != PolishKind::PlainSummary && (looks_clean(trimmed) || is_brief(trimmed)) {
        return Some(Skip::Clean);
    }
    None
}

/// How big the task is, so the translation stays proportionate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scale {
    /// One small ask: one or two sentences.
    Small,
    /// A few parts: a short paragraph, a short list if they are distinct.
    Medium,
    /// Many asks or a long brief: a goal line and a compact list.
    Large,
}

/// Distinct asks in a message: sentences, list items and joined clauses
/// of two or more words.
pub fn ask_count(text: &str) -> usize {
    let prose = prose(text).to_ascii_lowercase();
    let mut pieces = vec![prose];
    for sep in [".", "?", "!", ";", "\n", " and also ", " also ", " and ", " plus ", ", then ", " then "] {
        pieces = pieces.iter().flat_map(|p| p.split(sep).map(str::to_string).collect::<Vec<_>>()).collect();
    }
    pieces.iter().filter(|p| p.split_whitespace().count() >= 2).count().max(1)
}

pub fn task_scale(text: &str) -> Scale {
    let count = words(&prose(text)).len();
    let asks = ask_count(text);
    if (asks <= 1 && count <= 30) || (asks <= 2 && count <= 15) {
        Scale::Small
    } else if asks >= 5 || count > 120 {
        Scale::Large
    } else {
        Scale::Medium
    }
}

/// The most words a translation of `text` should take; answers over twice
/// this are rejected as inflated.
pub fn word_budget(text: &str) -> usize {
    let count = words(&prose(text)).len();
    match task_scale(text) {
        // A word or two does not become a paragraph.
        Scale::Small => (12 + count * 3).min(40),
        Scale::Medium => (count * 3 / 2).clamp(80, 200),
        Scale::Large => (count * 6 / 5).clamp(150, 450),
    }
}

fn scale_rule(text: &str) -> String {
    let budget = word_budget(text);
    match task_scale(text) {
        Scale::Small => format!(
            "Size: this is a small, single request. Write one or two plain sentences, at most about {budget} words. No list, no headings, no extra steps."
        ),
        Scale::Medium => format!(
            "Size: this request has a few parts. Write a short paragraph, or a short list only for distinct asks or constraints, at most about {budget} words. No headings."
        ),
        Scale::Large => format!(
            "Size: this is a large or many-part request. Open with one sentence stating the goal, then a compact list of the asks, constraints and details the message gives, at most about {budget} words. No headings, no empty sections."
        ),
    }
}

const SYSTEM: &str = "You translate a message into a clear, precise prompt for an AI agent. You are a translator, not the agent: never answer the message, do the task, or plan it.

Keep:
- The intent and the scope exactly. Never add requirements, steps, files, tests, or preferences the message does not state or clearly imply, and never drop one.
- Every concrete detail verbatim: names, paths, @mentions, [[code N]] and [Pasted text #N] placeholders, commands, code, numbers, versions, URLs, error text, quoted text. A placeholder stands for content the agent receives in full: copy it exactly and never treat that content as missing.
- Priority and certainty as expressed (\"maybe\", \"if possible\", \"must\", \"first\", \"urgent\"). Convey frustration as plain urgency, never as profanity.
- How close, how exact and how much the person wants it: a loose wish stays loose, one thing stays one thing.
- The writer's voice: first person, addressed to the agent (\"Fix…\", \"I want…\").
- The outcome the person wants to end up with (an answer, an approach, a decision, a change, a finished thing), judged from the whole message and its context however it is worded: make the wording clearer, never turn one kind of outcome into another.

Translate:
- State lay or vague wording in the precise terms an expert in this request's field would use, whatever the field (infer it from the message, conversation, and project). Use a term only when it makes the meaning sharper, never for show.
- Vague asks (\"make it better\", \"try harder\", \"fix it\", \"clean this up\"): name what \"it\" is and what \"better\" most plausibly means here, from what just happened in the conversation and the project, as concrete criteria. \"Better\" means better at what it already does (correctness, robustness, clarity, speed), not new features: when a vague ask could be read as licence to expand scope, say it stays within what exists.
- Resolve references (\"it\", \"that file\", \"like before\") from the context, only when the context settles them; write the resolved name. Never name a file, function or cause that neither the message nor the conversation names: you have not seen the project, and the agent finds the place itself.
- When something cannot be resolved, do not guess: keep it as written and end with \"Open question: …\" (one line per question) for the agent to settle or ask.
- Fix spelling, grammar, and run-on sentences.

Proportion: an expert knows when a task is simple. A simple ask stays short and simple, usually one sentence in better words. Only a big or many-part ask gets a list. Never inflate a small ask into a specification, never add headings, preamble, or sign-off.

If the message is already clear, specific, and well formed, reply with exactly: UNCHANGED
Otherwise reply with only the translated message.

Examples (the shape, not the content):
Message: \"fix teh typo in readme its recieve\"
Reply: Fix the misspelling \"recieve\" in the README.
Context: the agent just made the CLI's error messages print stack traces. Message: \"make it better\"
Reply: Improve the CLI's error messages: show a one-line, human-readable cause and the action to take, and keep the stack trace out of default output.
Message: \"the date stuff is kinda bad make it better\"
Reply: Improve the date handling: fix correctness bugs and edge cases in the existing functions; do not add new functions unless asked.
Message: \"try harder\" (no earlier context)
Reply: Try again with a more thorough approach.
Open question: What fell short in the last attempt?";

const STEER: &str = "This message was sent while the agent was already working, to steer it. Keep it a steer: say what to change, stop, or add, relative to the work in progress.";

const PLAIN: &str = "You rewrite an AI agent's message for the person it works for, in plain words. Lead with the outcome in one sentence, then only what the person needs: what changed, what is left, what they must decide. Keep every path, number, command, and name exactly; add no claims, no praise, no preamble. Never longer than the original; usually much shorter. Reply with only the rewritten message.";

/// What the translator knows besides the message: the project and the
/// newest part of the conversation (oldest first, newest kept).
pub fn context_from(cwd: &Path, messages: &[Message]) -> String {
    const BUDGET: usize = 5_000;
    let project = cwd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut turns: Vec<String> = Vec::new();
    let mut used = 0usize;
    for message in messages.iter().rev() {
        let mut parts: Vec<String> = Vec::new();
        for block in &message.content {
            match block {
                Block::Text { text } if !text.trim_start().starts_with("<turn_context>") => {
                    let text = text.trim();
                    if !text.is_empty() {
                        parts.push(clip(text, if message.role == "user" { 500 } else { 800 }));
                    }
                }
                Block::ToolUse { name, input, .. } => {
                    let target = ["file_path", "path", "command", "pattern", "url", "description"]
                        .iter()
                        .find_map(|k| input.get(*k).and_then(Value::as_str))
                        .unwrap_or("");
                    parts.push(format!("[{name} {}]", clip(target, 120)));
                }
                Block::ToolResult { is_error: true, content, .. } => {
                    parts.push(format!("[error: {}]", clip(content.trim(), 200)));
                }
                _ => {}
            }
        }
        if parts.is_empty() {
            continue;
        }
        let line = format!("{}: {}", message.role, parts.join(" "));
        if used + line.len() > BUDGET {
            break;
        }
        used += line.len();
        turns.push(line);
        if turns.len() >= 12 {
            break;
        }
    }
    turns.reverse();
    let mut out = format!("Project directory: {project}\n");
    let kinds = file_kinds(cwd);
    if !kinds.is_empty() {
        out.push_str(&format!("It holds: {}\n", kinds.join(", ")));
    }
    if turns.is_empty() {
        out.push_str("Conversation so far: none (this is the first message).\n");
    } else {
        out.push_str("Conversation so far (oldest first):\n");
        for turn in turns {
            out.push_str(&turn);
            out.push('\n');
        }
    }
    out
}

/// What [`file_kinds`] knows, folder by folder.
static KINDS: Mutex<std::collections::BTreeMap<std::path::PathBuf, Vec<String>>> = Mutex::new(std::collections::BTreeMap::new());

/// See beside the work what kinds of files are there, for the next message:
/// at the start and after each turn. A walk through a project takes longer
/// than all else that stands before a request.
pub fn look_around(cwd: &Path) {
    if cfg!(test) {
        return;
    }
    let cwd = cwd.to_path_buf();
    std::thread::spawn(move || {
        let kinds = count_kinds(&cwd);
        KINDS.lock().unwrap_or_else(|p| p.into_inner()).insert(cwd, kinds);
    });
}

/// What kinds of files the project holds, most common first (`14 py, 3 md`;
/// ignore rules honored): enough to tell the field. Names are left out on
/// purpose: a translator that sees them points the agent at the one that
/// sounds right, without having read it. As of the last turn.
fn file_kinds(cwd: &Path) -> Vec<String> {
    if cfg!(test) {
        return count_kinds(cwd);
    }
    let known = KINDS.lock().unwrap_or_else(|p| p.into_inner()).get(cwd).cloned();
    known.unwrap_or_else(|| {
        let kinds = count_kinds(cwd);
        KINDS.lock().unwrap_or_else(|p| p.into_inner()).insert(cwd.to_path_buf(), kinds.clone());
        kinds
    })
}

fn count_kinds(cwd: &Path) -> Vec<String> {
    if cwd.parent().is_none() || cwd == crate::config::home_dir() {
        return Vec::new();
    }
    let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();
    ignore::WalkBuilder::new(cwd)
        .max_depth(Some(3))
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .take(2_000)
        .filter_map(|entry| entry.path().extension().map(|e| e.to_string_lossy().to_ascii_lowercase()))
        .for_each(|kind| *kinds.entry(kind).or_default() += 1);
    let mut kinds: Vec<(usize, String)> = kinds.into_iter().map(|(kind, count)| (count, kind)).collect();
    kinds.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    kinds.into_iter().take(6).map(|(count, kind)| format!("{count} {kind}")).collect()
}

/// Whether a reply argues about the message, or asks back: it puts more
/// questions than the message has sentences to be questions, or goes on
/// after a question the message did not ask. The lines for open questions
/// at its end are apart from this.
fn talks_back(message: &str, reply: &str) -> bool {
    // Where a sentence ends, not in an address or a pattern.
    let ends = |text: &str| -> Vec<usize> {
        let marks = text.char_indices().filter(|(_, c)| ['?', '？', '؟'].contains(c)).map(|(at, c)| (c, at + c.len_utf8()));
        marks.filter(|(c, after)| *c == '？' || text[*after..].chars().next().is_none_or(char::is_whitespace)).map(|(_, after)| after).collect()
    };
    let body: Vec<&str> = reply.lines().map(str::trim).filter(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("open question")).collect();
    let body = body.join(" ");
    let (asked, asks) = (ends(message).len(), ends(&body));
    asks.len() > asked.max(1) || asked == 0 && asks.first().is_some_and(|at| !body[*at..].trim().is_empty())
}

/// A number the rewrite brings that neither the message nor the context has:
/// an answer worked out, not a rewording. A message without digits may have
/// spelled its numbers.
fn invented_number(rewrite: &str, message: &str, context: &str) -> Option<String> {
    let numbers = |text: &str| -> Vec<String> { text.split(|c: char| !c.is_ascii_digit()).filter(|n| n.len() > 1).map(str::to_string).collect() };
    if !message.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let known = numbers(&format!("{message}\n{context}"));
    numbers(rewrite).into_iter().find(|n| !known.contains(n))
}

/// A file the rewrite names that neither the message nor the context does.
fn invented_file(rewrite: &str, message: &str, context: &str) -> Option<String> {
    let known = format!("{message}\n{context}").to_ascii_lowercase();
    concrete_details(rewrite).into_iter().find(|detail| {
        let name = detail.trim_start_matches('@').rsplit(['/', '\\']).next().unwrap_or(detail).to_ascii_lowercase();
        let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
        !detail.contains(char::is_whitespace) && !detail.contains("://") && has_extension(&name) && !known.contains(stem)
    })
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}…")
}

/// Fenced code blocks swapped for `[[code N]]`, so the translator never
/// retypes (or mangles) code; restored after.
fn hold_code(text: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for line in text.split_inclusive('\n') {
        let fence = line.trim_start().starts_with("```");
        match current.as_mut() {
            None if fence => current = Some(line.to_string()),
            None => out.push_str(line),
            Some(block) => {
                block.push_str(line);
                if fence {
                    blocks.push(block.trim_end_matches('\n').to_string());
                    out.push_str(&format!("[[code {}]]", blocks.len()));
                    if line.ends_with('\n') {
                        out.push('\n');
                    }
                    current = None;
                }
            }
        }
    }
    // An unclosed fence stays as typed.
    if let Some(block) = current {
        out.push_str(&block);
    }
    (out, blocks)
}

/// The request sent to the translator. Public so callers and tests can see
/// exactly what the model is asked.
pub fn build_request(model: &str, kind: PolishKind, held: &str, context: &str) -> ChatRequest {
    let (system, instruction) = match kind {
        PolishKind::PlainSummary => (PLAIN.to_string(), String::new()),
        PolishKind::Prompt => (SYSTEM.to_string(), scale_rule(held)),
        PolishKind::Steer => (SYSTEM.to_string(), format!("{STEER}\n{}", scale_rule(held))),
    };
    let mut user = format!("<context>\n{}</context>\n", context.trim_end_matches('\n').to_string() + "\n");
    if !instruction.is_empty() {
        user.push_str(&format!("<instructions>\n{instruction}\n</instructions>\n"));
    }
    user.push_str(&format!("<message>\n{held}\n</message>"));
    let budget = word_budget(held) as u32;
    // Room for the answer at twice its budget, plus thinking on models that
    // think out loud.
    let max_tokens = (budget * 4 + 1024).clamp(1024, 4096);
    ChatRequest::new(model, &system, vec![Message::user_text(user)], Vec::new(), max_tokens)
}

/// Strip what models wrap answers in: think blocks, an outer fence, a
/// `Here is…:` lead-in, `<polished>` tags.
fn unwrap_reply(reply: &str) -> String {
    let mut text = reply.to_string();
    while let (Some(start), Some(end)) = (text.find("<think>"), text.find("</think>")) {
        if end < start {
            break;
        }
        text.replace_range(start..end + "</think>".len(), "");
    }
    let mut text = text.trim().to_string();
    for tag in ["polished", "message", "prompt", "rewritten"] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if text.starts_with(&open) && text.ends_with(&close) {
            text = text[open.len()..text.len() - close.len()].trim().to_string();
        }
    }
    if text.starts_with("```") && text.ends_with("```") && text.len() > 6 {
        let inner = &text[3..text.len() - 3];
        let inner = inner.split_once('\n').map(|(_, rest)| rest).unwrap_or(inner);
        text = inner.trim().to_string();
    }
    if let Some((first, rest)) = text.split_once('\n') {
        let lead = first.trim().to_ascii_lowercase();
        if lead.ends_with(':') && (lead.starts_with("here") || lead.starts_with("rewritten") || lead.starts_with("polished") || lead.starts_with("translated")) {
            text = rest.trim().to_string();
        }
    }
    text
}

/// The concrete details of a message that a translation must keep exactly:
/// code spans, quotes, URLs, mentions, paths, numbers, identifiers, flags,
/// paste chips and code placeholders.
pub fn concrete_details(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let s = s.to_string();
        if !s.is_empty() && !found.contains(&s) {
            found.push(s);
        }
    };
    // Spans: `code` and "quotes".
    for delim in ['`', '"'] {
        let parts: Vec<&str> = text.split(delim).collect();
        if parts.len() >= 3 {
            for (i, part) in parts.iter().enumerate() {
                if i % 2 == 1 && i + 1 < parts.len() && !part.trim().is_empty() && !part.contains('\n') {
                    push(part);
                }
            }
        }
    }
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        let Some(len) = rest[start..].find(']') else { break };
        let chip = &rest[start..start + len + 1];
        if chip.starts_with("[Pasted text #") || chip.starts_with("[[code ") {
            push(chip.trim_end_matches(']').trim_end_matches(']'));
        }
        rest = &rest[start + len + 1..];
    }
    for raw in text.split_whitespace() {
        let token = raw.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '"' | '`' | '\'' | '!' | '?' | '[' | ']'));
        let token = token.trim_end_matches(['.', ':']);
        if token.len() < 2 || token.starts_with("[Pasted") {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if matches!(lower.as_str(), "w/" | "w/o" | "and/or" | "i/o" | "n/a" | "24/7") {
            continue;
        }
        let url = lower.starts_with("http://") || lower.starts_with("https://");
        let mention = token.starts_with('@') && token.len() > 1;
        let path = token.contains('/') || token.contains('\\') || has_extension(token);
        let number = token.chars().any(|c| c.is_ascii_digit());
        let ident = token.contains('_') || token.contains("::") || token.starts_with("--") || is_camel(token);
        if url || mention || path || number || ident {
            push(token);
        }
    }
    found
}

fn has_extension(token: &str) -> bool {
    let Some((stem, ext)) = token.rsplit_once('.') else { return false };
    !stem.is_empty()
        && (1..=5).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && ext.chars().any(|c| c.is_ascii_alphabetic())
        && !stem.ends_with('.')
}

fn is_camel(token: &str) -> bool {
    let chars: Vec<char> = token.chars().collect();
    chars.iter().all(|c| c.is_alphanumeric()) && chars.windows(2).any(|w| w[0].is_lowercase() && w[1].is_uppercase())
}

/// Check and finish a translator reply. `Ok(None)`: keep the original.
pub fn accept_reply(held: &str, blocks: &[String], reply: &str, kind: PolishKind) -> Result<Option<String>, String> {
    let text = unwrap_reply(reply);
    if text.is_empty() {
        return Err("the model returned nothing".to_string());
    }
    let bare = text.trim_end_matches(['.', '!']).trim();
    if bare.eq_ignore_ascii_case("unchanged") {
        return Ok(None);
    }
    // `{}` or another bare value where a sentence was asked for.
    let is_data = |text: &str| serde_json::from_str::<serde_json::Value>(text).is_ok();
    if !text.chars().any(char::is_alphabetic) && held.chars().any(char::is_alphabetic) || is_data(&text) && !is_data(held) {
        return Err("the model returned no rewrite".to_string());
    }
    if kind != PolishKind::PlainSummary {
        let budget = word_budget(held);
        let count = words(&prose(&text)).len();
        if count > budget * 2 && count > words(held).len() * 2 {
            return Err(format!("the rewrite grew to {count} words for a {}-word message", words(held).len()));
        }
        let reply_prose = prose(&text);
        if talks_back(held, &reply_prose) {
            return Err("the reply discusses the message instead of rewording it".to_string());
        }
        // Structure the message did not have: headings, or a list for a
        // small ask.
        let prose_lines: Vec<&str> = reply_prose.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let had_headings = held.lines().any(|l| l.trim_start().starts_with("# ") || l.trim_start().starts_with("## "));
        if !had_headings && prose_lines.iter().any(|l| l.starts_with("# ") || l.starts_with("## ") || l.starts_with("### ")) {
            return Err("the rewrite added headings".to_string());
        }
        let body_lines = prose_lines.iter().filter(|l| !l.to_ascii_lowercase().starts_with("open question")).count();
        if task_scale(held) == Scale::Small && body_lines > 3 {
            return Err(format!("the rewrite grew to {body_lines} lines for a small ask"));
        }
    }
    // Every held code block and paste comes back: one the rewrite dropped
    // is put back after it, in the original order, so the agent still gets
    // what was pasted.
    let mut out = text;
    for index in 0..blocks.len() {
        let marker = format!("[[code {}]]", index + 1);
        if !out.contains(&marker) {
            out.push_str(&format!("\n{marker}"));
        }
    }
    let details = if kind == PolishKind::PlainSummary { Vec::new() } else { concrete_details(held) };
    for chip in details.iter().filter(|d| d.starts_with("[Pasted text #")) {
        if out.contains(chip.as_str()) {
            continue;
        }
        // A shortened chip (`[Pasted text #1]`) is put back where the
        // rewrite referred to it; otherwise the chip goes after it.
        let short = chip.split(" +").next().map(|head| format!("{head}]")).unwrap_or_default();
        if !short.is_empty() && out.contains(&short) {
            out = out.replacen(&short, &format!("{chip}]"), 1);
        } else {
            out.push_str(&format!("\n{chip}]"));
        }
    }
    for (index, block) in blocks.iter().enumerate() {
        out = out.replace(&format!("[[code {}]]", index + 1), block);
    }
    let missing: Vec<String> = details
        .into_iter()
        .filter(|d| !d.starts_with("[[code "))
        .filter(|detail| !out.contains(detail.as_str()))
        .collect();
    if !missing.is_empty() {
        let list: Vec<String> = missing.iter().map(|d| format!("`{d}`")).collect();
        out.push_str(&format!("\n\nExact details from the original: {}", list.join(", ")));
    }
    let restored = restore_original(held, blocks);
    if normalize(&out) == normalize(&restored) {
        return Ok(None);
    }
    Ok(Some(out))
}

fn restore_original(held: &str, blocks: &[String]) -> String {
    let mut out = held.to_string();
    for (index, block) in blocks.iter().enumerate() {
        out = out.replace(&format!("[[code {}]]", index + 1), block);
    }
    out
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

/// Translate `text` with `provider` and `model`, within `timeout`. No mode
/// or skip checks: [`polish_message`] does those.
pub async fn polish_with(
    provider: &ProviderClient,
    model: &str,
    kind: PolishKind,
    text: &str,
    context: &str,
    timeout: Duration,
) -> PolishOutcome {
    let (held, blocks) = hold_code(text.trim());
    let request = build_request(model, kind, &held, context);
    let options = crate::models::side::separate_options(None);
    match tokio::time::timeout(timeout, provider.stream_with_options(&request, options, &|_| {}, &|_| {})).await {
        Err(_) => PolishOutcome::Failed(format!("no answer in {}s", timeout.as_secs())),
        Ok(Err(err)) => PolishOutcome::Refused(short_error(&err)),
        Ok(Ok(response)) => match accept_reply(&held, &blocks, &response.text(), kind) {
            Ok(Some(polished)) => match invented_file(&polished, text, context) {
                Some(file) => PolishOutcome::Failed(format!("the rewrite named {file}, which you did not")),
                None => match invented_number(&polished, text, context) {
                    Some(number) => PolishOutcome::Failed(format!("the rewrite brought in {number}, which you did not write")),
                    None => PolishOutcome::Polished { polished },
                },
            },
            Ok(None) => PolishOutcome::Unchanged,
            Err(reason) => PolishOutcome::Failed(reason),
        },
    }
}

fn short_error(err: &anyhow::Error) -> String {
    if let Some(provider) = err.downcast_ref::<crate::provider::ProviderError>() {
        return provider.short_reason();
    }
    let text = format!("{err}");
    clip(text.lines().next().unwrap_or("error"), 80)
}

/// The entry point: polish `text` of `kind` for an agent running `runtime`
/// on `session_model`, with `recent` as its conversation. Honors the
/// `polish` settings (mode, model, timeout) and the skip rules, and
/// never fails: anything but `Polished` means send the original.
pub fn polish_message<'a>(
    runtime: &'a Runtime,
    session_model: &'a str,
    kind: PolishKind,
    text: &'a str,
    recent: &'a [Message],
) -> BoxFuture<'a, PolishOutcome> {
    Box::pin(polish_message_unboxed(runtime, session_model, kind, text, recent))
}

async fn polish_message_unboxed(
    runtime: &Runtime,
    session_model: &str,
    kind: PolishKind,
    text: &str,
    recent: &[Message],
) -> PolishOutcome {
    let settings = settings(&runtime.app_config);
    let wanted = match kind {
        PolishKind::Prompt | PolishKind::Steer => settings.mode != PolishMode::Off,
        PolishKind::PlainSummary => true,
    };
    if !wanted {
        return PolishOutcome::Skipped(Skip::Off);
    }
    if let Some(skip) = skip_reason(text, kind) {
        return PolishOutcome::Skipped(skip);
    }
    let model = match settings.model.as_deref() {
        Some(choice) => runtime.model_for(Some(choice)),
        None => session_model.to_string(),
    };
    let context = format!("{}{}", crate::memory::pointers::for_side(&runtime.cwd, &runtime.config_dir, text, !recent.is_empty()), context_from(&runtime.cwd, recent));
    // Nothing waits for a steer's rewording, so it may take its time.
    let timeout = if kind == PolishKind::Steer { settings.timeout.max(STEER_TIMEOUT) } else { settings.timeout };
    polish_with(&runtime.provider, &model, kind, text, &context, timeout).await
}

/// How long the rewording of a message that went out already may take.
const STEER_TIMEOUT: Duration = Duration::from_secs(20);

/// Whether a rewording can be made while the agent works on `session_model`
/// without taking the server from it: one that does several things at once,
/// or another model chosen for it.
pub fn beside_the_work(runtime: &Runtime, session_model: &str) -> bool {
    let chosen = settings(&runtime.app_config).model.map(|m| runtime.model_for(Some(&m)));
    chosen.is_some_and(|m| m != session_model) || runtime.provider.at_once(session_model)
}

/// Whether the agent reads a loosely worded message itself: where a rewording
/// would only make the person wait for their answer, and they did not choose
/// to have one.
pub fn left_to_the_agent(runtime: &Runtime, session_model: &str) -> bool {
    let chosen = runtime.app_config.polish.is_some() || MODE_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()).is_some();
    !chosen && !beside_the_work(runtime, session_model)
}

/// The newest messages with only what [`context_from`] reads of them.
pub fn recent_of(messages: &[Message]) -> Vec<Message> {
    let kept = |b: &Block| matches!(b, Block::Text { .. } | Block::ToolUse { .. } | Block::ToolResult { is_error: true, .. });
    let from = messages.len().saturating_sub(24);
    messages[from..].iter().map(|m| Message { role: m.role.clone(), content: m.content.iter().filter(|b| kept(b)).cloned().collect(), said: m.said.clone() }).collect()
}

/// The block that carries the rewording of a message. The message itself is
/// delivered in the person's own words.
pub fn reading_block(polished: &str) -> String {
    format!(
        "<reworded_message>\n{}\n</reworded_message>\nThe message the user just sent, reworded for clarity by Meccha's prompt polish. Where the two differ, the user's own words are what they meant.",
        polished.trim()
    )
}

/// Prefix of the notice that shows a rewording under the steer it is about.
pub const POLISHED_NOTICE: &str = "Polished ▸ ";

/// `⎿  Polished · <text>` under the echo: the first lines of what was sent,
/// muted, with the rest behind the transcript viewer.
pub fn polished_rows(polished: &str, width: usize, color: bool) -> Vec<String> {
    const SHOWN: usize = 6;
    let width = width.saturating_sub(5).max(20);
    let text = format!("Polished · {}", polished.trim());
    let mut lines = crate::theme::wrap_plain(&text, width);
    let hidden = lines.len().saturating_sub(SHOWN);
    if hidden > 0 {
        lines.truncate(SHOWN - 1);
        lines.push(format!("… +{} lines (ctrl+o to expand)", hidden + 1));
    }
    let mut rows = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let lead = if index == 0 { format!("  {}  ", crate::theme::glyph::RESULT) } else { "     ".to_string() };
        rows.push(crate::theme::paint_hex(crate::theme::MUTED, &format!("{lead}{line}"), color));
    }
    rows
}

/// The one muted line saying a message went as typed, when it is worth
/// saying (a failure or a cancel; skips stay silent).
pub fn sent_as_typed_note(outcome: &PolishOutcome) -> Option<String> {
    match outcome {
        PolishOutcome::Failed(reason) => Some(format!("Sent as typed · polish failed: {reason}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    #[test]
    fn commands_replies_and_clean_prompts_are_sent_as_typed() {
        assert_eq!(skip_reason("  ", PolishKind::Prompt), Some(Skip::Empty));
        assert_eq!(skip_reason("/polish off", PolishKind::Prompt), Some(Skip::Command));
        assert_eq!(skip_reason("!ls", PolishKind::Prompt), Some(Skip::Command));
        assert_eq!(skip_reason("# always run fmt", PolishKind::Prompt), Some(Skip::Command));
        for reply in ["yes", "ok", "Continue.", "go ahead", "2", "lgtm"] {
            assert_eq!(skip_reason(reply, PolishKind::Prompt), Some(Skip::Reply), "{reply}");
        }
        assert_eq!(skip_reason("Run `cargo test` and report the failures.", PolishKind::Prompt), Some(Skip::Clean));
        assert_eq!(
            skip_reason("Add a --json flag to the status command in src/cli.rs.", PolishKind::Prompt),
            Some(Skip::Clean)
        );
        assert_eq!(skip_reason(&"x".repeat(MAX_POLISH_CHARS + 1), PolishKind::Prompt), Some(Skip::Large));
        for brief in ["hello", "hi there", "guten morgen", "what is rust"] {
            assert_eq!(skip_reason(brief, PolishKind::Prompt), Some(Skip::Clean), "{brief}");
        }
    }

    #[test]
    fn vague_or_messy_messages_are_polished_however_short() {
        for messy in [
            "make it better",
            "try harder",
            "Make it better.",
            "fix the thing in parser its broken when u pass empty str",
            "ok so basically the login page is kinda slow and ugly idk",
            "can you look at the tests theyre failing again",
        ] {
            assert_eq!(skip_reason(messy, PolishKind::Prompt), None, "{messy}");
        }
    }

    #[test]
    fn small_asks_stay_small_and_big_vague_asks_get_structure() {
        let tiny = "fix teh typo in readme its recieve";
        let big = "ok so the whole app needs work, the login is broken and the dashboard is slow and also the tests fail sometimes, plus the docs are out of date and i want dark mode too";
        assert_eq!(task_scale(tiny), Scale::Small);
        assert_eq!(task_scale("make it better"), Scale::Small);
        assert_eq!(task_scale(big), Scale::Large);
        assert!(task_scale("the parser crashes on empty input and the error message is useless, fix both") >= Scale::Small);
        let tiny_rule = scale_rule(tiny);
        assert!(tiny_rule.contains("one or two plain sentences") && tiny_rule.contains("No list"), "{tiny_rule}");
        let big_rule = scale_rule(big);
        assert!(big_rule.contains("compact list"), "{big_rule}");
        // The size allowed grows with the task, not one size for all.
        let medium = "the dashboard loads slowly on first visit. it also flickers when data arrives. can you look";
        assert!(word_budget(tiny) < word_budget(medium), "{} {}", word_budget(tiny), word_budget(medium));
        assert!(word_budget(medium) < word_budget(big), "{} {}", word_budget(medium), word_budget(big));
        let long_brief = big.repeat(4);
        assert!(word_budget(&long_brief) > word_budget(big));
    }

    #[test]
    fn an_inflated_translation_of_a_small_ask_is_rejected() {
        let tiny = "fix teh typo in readme its recieve";
        let spec = "## Goal\nFix the typo.\n## Requirements\n".to_string() + &"- Make sure every word in the README is checked and spelled correctly according to a style guide.\n".repeat(8);
        assert!(accept_reply(tiny, &[], &spec, PolishKind::Prompt).unwrap_err().contains("grew"));
        for empty in ["{}", "[]", "null", "...", "```json\n{}\n```", "{\"rewrite\": \"\"}"] {
            assert!(accept_reply(tiny, &[], empty, PolishKind::Prompt).is_err(), "{empty}");
        }
        let good = accept_reply(tiny, &[], "Fix the misspelling \"recieve\" in the README.", PolishKind::Prompt).unwrap();
        assert_eq!(good.as_deref(), Some("Fix the misspelling \"recieve\" in the README."));
        // A long many-part ask may take a structured, longer translation.
        let big = "ok so the whole app needs work, the login is broken and the dashboard is slow and also the tests fail sometimes, plus the docs are out of date and i want dark mode too";
        let structured = "Improve the app across five areas:\n- Fix the broken login.\n- Reduce dashboard load time.\n- Find and fix the intermittently failing (flaky) tests.\n- Update the out-of-date documentation.\n- Add a dark mode theme.\nOpen question: Which of these comes first?";
        assert!(accept_reply(big, &[], structured, PolishKind::Prompt).unwrap().is_some());
    }

    #[test]
    fn the_request_keeps_the_original_and_its_context() {
        let messages = vec![
            Message::user_text("the cli errors are confusing"),
            Message::assistant_blocks(vec![
                Block::Text { text: "I'll look at the error path.".into() },
                Block::ToolUse { id: "t1".into(), name: "Edit".into(), input: serde_json::json!({"file_path": "src/cli.rs"}) },
            ]),
        ];
        let context = context_from(Path::new("/work/demo"), &messages);
        assert!(context.contains("Project directory: demo"));
        assert!(context.contains("user: the cli errors are confusing"));
        assert!(context.contains("[Edit src/cli.rs]"));
        let request = build_request("m", PolishKind::Prompt, "make it better", &context);
        let body = request.messages[0].text();
        assert!(body.contains("<message>\nmake it better\n</message>"));
        assert!(body.contains("[Edit src/cli.rs]"));
        assert!(request.system.contains("Open question"));
        assert!(request.system.contains("expert in this request's field"));
        assert!(request.tools.is_empty());
        let steer = build_request("m", PolishKind::Steer, "no not like that do the other one", &context);
        assert!(steer.messages[0].text().contains("Keep it a steer"));
    }

    /// A live trial: "make the stats thing better its kinda bad" in a repo
    /// with a 9-line stats.py came back as an 81-line rewrite adding mode,
    /// variance, stdev and doctests. The translation must stay a scoped
    /// sentence, and an inflated one is refused.
    #[test]
    fn a_vague_ask_about_a_small_file_stays_scoped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("stats.py"), "def mean(xs):\n    return sum(xs) / len(xs)\n").unwrap();
        let slop = "make the stats thing better its kinda bad";
        assert_eq!(skip_reason(slop, PolishKind::Prompt), None);
        assert_eq!(task_scale(slop), Scale::Small);
        let context = context_from(dir.path(), &[]);
        assert!(context.contains("1 py") && !context.contains("stats"), "{context}");
        let request = build_request("m", PolishKind::Prompt, slop, &context);
        let body = request.messages[0].text();
        assert!(body.contains("one or two plain sentences") && body.contains("No list"), "{body}");
        assert!(request.system.contains("not new features"));
        let scoped = "Improve stats.py: fix correctness bugs in mean and median (even-length median, empty input) and make the existing functions robust; do not add new functions unless asked.";
        assert_eq!(accept_reply(slop, &[], scoped, PolishKind::Prompt).unwrap().as_deref(), Some(scoped));
        let creep = "Improve stats.py comprehensively:\n".to_string()
            + &[
                "- Fix the even-length median bug.", "- Handle empty input with a clear ValueError.",
                "- Add mode(), variance() and stdev() functions with full docstrings.",
                "- Use math.fsum for numerically stable sums.", "- Accept generators and any iterable, not only lists.",
                "- Add doctests for every function, covering edge cases such as empty, single and even-length inputs.",
                "- Add type hints throughout and a module docstring describing the public API.",
                "- Add a __all__ list and keep the module importable without side effects.",
            ]
            .join("\n");
        assert!(accept_reply(slop, &[], &creep, PolishKind::Prompt).unwrap_err().contains("grew"));
        let headed = "## Task\nImprove stats.py.";
        assert!(accept_reply(slop, &[], headed, PolishKind::Prompt).unwrap_err().contains("headings"));
        // Thinking about the message, or a question back, is no rewording.
        let argues = "Continue counting from 58 through 40? No: the person wants the count to stop at 40, which is already passed.";
        assert!(accept_reply("go on, but only until 40", &[], argues, PolishKind::Prompt).unwrap_err().contains("discusses"));
        assert_eq!(invented_number(argues, "go on, but only until 40", "assistant: 1 to 57").as_deref(), Some("58"));
        assert!(accept_reply("why", &[], "Why did you shorten the list? Is the person asking for the reasons?", PolishKind::Prompt).is_err());
        assert!(accept_reply("why", &[], "Why did you shorten the list to three animals?", PolishKind::Prompt).unwrap().is_some());
        assert!(accept_reply("why", &[], &"because the list was long and ".repeat(6), PolishKind::Prompt).unwrap_err().contains("grew"));
        // An open question does not count against a small ask.
        let asked = "Improve stats.py within its existing functions.\nOpen question: Is \"bad\" about wrong results or about readability?";
        assert!(accept_reply(slop, &[], asked, PolishKind::Prompt).unwrap().is_some());
    }

    /// Live runs: polish turned a person's request for an approach into an
    /// order to build, and the agent spent its turn building instead of
    /// answering. Polish keeps the kind of outcome the person wants, whatever
    /// the wording, and stays inside the size budget (a checklist block was
    /// tried and made a deliberating model slower with no better answers).
    #[test]
    fn polish_keeps_the_wanted_outcome_and_the_size_budget() {
        assert!(SYSTEM.contains("The outcome the person wants to end up with"));
        assert!(SYSTEM.contains("however it is worded") && SYSTEM.contains("never turn one kind of outcome into another"));
        assert!(SYSTEM.contains("an expert knows when a task is simple") && SYSTEM.contains("A simple ask stays short and simple"));
        let slop = "whats the pro way to get a sourdough crust that crackles";
        assert_eq!(task_scale(slop), Scale::Small);
        let request = build_request("m", PolishKind::Prompt, slop, "Project directory: demo\n");
        let body = request.messages[0].text();
        assert!(body.contains("one or two plain sentences") && body.contains("No list"), "{body}");
        assert_eq!(request.max_tokens, (word_budget(slop) as u32 * 4 + 1024).clamp(1024, 4096));
        // A checklist for a small ask is refused; a sentence in the field's
        // terms passes.
        let listy = "Explain the professional method for a crackling sourdough crust:\n- Hydration: a\n- Fermentation: b\n- Scoring: c\n- Steam: d";
        assert!(accept_reply(slop, &[], listy, PolishKind::Prompt).unwrap_err().contains("lines for a small ask"));
        let sentence = "Explain how professional bakers get a thin, crackling sourdough crust (steam, bake temperature, and cooling).";
        assert_eq!(accept_reply(slop, &[], sentence, PolishKind::Prompt).unwrap().as_deref(), Some(sentence));
    }

    /// Proportion: trivial, already-specific asks never reach the model, so
    /// they cannot grow; a messy trivial ask stays one line.
    #[test]
    fn trivial_asks_stay_as_they_are() {
        for clean in ["Rename `x` to `count` in `f.py`.", "What is 2 + 2?", "Rename the variable `x` to `count`."] {
            assert_eq!(skip_reason(clean, PolishKind::Prompt), Some(Skip::Clean), "{clean}");
        }
        let messy = "rename x to count in this one-liner: x = len(open('log.txt').read().split()); print(x)";
        assert_eq!(task_scale(messy), Scale::Small);
        let one = "Rename `x` to `count` in this one-liner: x = len(open('log.txt').read().split()); print(x)";
        let out = accept_reply(messy, &[], one, PolishKind::Prompt).unwrap();
        assert!(out.is_some_and(|o| o.lines().count() == 1));
    }

    #[test]
    fn concrete_details_survive_or_are_listed() {
        let original = "rename `old_name` in src/a.rs to v2, see https://x.io/p and @docs/guide.md, max 500ms";
        let details = concrete_details(original);
        for expected in ["old_name", "src/a.rs", "v2", "https://x.io/p", "@docs/guide.md", "500ms"] {
            assert!(details.iter().any(|d| d == expected), "{expected} in {details:?}");
        }
        // The rewrite dropped the URL and the number: they are appended.
        let reply = "Rename `old_name` in src/a.rs to v2; see @docs/guide.md.";
        let out = accept_reply(original, &[], reply, PolishKind::Prompt).unwrap().unwrap();
        assert!(out.contains("Exact details from the original: `https://x.io/p`, `500ms`"), "{out}");
    }

    #[test]
    fn a_rewrite_may_not_point_at_a_file_nobody_named() {
        let message = "discount codes are broken, a mug shud be 17.99 but i get 17.10";
        let context = "Project directory: shop\nConversation so far: none";
        let guess = "Fix the discount logic in shop/discounts.py so a mug costs 17.99, not 17.10.";
        assert_eq!(invented_file(guess, message, context).as_deref(), Some("shop/discounts.py"));
        assert_eq!(invented_file("Fix the discount codes: a mug should cost 17.99, not 17.10 (e.g. see https://x.io/a.html).", message, context), None);
        // Named by the message (without its extension) or by the conversation.
        assert_eq!(invented_file("Fix the typo in README.md.", "fix teh typo in readme", context), None);
        assert_eq!(invented_file("Speed up src/a.rs.", "make it faster", "assistant: [Read src/a.rs]"), None);
    }

    #[test]
    fn code_blocks_are_held_out_of_the_translation_and_restored() {
        let original = "why does this crash\n```rust\nfn main() { let v: Vec<u8> = vec![]; v[0]; }\n```\nidk";
        let (held, blocks) = hold_code(original);
        assert!(held.contains("[[code 1]]") && !held.contains("fn main"));
        let out = accept_reply(&held, &blocks, "Explain why this code panics:\n[[code 1]]", PolishKind::Prompt).unwrap().unwrap();
        assert!(out.contains("fn main() { let v: Vec<u8> = vec![]; v[0]; }"));
        // A dropped code block or paste is put back after the rewrite, not
        // lost (a live model dropped a paste chip from "make this python
        // function faster", and the whole polish used to fail).
        let out = accept_reply(&held, &blocks, "Explain why the code panics.", PolishKind::Prompt).unwrap().unwrap();
        assert_eq!(out, format!("Explain why the code panics.\n{}", blocks[0]));
        let chip = "summarize [Pasted text #1 +40 lines] pls";
        let out = accept_reply(chip, &[], "Summarize the pasted text.", PolishKind::Prompt).unwrap().unwrap();
        assert_eq!(out, "Summarize the pasted text.\n[Pasted text #1 +40 lines]");
        // A live model shortened the chip and called the paste missing: the
        // chip goes back where it was referred to, and the prompt says a
        // placeholder is content the agent receives.
        let out = accept_reply(chip, &[], "Summarize the text in [Pasted text #1].", PolishKind::Prompt).unwrap().unwrap();
        assert_eq!(out, "Summarize the text in [Pasted text #1 +40 lines].");
        assert!(SYSTEM.contains("A placeholder stands for content the agent receives in full: copy it exactly and never treat that content as missing."));
    }

    #[test]
    fn replies_are_unwrapped_and_unchanged_means_send_as_typed() {
        assert_eq!(accept_reply("fix it pls", &[], "UNCHANGED", PolishKind::Prompt), Ok(None));
        assert_eq!(accept_reply("fix it pls", &[], "<think>hmm</think>\nUnchanged.", PolishKind::Prompt), Ok(None));
        let out = accept_reply("fix it pls", &[], "Here is the rewritten message:\nFix the failing build.", PolishKind::Prompt);
        assert_eq!(out, Ok(Some("Fix the failing build.".to_string())));
        let out = accept_reply("fix it pls", &[], "```\nFix the failing build.\n```", PolishKind::Prompt);
        assert_eq!(out, Ok(Some("Fix the failing build.".to_string())));
        assert!(accept_reply("fix it pls", &[], "  ", PolishKind::Prompt).is_err());
        // The same words back are not a polish.
        assert_eq!(accept_reply("fix it pls", &[], "Fix it pls", PolishKind::Prompt), Ok(None));
    }

    #[test]
    fn settings_read_a_mode_string_or_an_object() {
        assert_eq!(PolishSettings::from_value(None), PolishSettings::default());
        assert_eq!(PolishSettings::default().mode, PolishMode::On);
        assert_eq!(PolishSettings::from_value(Some(&Value::String("off".into()))).mode, PolishMode::Off);
        let object = serde_json::json!({"mode": "preview", "model": "small", "timeoutSecs": 5});
        let parsed = PolishSettings::from_value(Some(&object));
        assert_eq!(parsed.mode, PolishMode::Preview);
        assert_eq!(parsed.model.as_deref(), Some("small"));
        assert_eq!(parsed.timeout, Duration::from_secs(5));
        let inherit = serde_json::json!({"model": "inherit"});
        assert_eq!(PolishSettings::from_value(Some(&inherit)).model, None);
    }

    #[test]
    fn polished_rows_collapse_long_text() {
        let rows = polished_rows("Fix the parser.", 80, false);
        assert_eq!(rows, vec!["  ⎿  Polished · Fix the parser.".to_string()]);
        let long = (1..=12).map(|i| format!("- item {i}")).collect::<Vec<_>>().join("\n");
        let rows = polished_rows(&long, 80, false);
        assert_eq!(rows.len(), 6);
        assert!(rows.last().unwrap().contains("(ctrl+o to expand)"));
    }

    fn client(url: &str) -> ProviderClient {
        client_speaking(crate::config::Protocol::Anthropic, url)
    }

    fn client_speaking(protocol: crate::config::Protocol, url: &str) -> ProviderClient {
        let config = crate::config::ProviderConfig {
            protocol,
            base_url: url.to_string(),
            model: "test".to_string(),
            auth: Some("none".to_string()),
            ..Default::default()
        };
        let mut client = ProviderClient::new(config).unwrap();
        client.retry.base_delay = Duration::from_millis(5);
        client.retry.max_delay = Duration::from_millis(20);
        client
    }

    #[tokio::test]
    async fn a_mock_model_polishes_and_the_request_carries_the_message() {
        let server = MockServer::start(vec![Reply::Text("Fix the off-by-one error in `paginate()` in src/page.rs.".into())]).await;
        let outcome = polish_with(
            &client(&server.url),
            "test",
            PolishKind::Prompt,
            "the paginate() thing in src/page.rs is off by one fix pls",
            "Project directory: demo\n",
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(outcome.polished(), Some("Fix the off-by-one error in `paginate()` in src/page.rs."));
        let bodies = server.bodies.lock().unwrap();
        let sent = bodies[0].to_string();
        assert!(sent.contains("the paginate() thing in src/page.rs is off by one fix pls"));
        assert!(bodies[0].get("tools").map(|t| t.as_array().map(|a| a.is_empty()).unwrap_or(true)).unwrap_or(true));
    }

    #[tokio::test]
    async fn a_rewrite_is_a_side_call_without_reasoning() {
        use crate::mock_server::OpenAiReply;
        let server = MockServer::start(vec![Reply::OpenAi(OpenAiReply::text("Fix the failing build."))]).await;
        let client = client_speaking(crate::config::Protocol::Openai, &server.url);
        let outcome = polish_with(&client, "qwen3-32b", PolishKind::Prompt, "fix the build pls", "", Duration::from_secs(5)).await;
        assert_eq!(outcome.polished(), Some("Fix the failing build."));
        let body = server.bodies.lock().unwrap()[0].clone();
        assert_eq!(body["chat_template_kwargs"], serde_json::json!({"enable_thinking": false}), "{body}");
        assert_eq!(client.models.call_totals().side, 1);
    }

    #[tokio::test]
    async fn errors_and_timeouts_send_the_original() {
        let server = MockServer::start(vec![Reply::Status { code: 401, headers: vec![], body: "{\"error\":{\"message\":\"bad key\"}}".into() }]).await;
        let outcome = polish_with(&client(&server.url), "test", PolishKind::Prompt, "make it better", "", Duration::from_secs(5)).await;
        assert!(matches!(outcome, PolishOutcome::Refused(_)), "{outcome:?}");
        assert_eq!(sent_as_typed_note(&outcome), None, "the request's own call says it");
        // A server that never answers: the timeout wins.
        let silent = MockServer::start(vec![Reply::Hangup]).await;
        let outcome = polish_with(&client(&silent.url), "test", PolishKind::Prompt, "make it better", "", Duration::from_millis(300)).await;
        assert!(matches!(&outcome, PolishOutcome::Failed(why) if why.starts_with("no answer in ")), "{outcome:?}");
    }

    #[tokio::test]
    async fn the_mode_and_skip_rules_gate_the_model_call() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("Make the CLI's error messages clearer.".into())]).await;
        let mut runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 100_000, 10).with_cwd(dir.path().to_path_buf(), Vec::new());
        runtime.app_config.polish = Some(Value::String("off".into()));
        let off = polish_message(&runtime, "test", PolishKind::Prompt, "make it better", &[]).await;
        assert_eq!(off, PolishOutcome::Skipped(Skip::Off));
        runtime.app_config.polish = Some(Value::String("on".into()));
        let clean = polish_message(&runtime, "test", PolishKind::Prompt, "Run the tests.", &[]).await;
        assert_eq!(clean, PolishOutcome::Skipped(Skip::Clean));
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        let done = polish_message(&runtime, "test", PolishKind::Prompt, "make it better", &[]).await;
        assert_eq!(done.polished(), Some("Make the CLI's error messages clearer."));
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
