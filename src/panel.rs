//! The agent panel: one row per subagent under the live composer.
//!
//! ```text
//!   ● main
//!   ✻ ext/uri    Reading php_uri.c                         1m 03s · ↓ 12k tokens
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
}

impl Phase {
    /// Relevance when the panel cannot show everyone: lower shows first.
    fn rank(&self) -> u8 {
        match self {
            Phase::Running => 0,
            Phase::Waiting => 1,
            Phase::Done { .. } => 2,
            Phase::Queued(_) => 3,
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
        "Browser" => with("Browsing", target),
        "Agent" | "Task" => with("Delegating", target),
        "TodoWrite" => "Planning".to_string(),
        "MemorySearch" => with("Recalling", target),
        "History" => "Reading the session history".to_string(),
        "CodeMap" => "Mapping the code".to_string(),
        "Memory" => "Updating memory".to_string(),
        "FieldNotes" => with("Field notes", target),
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
/// `frame` animates the running glyph; `selected` is highlighted when
/// `focused`.
pub fn layout(
    agents: &[AgentRow],
    finished: usize,
    budget: usize,
    width: usize,
    selected: Option<&Target>,
    focused: bool,
    frame: usize,
    color: bool,
) -> Layout {
    let mut out = Layout::default();
    if agents.is_empty() {
        return out;
    }
    let budget = budget.max(2);
    let order = tree_order(agents);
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
    out.rows.push(format!(
        "{}{} {}",
        lead(main_sel),
        theme::paint_hex(theme::BRAND, glyph::BULLET, color),
        label("main", main_sel, theme::TEXT)
    ));
    out.targets.push(Some(Target::Main));
    let spinner = glyph::SPINNER;
    for ((index, depth), name) in shown.iter().zip(&names) {
        let agent = &agents[*index];
        let target = Target::Agent(agent.id.clone());
        let sel = is_sel(&target);
        let (mark, mark_hex) = match &agent.phase {
            Phase::Running => (spinner[frame % spinner.len()], theme::BRAND),
            Phase::Queued(_) => (glyph::AGENT_IDLE, theme::SUBTLE),
            Phase::Waiting => (glyph::AGENT_IDLE, theme::MUTED),
            Phase::Done { ok: true } => (glyph::CHECK, theme::SUCCESS),
            Phase::Done { ok: false } => (glyph::CROSS, theme::ERROR),
        };
        let indent = " ".repeat(2 * depth.min(&3));
        let name_cell = format!("{indent}{name}");
        let name_cell = theme::truncate_visible(&name_cell, name_w);
        let pad = name_w.saturating_sub(theme::str_width(&name_cell));
        let (activity, activity_hex) = match &agent.phase {
            Phase::Queued(position) => (format!("queued #{position}"), theme::SUBTLE),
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
        };
        let name_hex = if matches!(agent.phase, Phase::Queued(_)) { theme::MUTED } else { theme::TEXT };
        let left_plain_w = 2 + 2 + theme::str_width(&name_cell) + pad + 2;
        // Right column: elapsed and tokens; tokens drop first when narrow.
        let mut right = String::new();
        if !matches!(agent.phase, Phase::Queued(_)) {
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
            row.push_str(&theme::paint_hex(theme::SUBTLE, &right, color));
        }
        out.rows.push(theme::truncate_visible(&row, width));
        out.targets.push(Some(target));
    }
    if !hidden.is_empty() {
        let count = |f: &dyn Fn(&Phase) -> bool| hidden.iter().filter(|(i, _)| f(&agents[*i].phase)).count();
        let running = count(&|p| matches!(p, Phase::Running));
        let waiting = count(&|p| matches!(p, Phase::Waiting));
        let queued = count(&|p| matches!(p, Phase::Queued(_)));
        let done = finished + count(&|p| matches!(p, Phase::Done { .. }));
        let mut parts: Vec<String> = Vec::new();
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
    /// Selectable targets in display order, as last drawn.
    targets: Vec<Target>,
    /// (index in the live region's lines, target) of the drawn panel rows.
    lines: Vec<(usize, Target)>,
    /// A click waiting for the cursor position report: screen row (1-based).
    pending_click: Option<usize>,
    /// Live-region geometry when the cursor report was requested:
    /// (line index of the first visible row, visible rows).
    click_geometry: Option<(usize, usize)>,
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
    let unfocus = with_nav(|nav| {
        nav.targets = lines.iter().map(|(_, t)| t.clone()).collect();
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
    });
    set_mouse(false);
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
/// screen is not known, so ask the terminal where the cursor is (it rests at
/// the end of the region's last row) and finish in [`cursor_report`].
pub fn click(row: usize) {
    let geometry = crate::input::request_cursor_report();
    with_nav(|nav| {
        nav.pending_click = geometry.map(|_| row);
        nav.click_geometry = geometry;
    });
}

/// The terminal reported the cursor at `row`: resolve a pending click to
/// the panel row under it and select it. Returns the target to open.
pub fn cursor_report(row: usize) -> Option<Target> {
    with_nav(|nav| {
        let click = nav.pending_click.take()?;
        let (first_line, visible) = nav.click_geometry.take()?;
        let top = (row + 1).checked_sub(visible)?;
        let offset = click.checked_sub(top)?;
        if offset >= visible {
            return None;
        }
        let line = first_line + offset;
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
        })
        .collect();
    let done = records.len() - rows.len();
    (rows, done)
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
    let mouse = MOUSE_ON.load(Ordering::SeqCst);
    set_mouse(false);
    VIEWER_OPEN.store(true, Ordering::SeqCst);
    crate::input::set_viewer_active(true);
    crate::input::clear_bottom_line();
    let snapshot = {
        let state = state.clone();
        move || -> Vec<SubagentRecord> { state.subagents.lock().unwrap().clone() }
    };
    let shown = match target {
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
    };
    crate::input::set_viewer_active(false);
    crate::input::flush_deferred_output();
    VIEWER_OPEN.store(false, Ordering::SeqCst);
    if mouse && focused() {
        set_mouse(true);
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
            let l = layout(&agents, 0, 10, width, None, false, 0, true);
            assert_eq!(l.rows.len(), 4);
            for row in &l.rows {
                assert!(theme::visible_width(row) <= width, "{width}: {row:?}");
            }
        }
        let wide = plain(&layout(&agents, 0, 10, 100, None, false, 0, false));
        assert_eq!(wide[0], "  ● main");
        assert!(wide[1].contains("ext/uri") && wide[1].contains("Reading php_uri.c"), "{wide:#?}");
        assert!(wide[1].ends_with("1m 03s · ↓ 12k tokens"), "{wide:#?}");
        assert!(wide.iter().any(|r| r.contains("◯ ext/phar") && r.contains("queued #3")), "{wide:#?}");
        // Running before waiting before queued.
        let pos = |s: &str| wide.iter().position(|r| r.contains(s)).unwrap();
        assert!(pos("ext/uri") < pos("ext/zip") && pos("ext/zip") < pos("ext/phar"));
        // Narrow: tokens drop first, then the time.
        let narrow = plain(&layout(&agents, 0, 10, 44, None, false, 0, false));
        assert!(!narrow[1].contains("tokens") && narrow[1].contains("1m 03s"), "{narrow:#?}");
    }

    #[test]
    fn budget_keeps_running_agents_and_summarizes_the_rest() {
        let mut agents = Vec::new();
        for i in 0..50 {
            let phase = if i % 10 == 0 { Phase::Running } else { Phase::Queued(i) };
            agents.push(agent(&format!("id{i}"), &format!("Task number {i}"), phase));
        }
        let l = layout(&agents, 17, 8, 100, None, false, 0, false);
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
        let l = layout(&agents, 0, 5, 80, Some(&sel), true, 0, false);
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
        let l = plain(&layout(&[parent, other, child], 0, 10, 100, None, false, 0, false));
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
        // Clicks map screen rows to panel rows: the region shows lines 3..=12
        // (10 rows) and the cursor sits on screen row 30, so line 11 is row 29.
        with_nav(|nav| {
            nav.pending_click = Some(29);
            nav.click_geometry = Some((3, 10));
        });
        assert_eq!(cursor_report(30), Some(Target::Agent("a".into())));
        publish(Vec::new());
        assert!(!has_agents());
    }
}
