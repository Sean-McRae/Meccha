//! The agent panel: one row per subagent under the live composer.
//!
//! ```text
//!   ● main
//!   ● ext/uri    Reading php_uri.c                         1m 03s · ↓ 12k tokens
//!   ◯ ext/phar   queued #3
//!   +42 queued · 17 done
//! ```
//!
//! This module holds the pure layout (names, activity phrases, budgeting,
//! ordering), the navigation state shared between the renderer (which
//! publishes the rows it drew) and the raw-input thread (which moves the
//! selection, maps mouse clicks, and opens the full-screen viewer), and the
//! data source the viewer reads live subagent sessions from.

use crate::provider::Message;
use crate::theme::{self, glyph};
use crate::tools::{AppState, SubagentRecord};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// ── Model ───────────────────────────────────────────────────────────────────

/// Where an agent is in its life.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Running,
    /// Waiting for a slot; 1-based queue position.
    Queued(usize),
    /// Lent its slot to its children.
    Waiting,
    /// Finished (shown briefly with ✓/✗, then collapses).
    Done { ok: bool },
    /// Waits on the human: the item's headline (`Q3 Store: … · default
    /// SQLite in 3m`, `Held: git push …`, `Permission: Bash(cargo bench)`).
    NeedsYou(String),
    /// Finished with changes to look at (`Ready for review · /diff mission`).
    Review(String),
    /// Paused by the human (`Paused by you · /resume all`).
    Paused(String),
    /// A parked mission (`Asleep · wakes when job bg_3 ends`).
    Asleep(String),
}

impl Phase {
    /// Relevance when the panel cannot show everyone: lower shows first.
    /// Sorted by who must act: needs you, ready for review, working,
    /// paused, asleep, done.
    fn rank(&self) -> u8 {
        match self {
            Phase::NeedsYou(_) => 0,
            Phase::Review(_) => 1,
            Phase::Running => 2,
            Phase::Waiting => 3,
            Phase::Paused(_) => 4,
            Phase::Asleep(_) => 5,
            Phase::Done { .. } => 6,
            Phase::Queued(_) => 7,
        }
    }
}

/// One agent as the panel sees it.
#[derive(Clone, Debug)]
pub struct AgentRow {
    pub id: String,
    pub parent_id: String,
    pub agent_type: String,
    pub description: String,
    pub phase: Phase,
    /// Plain-words activity: `Reading php_uri.c`.
    pub activity: String,
    pub elapsed_secs: u64,
    pub tokens: usize,
    /// Finished blocks the user has not seen (the name is bold).
    pub unread: bool,
}

/// What a panel row opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Main,
    Agent(String),
}

/// A laid-out panel: styled rows and the target of each (None for the
/// summary row).
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub rows: Vec<String>,
    pub targets: Vec<Option<Target>>,
    /// Every selectable target, including agents hidden behind the summary
    /// row: the keyboard can select one and bring it on screen.
    pub all: Vec<Target>,
}

// ── Names and activity ──────────────────────────────────────────────────────

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "for", "of", "to", "in", "on", "and", "or", "with", "from", "into", "at", "by", "all", "any",
    "its", "their", "this", "that", "is", "are", "be", "as", "about",
];

/// Widest short name.
const NAME_MAX: usize = 14;

fn words(description: &str) -> Vec<String> {
    description
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !(c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '#')))
                .trim_end_matches('.')
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// Short, distinct names for a set of agents: the words of each description
/// that set it apart from its siblings (`Audit ext/uri for memory bugs` and
/// `Audit ext/phar for memory bugs` become `ext/uri` and `ext/phar`), up to
/// two words and [`NAME_MAX`] columns. Falls back to the agent type.
pub fn short_names(agents: &[(&str, &str)]) -> Vec<String> {
    let all: Vec<Vec<String>> = agents.iter().map(|(_, d)| words(d)).collect();
    let n = agents.len();
    let common = |word: &str| -> bool {
        if n < 2 {
            return false;
        }
        let count = all.iter().filter(|ws| ws.iter().any(|w| w == word)).count();
        if n == 2 { count == 2 } else { count * 2 > n }
    };
    let mut names: Vec<String> = Vec::with_capacity(n);
    for (index, (agent_type, _)) in agents.iter().enumerate() {
        let meaningful: Vec<&String> = all[index].iter().filter(|w| !STOPWORDS.contains(&w.as_str())).collect();
        let distinct: Vec<&String> = meaningful.iter().copied().filter(|w| !common(w)).collect();
        let pick = if distinct.is_empty() { &meaningful } else { &distinct };
        let mut name = String::new();
        for word in pick.iter().take(2) {
            if name.is_empty() {
                name.push_str(word);
            } else if theme::str_width(&name) < 8 && theme::str_width(&name) + 1 + theme::str_width(word) <= NAME_MAX {
                name.push('-');
                name.push_str(word);
            } else {
                break;
            }
        }
        if name.is_empty() {
            name = agent_type.to_lowercase();
        }
        if theme::str_width(&name) > NAME_MAX {
            name = theme::truncate_visible(&name, NAME_MAX);
        }
        names.push(name);
    }
    // Keep names distinct: `audit`, `audit-2`, …
    for i in 1..names.len() {
        if names[..i].contains(&names[i]) {
            let base = names[i].clone();
            let mut k = 2;
            loop {
                let candidate = format!("{}-{k}", theme::truncate_visible(&base, NAME_MAX - 2));
                if !names.contains(&candidate) {
                    names[i] = candidate;
                    break;
                }
                k += 1;
            }
        }
    }
    names
}

/// Names already given to agents, by id and description: an agent keeps
/// its name for its whole life, even as siblings finish and leave the panel
/// (with one agent left, the words it shared with them would otherwise
/// become its name: `ui/interactive` turning into `map`).
static GIVEN_NAMES: Mutex<Vec<((String, String), String)>> = Mutex::new(Vec::new());

/// [`short_names`] for every agent in the panel, reusing each agent's
/// earlier name and picking new ones only for agents seen for the first time.
fn stable_names(agents: &[AgentRow]) -> Vec<String> {
    let fresh = short_names(&agents.iter().map(|a| (a.agent_type.as_str(), a.description.as_str())).collect::<Vec<_>>());
    let mut given = GIVEN_NAMES.lock().unwrap();
    let key = |a: &AgentRow| (a.id.clone(), a.description.clone());
    let mut names: Vec<String> = agents
        .iter()
        .map(|a| given.iter().find(|(k, _)| *k == key(a)).map(|(_, n)| n.clone()).unwrap_or_default())
        .collect();
    for (index, agent) in agents.iter().enumerate() {
        if !names[index].is_empty() {
            continue;
        }
        let mut name = fresh[index].clone();
        let mut k = 2;
        while names.contains(&name) {
            name = format!("{}-{k}", theme::truncate_visible(&fresh[index], NAME_MAX - 2));
            k += 1;
        }
        given.push((key(agent), name.clone()));
        names[index] = name;
    }
    // A long session must not grow this without bound.
    if given.len() > 4096 {
        let drop = given.len() - 2048;
        given.drain(..drop);
    }
    names
}

fn file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(trimmed)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a call of this tool does, without its target: `Reading`,
/// `Running a command`.
pub fn activity_verb(tool: &str) -> String {
    match tool {
        "Bash" => "Running a command".to_string(),
        "WebSearch" => "Searching the web".to_string(),
        "Glob" => "Finding files".to_string(),
        other => activity_phrase(other, ""),
    }
}

/// What a tool call is doing, in plain words: `Reading php_uri.c`,
/// `Searching PHAR_GET_32`, `Running cargo test`. `target` is the activity
/// target the agent loop reports (`render::activity_target`).
pub fn activity_phrase(tool: &str, target: &str) -> String {
    let target = one_line(target);
    // Search targets read `pattern in path, glob`: the pattern is enough.
    let pattern = || {
        let t = target.split(" in ").next().unwrap_or(&target).trim_matches('"').to_string();
        t
    };
    let with = |verb: &str, object: String| if object.is_empty() { verb.to_string() } else { format!("{verb} {object}") };
    match tool {
        "Read" => with("Reading", file_name(&target).to_string()),
        "Edit" | "MultiEdit" | "NotebookEdit" => with("Editing", file_name(&target).to_string()),
        "Write" => with("Writing", file_name(&target).to_string()),
        "Grep" => with("Searching", pattern()),
        "Glob" => with("Finding", pattern()),
        // A command's own description (`Run the test suite`) reads as is.
        "Bash" if is_description(&target) => target,
        "Bash" => with("Running", target),
        "WebFetch" => {
            let host = target.split("://").nth(1).unwrap_or(&target).split('/').next().unwrap_or("").to_string();
            with("Fetching", host)
        }
        "WebSearch" => with("Searching the web for", target),
        "Browser" if target.is_empty() => "Using the browser".to_string(),
        // `Click "Save"` says it already.
        "Browser" => target,
        "Agent" | "Task" => with("Delegating", target),
        "AgentWait" => with("Waiting for", target),
        crate::tools::tell::TOOL => with("Writing to", target),
        "TodoWrite" => "Planning".to_string(),
        "MemorySearch" => with("Recalling", target),
        "History" => "Reading the session history".to_string(),
        "CodeMap" => "Mapping the code".to_string(),
        "Memory" => "Updating memory".to_string(),
        "FieldNotes" => with("Field notes", target),
        "Compare" => with("Comparing", target),
        "Watch" => with("Watching", target),
        crate::first_look::TOOL => with("Looking up", target),
        "Generate" => with("Generating", target),
        "Paint" => with("Painting", target),
        "Mark" => with("Marking", target),
        "Record" if target == "end" => "Finishing the film".to_string(),
        "Record" => with("Recording", target),
        crate::swarm::MEASURING => crate::swarm::MEASURING.to_string(),
        "Skill" => with("Using skill", target),
        "Talk" if target.starts_with("wait") => "Waiting for a mention on Talk".to_string(),
        "Talk" => with("Talk", target),
        other => {
            let name = match other.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
                Some((server, tool)) => format!("{server} {tool}"),
                None => other.to_string(),
            };
            format!("Using {name}")
        }
    }
}

/// A command's description (`Run the test suite`) rather than a command
/// line: a capitalized first word made of letters, which commands rarely
/// start with.
fn is_description(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    let mut chars = first.chars();
    chars.next().map(|c| c.is_ascii_uppercase()).unwrap_or(false) && chars.all(|c| c.is_ascii_lowercase())
}

// ── Layout ──────────────────────────────────────────────────────────────────

fn short_elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// Tree order: top-level agents (and their subtrees) by relevance, then
/// start order; children under their parent the same way. Returns
/// (index, depth) pairs.
fn tree_order(agents: &[AgentRow]) -> Vec<(usize, usize)> {
    let known = |id: &str| agents.iter().any(|a| a.id == id);
    // Best (lowest) rank anywhere in each agent's subtree.
    fn subtree_rank(agents: &[AgentRow], index: usize, depth: usize) -> u8 {
        let mut best = agents[index].phase.rank();
        if depth > 16 {
            return best;
        }
        for (i, a) in agents.iter().enumerate() {
            if a.parent_id == agents[index].id && i != index {
                best = best.min(subtree_rank(agents, i, depth + 1));
            }
        }
        best
    }
    fn visit(agents: &[AgentRow], parent: Option<&str>, roots: &[usize], depth: usize, out: &mut Vec<(usize, usize)>) {
        let mut children: Vec<usize> = match parent {
            None => roots.to_vec(),
            Some(id) => (0..agents.len()).filter(|i| agents[*i].parent_id == id && agents[*i].id != id).collect(),
        };
        children.sort_by_key(|i| (subtree_rank(agents, *i, 0), *i));
        for i in children {
            if out.iter().any(|(seen, _)| *seen == i) || depth > 16 {
                continue;
            }
            out.push((i, depth));
            visit(agents, Some(&agents[i].id), roots, depth + 1, out);
        }
    }
    let roots: Vec<usize> = (0..agents.len()).filter(|i| !known(&agents[*i].parent_id)).collect();
    let mut out = Vec::with_capacity(agents.len());
    visit(agents, None, &roots, 0, &mut out);
    out
}

/// Children of `id` that have not finished.
fn open_children(agents: &[AgentRow], id: &str) -> usize {
    agents.iter().filter(|a| a.parent_id == id && !matches!(a.phase, Phase::Done { .. })).count()
}

/// Lay out the panel: a `● main` row, then agents, fitted into `budget`
/// rows (at least 2) and `width` columns. When agents do not fit, the most
/// relevant are shown (running, waiting, just finished, queued) and a
/// summary row counts the rest, plus `finished` agents already collapsed.
/// `selected` is highlighted when
/// `focused`.
pub fn layout(
    agents: &[AgentRow],
    finished: usize,
    budget: usize,
    width: usize,
    selected: Option<&Target>,
    focused: bool,
    color: bool,
) -> Layout {
    layout_with_peek(agents, finished, budget, width, selected, focused, color, None)
}

/// [`layout`] with a peek open under one row (`space` in the panel): its
/// rows count against `budget`, never below one agent row.
#[allow(clippy::too_many_arguments)]
pub fn layout_with_peek(
    agents: &[AgentRow],
    finished: usize,
    budget: usize,
    width: usize,
    selected: Option<&Target>,
    focused: bool,
    color: bool,
    peek: Option<(&Target, &[String])>,
) -> Layout {
    let mut out = Layout::default();
    // `main` waiting on the human is drawn on the `● main` row.
    let main_note = agents.iter().find(|a| a.id == crate::attention::MAIN).map(|a| a.phase.clone());
    let agents: Vec<AgentRow> = agents.iter().filter(|a| a.id != crate::attention::MAIN).cloned().collect();
    let agents = agents.as_slice();
    if agents.is_empty() {
        return out;
    }
    let order = tree_order(agents);
    out.all.push(Target::Main);
    out.all.extend(order.iter().map(|(i, _)| Target::Agent(agents[*i].id.clone())));
    let peek_len = peek.map(|(_, rows)| rows.len()).unwrap_or(0);
    let budget = budget.max(2);
    let peek_len = peek_len.min(budget.saturating_sub(2));
    let budget = budget - peek_len;
    // Rows for agents: everything but `main`; one more goes to the summary
    // when not everyone fits.
    let room = budget - 1;
    let (shown, hidden): (Vec<(usize, usize)>, Vec<(usize, usize)>) = if order.len() <= room {
        (order, Vec::new())
    } else {
        let keep = room.saturating_sub(1);
        // Pick the most relevant agents, then show them in tree order so a
        // child never appears without the rows above it making sense.
        let mut by_rank: Vec<usize> = (0..order.len()).collect();
        by_rank.sort_by_key(|pos| (agents[order[*pos].0].phase.rank(), *pos));
        // Always keep the selected agent on screen.
        if let Some(Target::Agent(id)) = selected {
            if let Some(pos) = order.iter().position(|(i, _)| &agents[*i].id == id) {
                by_rank.retain(|p| *p != pos);
                by_rank.insert(0, pos);
            }
        }
        let mut chosen: Vec<usize> = by_rank.into_iter().take(keep).collect();
        chosen.sort();
        let shown: Vec<(usize, usize)> = chosen.iter().map(|p| order[*p]).collect();
        let hidden: Vec<(usize, usize)> =
            order.iter().enumerate().filter(|(p, _)| !chosen.contains(p)).map(|(_, o)| *o).collect();
        (shown, hidden)
    };
    let all_names = stable_names(agents);
    // An agent with a Talk identity goes by it (`@w-T3`).
    let names: Vec<String> = shown
        .iter()
        .map(|(i, _)| crate::talk::binding(&agents[*i].id).map(|b| format!("@{}", b.name)).unwrap_or_else(|| all_names[*i].clone()))
        .collect();
    let max_depth = shown.iter().map(|(_, d)| *d).max().unwrap_or(0);
    let name_w = names
        .iter()
        .zip(&shown)
        .map(|(n, (_, d))| theme::str_width(n) + 2 * d)
        .max()
        .unwrap_or(4)
        .max(4)
        .min(NAME_MAX + 2 * max_depth.min(3))
        .min(width / 3);
    let is_sel = |t: &Target| focused && selected == Some(t);
    let lead = |sel: bool| {
        if sel {
            format!("{} ", theme::paint_hex(theme::BRAND_BRIGHT, glyph::POINTER, color))
        } else {
            "  ".to_string()
        }
    };
    let label = |text: &str, sel: bool, hex: &str| {
        if sel {
            theme::paint_bold(theme::BRAND_BRIGHT, text, color)
        } else {
            theme::paint_hex(hex, text, color)
        }
    };
    // main
    let main_sel = is_sel(&Target::Main);
    let main_row = match &main_note {
        Some(Phase::NeedsYou(text)) => {
            let room = width.saturating_sub(4 + name_w.max(4) + 2);
            format!(
                "{}{} {}{}  {}",
                lead(main_sel),
                theme::paint_hex(theme::LAVENDER, "?", color),
                label("main", main_sel, theme::TEXT),
                " ".repeat(name_w.max(4).saturating_sub(4)),
                theme::paint_hex(theme::LAVENDER, &theme::truncate_visible(text, room), color)
            )
        }
        _ => format!("{}{} {}", lead(main_sel), theme::paint_hex(theme::BRAND, glyph::BULLET, color), label("main", main_sel, theme::TEXT)),
    };
    out.rows.push(theme::truncate_visible(&main_row, width));
    out.targets.push(Some(Target::Main));
    let push_peek = |out: &mut Layout, target: &Target| {
        if let Some((at, rows)) = peek {
            if at == target {
                for row in rows.iter().take(peek_len) {
                    out.rows.push(theme::truncate_visible(row, width));
                    out.targets.push(None);
                }
            }
        }
    };
    push_peek(&mut out, &Target::Main);
    for ((index, depth), name) in shown.iter().zip(&names) {
        let agent = &agents[*index];
        let target = Target::Agent(agent.id.clone());
        let sel = is_sel(&target);
        let (mark, mark_hex) = match &agent.phase {
            Phase::Running => (glyph::BULLET, theme::BRAND),
            Phase::Queued(_) => (glyph::AGENT_IDLE, theme::SUBTLE),
            Phase::Waiting => (glyph::AGENT_IDLE, theme::MUTED),
            Phase::Done { ok: true } => (glyph::CHECK, theme::SUCCESS),
            Phase::Done { ok: false } => (glyph::CROSS, theme::ERROR),
            Phase::NeedsYou(_) => ("?", theme::LAVENDER),
            Phase::Review(_) => (glyph::CHECK, theme::SUCCESS),
            Phase::Paused(_) => ("⏸", theme::MUTED),
            Phase::Asleep(_) => (glyph::AGENT_IDLE, theme::MUTED),
        };
        let indent = " ".repeat(2 * depth.min(&3));
        let name_cell = format!("{indent}{name}");
        let name_cell = theme::truncate_visible(&name_cell, name_w);
        let pad = name_w.saturating_sub(theme::str_width(&name_cell));
        let (activity, activity_hex) = match &agent.phase {
            Phase::Queued(position) => (format!("queued #{position}"), theme::MUTED),
            Phase::Waiting => {
                let n = open_children(agents, &agent.id);
                let text = match n {
                    0 => "waiting".to_string(),
                    1 => "waiting on 1 agent".to_string(),
                    n => format!("waiting on {n} agents"),
                };
                (text, theme::MUTED)
            }
            Phase::Done { ok } => {
                let label = if *ok {
                    "Done"
                } else if agent.activity == "Stopped" {
                    "Stopped"
                } else {
                    "Failed"
                };
                (label.to_string(), theme::MUTED)
            }
            Phase::Running => (
                if agent.activity.is_empty() { "Waiting for model".to_string() } else { agent.activity.clone() },
                theme::MUTED,
            ),
            Phase::NeedsYou(text) => (text.clone(), theme::LAVENDER),
            Phase::Review(text) => (text.clone(), theme::MUTED),
            Phase::Paused(text) | Phase::Asleep(text) => (text.clone(), theme::MUTED),
        };
        let name_hex = if matches!(agent.phase, Phase::Queued(_)) { theme::MUTED } else { theme::TEXT };
        let label = |text: &str, sel: bool, hex: &str| {
            if agent.unread && !sel {
                theme::paint_bold(hex, text, color)
            } else {
                label(text, sel, hex)
            }
        };
        let left_plain_w = 2 + 2 + theme::str_width(&name_cell) + pad + 2;
        // Right column: elapsed and tokens; tokens drop first when narrow.
        let mut right = String::new();
        if !matches!(agent.phase, Phase::Queued(_) | Phase::Review(_)) {
            let elapsed = short_elapsed(agent.elapsed_secs);
            let full = if agent.tokens > 0 {
                format!("{elapsed} · ↓ {} tokens", theme::format_tokens(agent.tokens))
            } else {
                elapsed.clone()
            };
            let min_activity = 16;
            if left_plain_w + min_activity + 2 + theme::str_width(&full) <= width {
                right = full;
            } else if left_plain_w + min_activity + 2 + theme::str_width(&elapsed) <= width {
                right = elapsed;
            }
        }
        let right_w = theme::str_width(&right);
        let activity_room = width.saturating_sub(left_plain_w + if right_w > 0 { right_w + 2 } else { 0 });
        let activity = if activity_room == 0 {
            String::new()
        } else {
            theme::truncate_visible(&activity, activity_room)
        };
        let gap = width.saturating_sub(left_plain_w + theme::str_width(&activity) + right_w);
        let mut row = format!(
            "{}{} {}{}  {}",
            lead(sel),
            theme::paint_hex(mark_hex, mark, color),
            label(&name_cell, sel, name_hex),
            " ".repeat(pad),
            theme::paint_hex(activity_hex, &activity, color),
        );
        if right_w > 0 {
            row.push_str(&" ".repeat(gap.max(2)));
            row.push_str(&theme::paint_hex(theme::MUTED, &right, color));
        }
        out.rows.push(theme::truncate_visible(&row, width));
        out.targets.push(Some(target.clone()));
        push_peek(&mut out, &target);
    }
    if !hidden.is_empty() {
        let count = |f: &dyn Fn(&Phase) -> bool| hidden.iter().filter(|(i, _)| f(&agents[*i].phase)).count();
        let running = count(&|p| matches!(p, Phase::Running));
        let waiting = count(&|p| matches!(p, Phase::Waiting));
        let queued = count(&|p| matches!(p, Phase::Queued(_)));
        let done = finished + count(&|p| matches!(p, Phase::Done { .. }));
        let needs = count(&|p| matches!(p, Phase::NeedsYou(_)));
        let asleep = count(&|p| matches!(p, Phase::Asleep(_) | Phase::Paused(_)));
        let mut parts: Vec<String> = Vec::new();
        if needs > 0 {
            parts.push(format!("{needs} need{} you", if needs == 1 { "s" } else { "" }));
        }
        if asleep > 0 {
            parts.push(format!("{asleep} asleep"));
        }
        if running > 0 {
            parts.push(format!("{running} running"));
        }
        if waiting > 0 {
            parts.push(format!("{waiting} waiting"));
        }
        if queued > 0 {
            parts.push(format!("{queued} queued"));
        }
        if done > 0 {
            parts.push(format!("{done} done"));
        }
        if let Some(first) = parts.first_mut() {
            first.insert(0, '+');
        }
        let text = theme::truncate_visible(&format!("  {}", parts.join(" · ")), width);
        out.rows.push(theme::paint_hex(theme::MUTED, &text, color));
        out.targets.push(None);
    }
    // Talk identities between runs that a mention would wake, and those
    // whose messages went undelivered.
    if out.rows.len() < budget {
        if let Some(line) = talk_presence(&names) {
            out.rows.push(theme::paint_hex(theme::MUTED, &theme::truncate_visible(&format!("  {line}"), width), color));
            out.targets.push(None);
        }
    }
    out
}

/// `◐ @w-T2 parked · ✗ @w-T4 unreachable`, for identities not on screen.
fn talk_presence(shown: &[String]) -> Option<String> {
    let me = crate::talk::binding(crate::mission::MAIN)?;
    if !me.store.exists() {
        return None;
    }
    let parts: Vec<String> = me.store.read(|f| {
        f.identities
            .values()
            .filter(|i| i.kind == crate::talk::Kind::Agent && i.name != me.name && !shown.iter().any(|n| n.trim_start_matches('@') == i.name))
            .filter_map(|i| match f.presence(&i.name) {
                p @ (crate::talk::Presence::Parked | crate::talk::Presence::Unreachable) => Some(format!("{} @{} {}", p.glyph(), i.name, if p == crate::talk::Presence::Parked { "parked" } else { "unreachable" })),
                _ => None,
            })
            .take(4)
            .collect()
    });
    (!parts.is_empty()).then(|| parts.join(" · "))
}

// ── Navigation state (renderer ⇄ input thread) ──────────────────────────────

#[derive(Default)]
struct Nav {
    /// Focus is in the panel (not the composer).
    focused: bool,
    selected: Option<Target>,
    /// Every selectable target in display order, including agents hidden
    /// behind the summary row.
    targets: Vec<Target>,
    /// (index in the rows below the prompt, target) of the drawn panel rows.
    lines: Vec<(usize, Target)>,
    /// A click waiting for the cursor position report: screen row (1-based).
    pending_click: Option<usize>,
    /// Where the region stood when the cursor report was requested: see
    /// `crate::bottom::request_cursor_report`.
    click_geometry: Option<(usize, Vec<Option<usize>>)>,
    /// The row whose peek is open (`space`).
    peek: Option<Target>,
    /// `ctrl+x` pressed once on this agent, and when.
    stop_armed: Option<(String, std::time::Instant)>,
}

static NAV: Mutex<Option<Nav>> = Mutex::new(None);
/// Mouse reporting is on (the panel has focus).
static MOUSE_ON: AtomicBool = AtomicBool::new(false);

fn with_nav<R>(f: impl FnOnce(&mut Nav) -> R) -> R {
    let mut guard = NAV.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(Nav::default))
}

/// The renderer drew these panel rows (`lines` indexes into the live
/// region's rows). An empty list means no panel is shown: focus returns to
/// the composer.
pub fn publish(lines: Vec<(usize, Target)>) {
    publish_with(lines, Vec::new());
}

/// [`publish`] with the full list of selectable targets (`Layout::all`), so
/// arrow keys can reach an agent the panel had hidden behind its summary
/// row; the layout then brings the selected agent on screen.
pub fn publish_with(lines: Vec<(usize, Target)>, all: Vec<Target>) {
    let unfocus = with_nav(|nav| {
        nav.targets = if all.is_empty() { lines.iter().map(|(_, t)| t.clone()).collect() } else { all };
        nav.lines = lines;
        // Only `main` left: nothing to browse.
        if nav.targets.len() <= 1 {
            let was = nav.focused;
            nav.focused = false;
            nav.selected = None;
            return was;
        }
        if let Some(sel) = nav.selected.clone() {
            if !nav.targets.contains(&sel) {
                // The selected agent collapsed: keep the cursor nearby.
                nav.selected = nav.targets.get(1).cloned();
            }
        }
        false
    });
    if unfocus {
        set_mouse(false);
    }
}

/// Focus and selection, for drawing.
pub fn focus_state() -> (bool, Option<Target>) {
    with_nav(|nav| (nav.focused, nav.selected.clone()))
}

/// True when the panel lists agents (↓ from the composer can enter it).
pub fn has_agents() -> bool {
    with_nav(|nav| nav.targets.len() > 1)
}

pub fn focused() -> bool {
    with_nav(|nav| nav.focused)
}

/// Move focus into the panel, on the first agent.
pub fn focus() -> bool {
    let ok = with_nav(|nav| {
        if nav.targets.len() <= 1 {
            return false;
        }
        nav.focused = true;
        nav.selected = nav.targets.get(1).cloned();
        true
    });
    if ok {
        set_mouse(true);
    }
    ok
}

/// Return focus to the composer.
pub fn unfocus() {
    with_nav(|nav| {
        nav.focused = false;
        nav.peek = None;
        nav.stop_armed = None;
    });
    set_mouse(false);
}

/// `space`: open the selected row's peek, or close it.
pub fn toggle_peek() {
    with_nav(|nav| {
        nav.peek = match (&nav.peek, &nav.selected) {
            (Some(open), Some(sel)) if open == sel => None,
            (_, sel) => sel.clone(),
        };
    });
}

pub fn close_peek() {
    with_nav(|nav| nav.peek = None);
}

/// The open peek, while the panel has focus.
pub fn peek_target() -> Option<Target> {
    with_nav(|nav| if nav.focused { nav.peek.clone() } else { None })
}

/// `ctrl+x` on the selected agent: the first press arms (`Press ctrl+x
/// again to stop perf`), a second within 1.5 s stops it. Returns the agent
/// stopped, if any.
pub fn stop_key() -> Option<String> {
    let Some(Target::Agent(id)) = selected() else { return None };
    let stop = with_nav(|nav| match &nav.stop_armed {
        Some((armed, at)) if *armed == id && at.elapsed() < crate::composer::ARMED_FOR => {
            nav.stop_armed = None;
            true
        }
        _ => {
            nav.stop_armed = Some((id.clone(), std::time::Instant::now()));
            false
        }
    });
    if stop {
        crate::agent_control::stop(&id);
        return Some(id);
    }
    None
}

/// The name `ctrl+x` is armed to stop, while armed.
pub fn stop_armed() -> Option<String> {
    with_nav(|nav| match &nav.stop_armed {
        Some((id, at)) if at.elapsed() < crate::composer::ARMED_FOR => Some(id.clone()),
        _ => None,
    })
}

/// Move the selection by `delta` rows. Moving up past `main` returns focus
/// to the composer (returns false).
pub fn step(delta: isize) -> bool {
    let stay = with_nav(|nav| {
        let len = nav.targets.len();
        if len == 0 {
            nav.focused = false;
            return false;
        }
        let current = nav.selected.as_ref().and_then(|s| nav.targets.iter().position(|t| t == s)).unwrap_or(0);
        let next = current as isize + delta;
        if next < 0 {
            nav.focused = false;
            return false;
        }
        let next = (next as usize).min(len - 1);
        nav.selected = nav.targets.get(next).cloned();
        true
    });
    if !stay {
        set_mouse(false);
    }
    stay
}

pub fn selected() -> Option<Target> {
    with_nav(|nav| nav.selected.clone())
}

// ── Mouse ───────────────────────────────────────────────────────────────────

/// SGR mouse reporting is on only while the panel has focus: in an inline
/// UI, reporting steals the terminal's own wheel scrolling and text
/// selection, which matter more the rest of the time.
pub fn set_mouse(on: bool) {
    use std::io::IsTerminal;
    if MOUSE_ON.swap(on, Ordering::SeqCst) == on || !std::io::stdout().is_terminal() {
        return;
    }
    let seq: &[u8] = if on { b"\x1b[?1000h\x1b[?1006h" } else { b"\x1b[?1006l\x1b[?1000l" };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq);
    let _ = out.flush();
}

/// Sequence that turns mouse reporting off, when it is on (for
/// `restore_terminal`).
pub fn mouse_off_sequence() -> &'static str {
    if MOUSE_ON.swap(false, Ordering::SeqCst) {
        "\x1b[?1006l\x1b[?1000l"
    } else {
        ""
    }
}

/// A left click at screen row `row` (1-based). The live region's position on
/// screen is not known, so ask the terminal where the cursor is and finish
/// in [`cursor_report`].
pub fn click(row: usize) {
    let geometry = crate::input::request_cursor_report();
    with_nav(|nav| {
        nav.pending_click = geometry.as_ref().map(|_| row);
        nav.click_geometry = geometry;
    });
}

/// The terminal reported the cursor at `row`: resolve a pending click to
/// the panel row under it and select it. Returns the target to open.
pub fn cursor_report(row: usize) -> Option<Target> {
    with_nav(|nav| {
        let click = nav.pending_click.take()?;
        let (cursor, lines) = nav.click_geometry.take()?;
        let top = row.checked_sub(cursor)?;
        let line = (*lines.get(click.checked_sub(top)?)?)?;
        let target = nav.lines.iter().find(|(l, _)| *l == line).map(|(_, t)| t.clone())?;
        nav.selected = Some(target.clone());
        Some(target)
    })
}

// ── Agents for session views ────────────────────────────────────────────────

/// The panel's agents as the live turn last saw them, and how many finished
/// and collapsed. `None` when no turn is drawing a panel.
static AGENTS: Mutex<Option<(Vec<AgentRow>, usize)>> = Mutex::new(None);

/// The renderer's current agent rows (`None` when the turn ended), so the
/// session viewer can show the same panel under its own composer.
pub fn publish_agents(rows: Option<(Vec<AgentRow>, usize)>) {
    *AGENTS.lock().unwrap_or_else(|p| p.into_inner()) = rows;
}

/// The agents a session view lists: the live turn's panel rows, or (after
/// the turn, while background agents run) the running records.
pub fn agent_rows(records: &[SubagentRecord]) -> (Vec<AgentRow>, usize) {
    if let Some(rows) = AGENTS.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        return rows;
    }
    let rows: Vec<AgentRow> = records
        .iter()
        .filter(|r| r.status == "running")
        .map(|r| AgentRow {
            id: r.id.clone(),
            parent_id: r.parent_id.clone(),
            agent_type: r.agent_type.clone(),
            description: r.description.split_whitespace().collect::<Vec<_>>().join(" "),
            phase: Phase::Running,
            activity: r
                .entries
                .iter()
                .rev()
                .find(|e| e.kind == "tool")
                .map(|e| activity_phrase(e.name.as_deref().unwrap_or("Tool"), &e.text))
                .unwrap_or_default(),
            elapsed_secs: crate::viewer::lines::record_duration(r) / 1000,
            tokens: 0,
            unread: false,
        })
        .collect();
    let done = records.len() - rows.len();
    let mut rows = rows;
    decorate(&mut rows, records);
    (rows, done)
}

/// `progress <at> <what>` (a daemon record's notice) as `progress 12m ago`.
fn progress_text(notice: &str) -> Option<String> {
    let rest = notice.strip_prefix("progress ")?;
    let at = rest.split_whitespace().next()?;
    let progress = crate::harness::Progress { at: at.to_string(), what: String::new() };
    crate::harness::progress_age(&progress, chrono::Utc::now()).map(|age| format!("progress {age}"))
}

/// Add what needs the user to the panel's rows: an agent waiting on a
/// permission or a question reads `? lexer  Permission: Bash(cargo bench)`,
/// daemon missions (attached) are listed with their state (needs you,
/// ready for review, paused, asleep), and `main` gets its own note when it
/// waits on the human. Unread agents are marked. With no attention items
/// and no daemon missions nothing changes.
pub fn decorate(rows: &mut Vec<AgentRow>, records: &[SubagentRecord]) {
    let items = crate::attention::items();
    for row in rows.iter_mut() {
        if let Some(item) = items.iter().find(|i| i.agent_id == row.id) {
            row.phase = match item.kind {
                crate::attention::Kind::Review => Phase::Review(review_text(item)),
                _ => Phase::NeedsYou(item.headline(chrono::Utc::now())),
            };
        }
        if let Some(record) = records.iter().find(|r| r.id == row.id) {
            row.unread = crate::attention::unread(record);
        }
    }
    // Daemon missions (roots, attached) not drawn yet.
    for record in records.iter().filter(|r| r.agent_type == "mission" && r.parent_id.is_empty() && crate::daemon::client::is_remote(&r.id)) {
        if rows.iter().any(|row| row.id == record.id) {
            continue;
        }
        let item = items.iter().find(|i| i.agent_id == record.id);
        let phase = match (item, record.status.as_str()) {
            (Some(item), _) if item.kind == crate::attention::Kind::Review => Phase::Review(review_text(item)),
            (Some(item), _) => Phase::NeedsYou(item.headline(chrono::Utc::now())),
            (None, "running") => Phase::Running,
            (None, "parked" | "stopped") => {
                let why = record.entries.iter().rev().find(|e| e.kind == "notice" && e.text.starts_with("Asleep")).map(|e| e.text.clone());
                if record.entries.iter().any(|e| e.kind == "notice" && e.text.starts_with("Paused")) {
                    Phase::Paused("Paused by you · /resume all".to_string())
                } else if record.status == "parked" {
                    Phase::Asleep(why.unwrap_or_else(|| "Asleep".to_string()))
                } else {
                    continue;
                }
            }
            _ => continue,
        };
        let activity = record
            .entries
            .iter()
            .rev()
            .find(|e| e.kind == "tool")
            .map(|e| activity_phrase(e.name.as_deref().unwrap_or("Tool"), &e.text))
            .unwrap_or_default();
        let progress = record.entries.iter().rev().find(|e| e.kind == "progress").and_then(|e| progress_text(&e.text));
        rows.push(AgentRow {
            id: record.id.clone(),
            parent_id: String::new(),
            agent_type: record.agent_type.clone(),
            description: record.description.split_whitespace().collect::<Vec<_>>().join(" "),
            phase,
            activity: match progress {
                Some(p) if !activity.is_empty() => format!("{activity} · {p}"),
                Some(p) => p,
                None => activity,
            },
            elapsed_secs: crate::viewer::lines::record_duration(record) / 1000,
            tokens: 0,
            unread: crate::attention::unread(record),
        });
    }
    // `main` waits on the human: only alongside other rows (alone, the
    // mission rows above the composer already say it).
    if !rows.is_empty() {
        if let Some(item) = items.iter().find(|i| i.agent_id == crate::attention::MAIN && i.needs_you()) {
            rows.push(AgentRow {
                id: crate::attention::MAIN.to_string(),
                parent_id: String::new(),
                agent_type: String::new(),
                description: String::new(),
                phase: Phase::NeedsYou(item.headline(chrono::Utc::now())),
                activity: String::new(),
                elapsed_secs: 0,
                tokens: 0,
                unread: false,
            });
        }
    }
}

fn review_text(item: &crate::attention::Item) -> String {
    if item.mission.is_empty() {
        "Ready for review · /diff mission".to_string()
    } else {
        "Ready for review · enter to view".to_string()
    }
}

/// [`decorate`] with the session's records, read in place.
pub fn decorate_live(rows: &mut Vec<AgentRow>) {
    let state = SOURCE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.state.clone());
    match state {
        Some(state) => {
            // Cloned: decorating reads attention, which takes other locks.
            let records = state.subagents.lock().unwrap().clone();
            decorate(rows, &records);
        }
        None => decorate(rows, &[]),
    }
}

/// The short name the panel gives agent `id` (for `Press ctrl+x again to
/// stop perf`).
pub fn name_of(id: &str) -> String {
    GIVEN_NAMES.lock().unwrap().iter().find(|((given, _), _)| given == id).map(|(_, n)| n.clone()).unwrap_or_else(|| "this agent".to_string())
}

/// The records the panel reads (this session's subagents, daemon missions
/// when attached).
pub fn records() -> Vec<SubagentRecord> {
    SOURCE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.state.subagents.lock().unwrap().clone()).unwrap_or_default()
}

/// The rows of the open peek for `target`, at `width`.
pub fn peek_rows(target: &Target, width: usize, color: bool) -> Vec<String> {
    let id = match target {
        Target::Main => crate::attention::MAIN.to_string(),
        Target::Agent(id) => id.clone(),
    };
    let record = records().into_iter().find(|r| r.id == id);
    peek_lines(crate::attention::for_agent(&id).as_ref(), record.as_ref(), width, color)
}

/// What a peek shows: a question with its numbered options, a held
/// action's whole command and why, or an agent's last activity.
pub fn peek_lines(item: Option<&crate::attention::Item>, record: Option<&SubagentRecord>, width: usize, color: bool) -> Vec<String> {
    use crate::attention::Kind;
    let indent = "      ";
    let room = width.saturating_sub(indent.len() + 1).max(10);
    let text = |t: &str, hex: &str| format!("{indent}{}", theme::paint_hex(hex, &theme::truncate_visible(t, room), color));
    let hint = |parts: &[(&str, &str)]| format!("  {}", theme::key_hints(parts, color));
    let mut out = Vec::new();
    match item {
        Some(item) if item.kind == Kind::Question => {
            for line in theme::wrap_plain(&item.detail, room).into_iter().take(3) {
                out.push(text(&line, theme::TEXT));
            }
            let label_w = item.options.iter().map(|o| theme::str_width(&o.label)).max().unwrap_or(0).min(24);
            for (n, option) in item.options.iter().enumerate().take(9) {
                let default = if option.label == item.default { " (default)" } else { "" };
                let pad = " ".repeat(label_w.saturating_sub(theme::str_width(&option.label)));
                let line = format!("{}. {}{pad}   {}{default}", n + 1, option.label, option.description);
                out.push(text(&line, theme::TEXT));
            }
            if !item.reason.is_empty() {
                out.push(text(&item.reason, theme::MUTED));
            }
            let span = format!("1-{}", item.options.len().clamp(1, 9));
            let mut keys: Vec<(&str, &str)> = Vec::new();
            if !item.options.is_empty() {
                keys.push((span.as_str(), "to answer"));
            }
            keys.extend([("enter", "to view"), ("space", "to close"), ("esc", "to go back")]);
            out.push(hint(&keys));
        }
        Some(item) if matches!(item.kind, Kind::Held | Kind::Permission) => {
            let lines = theme::wrap_plain(&item.detail, room);
            let whole = lines.len() <= 3;
            for line in lines.iter().take(3) {
                out.push(text(line, theme::TEXT));
            }
            if !item.reason.is_empty() {
                out.push(text(&item.reason, theme::MUTED));
            }
            if whole && item.kind == Kind::Held {
                out.push(hint(&[("y", "to approve"), ("n", "to deny"), ("space", "to close")]));
            } else {
                out.push(hint(&[("enter", "to view"), ("space", "to close")]));
            }
        }
        Some(item) => {
            for line in theme::wrap_plain(&item.detail, room).into_iter().take(2) {
                out.push(text(&line, theme::TEXT));
            }
            if item.kind == Kind::Review {
                out.push(text("/diff mission to review its changes", theme::MUTED));
            }
            out.push(hint(&[("enter", "to view"), ("space", "to close")]));
        }
        None => {
            let recent: Vec<String> = record
                .map(|r| {
                    let mut tools: Vec<String> = r
                        .entries
                        .iter()
                        .rev()
                        .filter(|e| e.kind == "tool")
                        .take(3)
                        .map(|e| activity_phrase(e.name.as_deref().unwrap_or("Tool"), &e.text))
                        .collect();
                    tools.reverse();
                    tools
                })
                .unwrap_or_default();
            if recent.is_empty() {
                // Before its first call: what it is saying or thinking.
                let now = record.and_then(|r| r.entries.iter().rev().find(|e| matches!(e.kind.as_str(), "text" | "thinking")));
                let line = now.map(|e| if e.kind == "text" { e.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("Writing").trim().to_string() } else { "Thinking".to_string() });
                out.push(text(&line.map_or("No activity yet".to_string(), |l| crate::theme::reveal_controls(&l)), theme::MUTED));
            }
            for line in recent {
                out.push(text(&format!("⎿ {line}"), theme::MUTED));
            }
            if let Some(id) = record.map(|r| r.id.as_str()) {
                if let Some(last) = crate::agent_control::queued(id).last() {
                    out.push(text(&format!("↳ queued: {last}"), theme::MUTED));
                }
            }
            out.push(hint(&[("enter", "to view"), ("space", "to close")]));
        }
    }
    out
}

// ── Viewer source ───────────────────────────────────────────────────────────

/// What the viewer needs to show sessions while a turn runs.
struct Source {
    state: Arc<AppState>,
    cwd: PathBuf,
    color: bool,
    log: Option<PathBuf>,
    /// The main history when the turn started (used without a session log).
    messages: Vec<Message>,
}

static SOURCE: Mutex<Option<Source>> = Mutex::new(None);
/// The panel's viewer is on screen.
static VIEWER_OPEN: AtomicBool = AtomicBool::new(false);

/// Register the session the panel opens agents from. Call before a turn.
pub fn set_source(state: Arc<AppState>, cwd: &Path, color: bool, log: Option<&Path>, messages: &[Message]) {
    *SOURCE.lock().unwrap_or_else(|p| p.into_inner()) = Some(Source {
        state,
        cwd: cwd.to_path_buf(),
        color,
        log: log.map(Path::to_path_buf),
        messages: messages.to_vec(),
    });
}

/// Whether the session paints colour (for dialogs the input thread opens).
pub fn color() -> bool {
    SOURCE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.color).unwrap_or(false)
}

/// (id, status) of every subagent record, for attention counts.
pub fn agent_statuses() -> Vec<(String, String)> {
    SOURCE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|s| s.state.subagents.lock().unwrap().iter().map(|r| (r.id.clone(), r.status.clone())).collect())
        .unwrap_or_default()
}

/// Subagents still running (background agents after a turn ends).
pub fn running_agents() -> usize {
    SOURCE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|s| s.state.subagents.lock().unwrap().iter().filter(|r| r.status == "running").count())
        .unwrap_or(0)
}

pub fn viewer_open() -> bool {
    VIEWER_OPEN.load(Ordering::SeqCst)
}

/// Close the panel's viewer (a dialog needs the screen) and wait until the
/// turn's screen is back, at most two seconds.
pub fn close_viewer_and_wait() {
    if !viewer_open() {
        return;
    }
    crate::viewer::request_close();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while viewer_open() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Run a full-screen view over whatever is on screen: output that arrives
/// meanwhile is deferred and printed afterwards.
pub fn over_the_turn<T>(view: impl FnOnce() -> T) -> T {
    let mouse = MOUSE_ON.load(Ordering::SeqCst);
    set_mouse(false);
    VIEWER_OPEN.store(true, Ordering::SeqCst);
    crate::input::set_viewer_active(true);
    crate::input::clear_bottom_line();
    let shown = view();
    crate::input::set_viewer_active(false);
    crate::input::flush_deferred_output();
    VIEWER_OPEN.store(false, Ordering::SeqCst);
    if mouse && focused() {
        set_mouse(true);
    }
    shown
}

/// Open `target` in the full-screen viewer, blocking until the user leaves
/// it. Agents open live (the session keeps updating while it runs); `main`
/// opens the transcript. Output that arrives meanwhile is deferred and
/// printed afterwards. Returns false when nothing could be shown.
pub fn open(target: &Target) -> bool {
    let (state, cwd, color, log, messages) = {
        let guard = SOURCE.lock().unwrap_or_else(|p| p.into_inner());
        let Some(source) = guard.as_ref() else { return false };
        (source.state.clone(), source.cwd.clone(), source.color, source.log.clone(), source.messages.clone())
    };
    if !crate::viewer::available() {
        return false;
    }
    let snapshot = {
        let state = state.clone();
        move || -> Vec<SubagentRecord> { state.subagents.lock().unwrap().clone() }
    };
    // Opened before and moved on since: say what changed, from the record.
    let record_of = |id: &str| state.subagents.lock().unwrap().iter().find(|r| r.id == id).cloned();
    if let Target::Agent(id) = target {
        let note = record_of(id).zip(crate::attention::last_seen(id)).and_then(|(record, (at, seen))| crate::catchup::since_last_looked(&record, at, seen, chrono::Utc::now()));
        crate::viewer::set_since_note(id, note);
    }
    let shown = over_the_turn(|| match target {
        Target::Agent(id) => crate::viewer::open_live_subagent(Box::new(snapshot), id, &cwd, color),
        Target::Main => {
            // The session log has every message of this turn so far.
            let text = log.as_ref().and_then(|path| std::fs::read_to_string(path).ok());
            let current = text
                .as_deref()
                .and_then(|t| crate::viewer::lines::log_segments(t).pop())
                .filter(|m| !m.is_empty())
                .unwrap_or(messages);
            crate::viewer::open_live_transcript(&current, log.as_deref(), Box::new(snapshot), &cwd, color)
        }
    });
    // Looked at: no longer unread, and the next look starts from here.
    if let Some(record) = match target {
        Target::Agent(id) => record_of(id),
        Target::Main => None,
    } {
        crate::attention::mark_agent_seen(&record);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_keeps_its_name_when_its_siblings_leave() {
        let id = |n: &str| format!("stable-names-test-{n}");
        let a = AgentRow { id: id("a"), description: "Map agent core subsystem".into(), ..agent("", "", Phase::Running) };
        let b = AgentRow { id: id("b"), description: "Map UI/interactive subsystem".into(), ..agent("", "", Phase::Running) };
        let both = stable_names(&[a.clone(), b.clone()]);
        assert_eq!(both[1], "ui/interactive");
        assert_eq!(stable_names(&[b]), vec![both[1].clone()]);
    }

    fn agent(id: &str, desc: &str, phase: Phase) -> AgentRow {
        AgentRow {
            id: id.into(),
            parent_id: "root".into(),
            agent_type: "Explore".into(),
            description: desc.into(),
            phase,
            activity: "Reading php_uri.c".into(),
            elapsed_secs: 63,
            tokens: 12_100,
            unread: false,
        }
    }

    fn plain(layout: &Layout) -> Vec<String> {
        layout.rows.iter().map(|r| crate::viewer::lines::strip_ansi(r)).collect()
    }

    #[test]
    fn names_drop_words_shared_by_siblings() {
        let names = short_names(&[
            ("Explore", "Audit ext/uri for memory bugs"),
            ("Explore", "Audit ext/phar for memory bugs"),
            ("Explore", "Audit ext/zip for memory bugs"),
        ]);
        assert_eq!(names, vec!["ext/uri", "ext/phar", "ext/zip"]);
        let names = short_names(&[("x", "Playtest daily-driver workflows"), ("x", "Playtest first-time and edge UX")]);
        assert_eq!(names, vec!["daily-driver", "first-time"]);
        assert_eq!(short_names(&[("Explore", "")]), vec!["explore"]);
        // Duplicates are numbered.
        let names = short_names(&[("x", "Fix tests"), ("x", "Fix tests")]);
        assert_eq!(names[0], "fix-tests");
        assert_eq!(names[1], "fix-tests-2");
    }

    #[test]
    fn activity_reads_as_plain_words() {
        assert_eq!(activity_phrase("Read", "/a/b/php_uri.c"), "Reading php_uri.c");
        assert_eq!(activity_phrase("Grep", "PHAR_GET_32 in ext/phar, *.c"), "Searching PHAR_GET_32");
        assert_eq!(activity_phrase("Grep", "\"fn main\" in src"), "Searching fn main");
        assert_eq!(activity_phrase("Bash", "cargo  test"), "Running cargo test");
        assert_eq!(activity_phrase("WebFetch", "https://docs.rs/x/y"), "Fetching docs.rs");
        assert_eq!(activity_phrase("mcp__gh__search", ""), "Using gh search");
    }

    #[test]
    fn layout_fits_every_width() {
        let agents = vec![
            agent("a", "Audit ext/uri for memory bugs", Phase::Running),
            agent("b", "Audit ext/phar for memory bugs", Phase::Queued(3)),
            agent("c", "Audit ext/zip for memory bugs", Phase::Waiting),
        ];
        for width in [20, 39, 40, 60, 80, 120, 200] {
            let l = layout(&agents, 0, 10, width, None, false, true);
            assert_eq!(l.rows.len(), 4);
            for row in &l.rows {
                assert!(theme::visible_width(row) <= width, "{width}: {row:?}");
            }
        }
        let wide = plain(&layout(&agents, 0, 10, 100, None, false, false));
        assert_eq!(wide[0], "  ● main");
        assert!(wide[1].contains("ext/uri") && wide[1].contains("Reading php_uri.c"), "{wide:#?}");
        assert!(wide[1].ends_with("1m 03s · ↓ 12k tokens"), "{wide:#?}");
        assert!(wide.iter().any(|r| r.contains("◯ ext/phar") && r.contains("queued #3")), "{wide:#?}");
        // Running before waiting before queued.
        let pos = |s: &str| wide.iter().position(|r| r.contains(s)).unwrap();
        assert!(pos("ext/uri") < pos("ext/zip") && pos("ext/zip") < pos("ext/phar"));
        // Narrow: tokens drop first, then the time.
        let narrow = plain(&layout(&agents, 0, 10, 44, None, false, false));
        assert!(!narrow[1].contains("tokens") && narrow[1].contains("1m 03s"), "{narrow:#?}");
    }

    #[test]
    fn budget_keeps_running_agents_and_summarizes_the_rest() {
        let mut agents = Vec::new();
        for i in 0..50 {
            let phase = if i % 10 == 0 { Phase::Running } else { Phase::Queued(i) };
            agents.push(agent(&format!("id{i}"), &format!("Task number {i}"), phase));
        }
        let l = layout(&agents, 17, 8, 100, None, false, false);
        assert_eq!(l.rows.len(), 8);
        let rows = plain(&l);
        // main + 6 agents (all 5 running first) + summary.
        assert_eq!(rows.iter().filter(|r| r.contains("Reading")).count(), 5, "{rows:#?}");
        assert_eq!(rows[7], "  +44 queued · 17 done");
        assert_eq!(l.targets[7], None);
    }

    #[test]
    fn selected_agent_stays_visible_and_is_marked() {
        let mut agents = Vec::new();
        for i in 0..20 {
            agents.push(agent(&format!("id{i}"), &format!("Task number {i}"), Phase::Queued(i + 1)));
        }
        let sel = Target::Agent("id19".into());
        let l = layout(&agents, 0, 5, 80, Some(&sel), true, false);
        let rows = plain(&l);
        let row = rows.iter().find(|r| r.starts_with("❯")).expect("selected row");
        assert!(row.contains("19"), "{rows:#?}");
        assert!(l.targets.contains(&Some(sel)));
    }

    #[test]
    fn children_indent_under_their_parent() {
        let mut parent = agent("p", "Coordinate audit", Phase::Waiting);
        parent.parent_id = "root".into();
        let mut child = agent("c", "Check uri", Phase::Running);
        child.parent_id = "p".into();
        let other = agent("o", "Other work", Phase::Running);
        let l = plain(&layout(&[parent, other, child], 0, 10, 100, None, false, false));
        let p = l.iter().position(|r| r.contains("coordinate")).unwrap();
        assert!(l[p].contains("waiting on 1 agent"), "{l:#?}");
        assert!(l[p + 1].contains("  check"), "{l:#?}");
    }

    #[test]
    fn navigation_moves_and_leaves_through_the_top() {
        publish(vec![(10, Target::Main), (11, Target::Agent("a".into())), (12, Target::Agent("b".into()))]);
        assert!(focus());
        assert_eq!(selected(), Some(Target::Agent("a".into())));
        assert!(step(1));
        assert_eq!(selected(), Some(Target::Agent("b".into())));
        assert!(step(5));
        assert_eq!(selected(), Some(Target::Agent("b".into())));
        assert!(step(-2));
        assert_eq!(selected(), Some(Target::Main));
        assert!(!step(-1));
        assert!(!focused());
        // Clicks map screen rows to panel rows: the cursor stands on screen
        // row 30, six rows below the region's first; the panel's line 11 is
        // on the region's sixth row, screen row 29.
        with_nav(|nav| {
            nav.pending_click = Some(29);
            nav.click_geometry = Some((6, vec![None, None, None, None, Some(10), Some(11), Some(12)]));
        });
        assert_eq!(cursor_report(30), Some(Target::Agent("a".into())));
        publish(Vec::new());
        assert!(!has_agents());
    }

    #[test]
    fn hidden_agents_can_be_selected_and_come_into_view() {
        let mut agents = Vec::new();
        for i in 0..20 {
            agents.push(agent(&format!("hid{i}"), &format!("Task number {i}"), Phase::Queued(i + 1)));
        }
        let l = layout(&agents, 0, 5, 80, None, false, false);
        assert_eq!(l.all.len(), 21, "main plus every agent, shown or hidden");
        assert!(l.targets.iter().flatten().count() < l.all.len(), "some agents are behind the summary");
        let lines = l.targets.into_iter().enumerate().filter_map(|(i, t)| Some((i, t?))).collect();
        publish_with(lines, l.all.clone());
        assert!(focus());
        assert!(step(19));
        assert_eq!(selected(), Some(Target::Agent("hid19".into())));
        let l = layout(&agents, 0, 5, 80, selected().as_ref(), true, false);
        let plain = plain(&l);
        assert!(plain.iter().any(|r| r.starts_with("❯") && r.contains("19")), "{plain:#?}");
        publish(Vec::new());
    }

    #[test]
    fn attention_states_sort_first_and_peeks_show_the_question() {
        let mut needs = agent("q1", "perf", Phase::NeedsYou("Q3 Store: SQLite or Postgres · likely SQLite in 2m".into()));
        needs.unread = true;
        let review = agent("r1", "docs", Phase::Review("Ready for review · /diff mission".into()));
        let paused = agent("p1", "port", Phase::Paused("Paused by you · /resume all".into()));
        let asleep = agent("s1", "bench", Phase::Asleep("Asleep · wakes at 09:00".into()));
        let running = agent("a1", "lexer", Phase::Running);
        let rows = vec![asleep, running, paused, review, needs];
        let l = plain(&layout(&rows, 0, 12, 100, None, false, false));
        let at = |name: &str| l.iter().position(|r| r.contains(name)).unwrap_or(usize::MAX);
        assert!(at("perf") < at("docs") && at("docs") < at("lexer") && at("lexer") < at("port") && at("port") < at("bench"), "{l:#?}");
        assert!(l[at("perf")].contains("? perf") && l[at("perf")].contains("Q3 Store"), "{l:#?}");
        assert!(l[at("docs")].contains("✓ docs") && l[at("port")].contains("⏸ port") && l[at("bench")].contains("◯ bench"), "{l:#?}");
        // Unread names are bold when coloured.
        let coloured = layout(&rows, 0, 12, 100, None, false, true);
        assert!(coloured.rows.iter().any(|r| (r.contains("\x1b[1m") || r.contains("\x1b[1;")) && crate::viewer::lines::strip_ansi(r).contains("perf")), "{:#?}", coloured.rows);
        // A peek on the question: numbered options and the keys.
        let item = crate::attention::tests::question("Q3", "2026-12-23T10:00:00Z");
        let peek = peek_lines(Some(&item), None, 100, false);
        let text = peek.join("\n");
        assert!(text.contains("1. SQLite") && text.contains("(default)") && text.contains("2. Postgres"), "{text}");
        assert!(text.contains("1-2 to answer") && text.contains("space to close"), "{text}");
        let target = Target::Agent("q1".into());
        let with = plain(&layout_with_peek(&rows, 0, 20, 100, Some(&target), true, false, Some((&target, &peek))));
        let row = with.iter().position(|r| r.contains("perf")).unwrap();
        assert!(with[row + 1].contains("Which store"), "{with:#?}");
        // A held command: y and n decide.
        let mut held = item.clone();
        held.kind = crate::attention::Kind::Held;
        held.detail = "git push origin meccha/perf".into();
        let text = peek_lines(Some(&held), None, 100, false).join("\n");
        assert!(text.contains("git push origin meccha/perf") && text.contains("y to approve") && text.contains("n to deny"), "{text}");
    }

    #[test]
    fn daemon_progress_reads_as_its_age() {
        let at = (chrono::Utc::now() - chrono::Duration::minutes(12)).to_rfc3339();
        assert_eq!(progress_text(&format!("progress {at} commit")).as_deref(), Some("progress 12m ago"));
        assert_eq!(progress_text("progress soon"), None);
    }
}
