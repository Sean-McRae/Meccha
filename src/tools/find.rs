//! What Meccha can do, found in the words of whoever looks for it: its
//! tools, what a person starts with a slash, and the documentation of this
//! very version, which is in the program.
//!
//! There is one way in, ToolSearch, and nothing of it is in the prompt. The
//! best match comes whole and can be used at once, the next ones in a line
//! each. Words can be put in more ways than any list of them holds. So where
//! nothing fits well that is said, and all there is stands there by name:
//! whoever asked knows what they meant and picks. After it, what to do when
//! none of it is it: an answer that only looks like one costs more than none.
//!
//! `ways.txt` says for each command how an agent does the same, or that it
//! stays with the person, and which words people use for it.

use super::registry;
use super::ToolContext;
use crate::provider::ToolDef;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const WAYS: &str = include_str!("ways.txt");

const DOCS: &[(&str, &str)] = &[
    ("agents", include_str!("../../docs/agents.md")),
    ("commands", include_str!("../../docs/commands.md")),
    ("computer-and-browser", include_str!("../../docs/computer-and-browser.md")),
    ("desktop-app", include_str!("../../docs/desktop-app.md")),
    ("hooks-and-mcp", include_str!("../../docs/hooks-and-mcp.md")),
    ("install", include_str!("../../docs/install.md")),
    ("missions", include_str!("../../docs/missions.md")),
    ("permissions", include_str!("../../docs/permissions.md")),
    ("plugins-and-skills", include_str!("../../docs/plugins-and-skills.md")),
    ("providers", include_str!("../../docs/providers.md")),
    ("scripting", include_str!("../../docs/scripting.md")),
    ("sessions", include_str!("../../docs/sessions.md")),
    ("settings", include_str!("../../docs/settings.md")),
    ("terminal", include_str!("../../docs/terminal.md")),
    ("tools", include_str!("../../docs/tools.md")),
    ("troubleshooting", include_str!("../../docs/troubleshooting.md")),
];

/// The share of what a query says that the best match must have to count as
/// one, and be given whole.
const SURE: f64 = 0.42;
/// Characters of a section of the documentation in an answer, and of one
/// that was asked for by its name.
const PASSAGE: usize = 1_500;
const SECTION: usize = 12_000;
const LINE: usize = 150;

const STOP: &[&str] = &[
    "a", "an", "the", "of", "to", "in", "on", "for", "and", "or", "is", "are", "be", "it", "its", "this", "that", "my", "me", "i", "you", "your", "with", "how", "do", "does", "what", "can", "when", "which", "from", "by", "at", "as", "so", "not",
    "no", "all", "any", "some", "up", "out", "into", "they", "them", "their", "there", "will", "would", "should", "could", "have", "has", "had", "if", "then", "than", "but", "was", "were", "am", "done", "want", "need", "please", "make", "get",
    "let", "one",
];

fn long(word: &str) -> usize {
    word.chars().count()
}

fn stem(word: &str) -> String {
    let mut out = word.to_string();
    for end in ["ings", "ing", "ied", "ies", "ed", "es", "s"] {
        if let Some(rest) = word.strip_suffix(end).filter(|rest| long(rest) >= 3) {
            out = rest.to_string();
            if matches!(end, "ied" | "ies") {
                out.push('y');
            }
            break;
        }
    }
    if long(&out) > 4 && out.ends_with('e') {
        out.pop();
    }
    out
}

fn words(text: &str) -> HashSet<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 1 && !STOP.contains(w)).map(stem).collect()
}

/// `CodeSearch` as the two words it is.
fn apart(name: &str) -> String {
    let mut out = String::new();
    let mut small = false;
    for c in name.chars() {
        if small && c.is_uppercase() {
            out.push(' ');
        }
        small = c.is_lowercase();
        out.push(c);
    }
    out
}

/// How an agent does what a person starts with a slash.
#[derive(Debug)]
struct Way {
    /// With its slash.
    name: String,
    /// It stays with the person.
    theirs: bool,
    how: &'static str,
}

struct Section {
    /// `docs/permissions.md#Rules`
    name: String,
    text: String,
}

enum What {
    Way(Way),
    Section(Section),
    Tool(Box<ToolDef>, String),
}

struct Entry {
    what: What,
    /// The words of its name and what people call it.
    near: HashSet<String>,
    far: HashSet<String>,
}

impl Entry {
    fn name(&self) -> &str {
        match &self.what {
            What::Way(way) => &way.name,
            What::Section(section) => &section.name,
            What::Tool(def, _) => &def.name,
        }
    }
}

/// The tools a line shows a call of: `Checkpoint {"action": …`.
fn calls(how: &str) -> impl Iterator<Item = &str> {
    let words: Vec<&str> = how.split_whitespace().collect();
    (1..words.len()).filter(|at| words[*at].starts_with("{\"")).map(|at| words[at - 1]).collect::<Vec<_>>().into_iter()
}

fn rows() -> impl Iterator<Item = (&'static str, &'static str, &'static str, &'static str)> {
    WAYS.lines().map(str::trim_end).filter(|l| !l.is_empty() && !l.starts_with('#')).filter_map(|line| {
        let mut parts = line.splitn(4, " | ");
        Some((parts.next()?, parts.next()?, parts.next()?, parts.next()?))
    })
}

/// Commands and documentation: the same for the life of the program.
static KNOWN: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    let mut out: Vec<Entry> = rows()
        .filter(|(_, who, ..)| *who != "tool")
        .map(|(name, who, how, said)| Entry {
            near: words(&format!("{name} {said}")),
            far: words(how),
            what: What::Way(Way { name: format!("/{name}"), theirs: who == "person", how }),
        })
        .collect();
    for (file, text) in DOCS {
        for (head, body) in sections(text) {
            out.push(Entry { near: words(&format!("{file} {head}")), far: words(&body), what: What::Section(Section { name: format!("docs/{file}.md#{head}"), text: body }) });
        }
    }
    out
});

/// What people call a tool that names itself otherwise.
static CALLED: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| rows().filter(|(_, who, ..)| *who == "tool").map(|(name, _, _, said)| (name, said)).collect());

/// The headings of a page, each with what stands under it.
fn sections(page: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut fenced = false;
    for line in page.lines() {
        fenced ^= line.starts_with("```");
        let level = line.chars().take_while(|c| *c == '#').count();
        if !fenced && (1..=3).contains(&level) && line[level..].starts_with(' ') {
            out.push((line[level..].trim().to_string(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    out.retain_mut(|(_, body)| {
        *body = body.trim().to_string();
        !body.is_empty()
    });
    out
}

struct Found<'a> {
    entry: &'a Entry,
    score: f64,
    /// The share of the query it has.
    has: f64,
}

/// `entries` against `query`, the best first. A word that few of them have
/// says more than one that many have.
fn rank<'a>(entries: &[&'a Entry], query: &str) -> Vec<Found<'a>> {
    let asked = words(query);
    let weight: Vec<(&String, f64)> = asked
        .iter()
        .map(|w| {
            let with = entries.iter().filter(|e| e.near.contains(w) || e.far.contains(w)).count() as f64;
            (w, (1.0 + entries.len() as f64 / (with + 0.5)).ln())
        })
        .collect();
    let all: f64 = weight.iter().map(|(_, v)| v).sum();
    let bare = query.trim().trim_start_matches('/');
    let mut out: Vec<Found> = entries
        .iter()
        .copied()
        .filter_map(|entry| {
            let (mut score, mut has) = (0.0, 0.0);
            for (w, v) in &weight {
                if entry.near.contains(*w) {
                    score += 3.0 * v;
                    has += v;
                } else if entry.far.contains(*w) {
                    score += v;
                    has += 0.5 * v;
                }
            }
            // A page tells of many things in passing.
            if matches!(entry.what, What::Section(_)) {
                score *= 0.6;
            }
            let mut has = if all > 0.0 { has / all } else { 0.0 };
            if entry.name().trim_start_matches('/').eq_ignore_ascii_case(bare) {
                (score, has) = (score + 500.0, 1.0);
            }
            (score > 0.0).then_some(Found { entry, score, has })
        })
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.entry.name().cmp(b.entry.name())));
    out
}

fn tool_entry(def: ToolDef) -> Entry {
    let line = registry::catalog_line(&def);
    let called = CALLED.get(def.name.as_str()).copied().unwrap_or("");
    Entry { near: words(&format!("{} {line} {called}", apart(&def.name))), far: words(&def.description), what: What::Tool(Box::new(def), line) }
}

/// The tools of the agent that searches.
pub struct Can {
    /// Those it has at hand.
    pub listed: HashSet<String>,
    /// And those it may use at all: a helper has fewer, and some are there
    /// only while there is something for them.
    pub all: HashSet<String>,
    /// Its calls may say what they should show ([`crate::expect`]).
    pub expects: bool,
}

fn catalog(ctx: &ToolContext) -> Vec<ToolDef> {
    let mut all = registry::catalog(ctx);
    if let Some(can) = &ctx.can {
        all.retain(|def| can.all.contains(&def.name));
        if can.expects {
            all.iter_mut().for_each(crate::expect::offer);
        }
    }
    all
}

/// The tools of this agent's catalog that are not in its list.
fn waiting(ctx: &ToolContext, catalog: &[ToolDef]) -> HashSet<String> {
    if let Some(can) = &ctx.can {
        return catalog.iter().filter(|d| !can.listed.contains(&d.name)).map(|d| d.name.clone()).collect();
    }
    let profile = registry::profile_for(registry::settings(ctx), &ctx.runtime.provider.models, &ctx.runtime.model);
    let of_servers = catalog.iter().filter(|d| d.name.starts_with("mcp__")).count();
    catalog.iter().filter(|d| profile.deferred(d, &ctx.runtime.plan.tier.spec, of_servers)).map(|d| d.name.clone()).collect()
}

fn clipped(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max { flat } else { format!("{}…", flat.chars().take(max).collect::<String>().trim_end()) }
}

/// A tool with all that is needed to call it.
fn tool_whole(def: &ToolDef) -> String {
    format!("## {}\n{}\nInput schema: {}\n", def.name, def.description, def.input_schema)
}

const CARRY: &str = r#"{"tool": NAME, "input": {…}}"#;

/// `what` whole. A tool it gives counts as loaded.
fn whole(ctx: &ToolContext, what: &What, tools: &[&Entry], waits: &HashSet<String>) -> String {
    match what {
        What::Tool(def, line) if !waits.contains(&def.name) => format!("{} is in your tool list: {line}\n", def.name),
        What::Tool(def, _) => {
            ctx.state.loaded_tools.lock().unwrap().insert(def.name.clone());
            format!("{}It is not in your tool list: call it as ToolSearch {CARRY}.\n", tool_whole(def))
        }
        What::Way(way) if way.theirs => format!("{} stays with the person: tell them of it, you cannot start it. {}\n", way.name, way.how),
        What::Way(way) if ctx.depth > 0 && ctx.can.as_ref().is_some_and(|can| calls(way.how).next().is_some_and(|tool| !can.all.contains(tool))) => {
            format!("{} is not yours to do: say in your report that it is wanted, and the agent that started you does it. {}\n", way.name, way.how)
        }
        What::Way(way) => {
            let mut out = format!("What {} does for the person you do yourself. {}\n", way.name, way.how);
            // The tool it begins with, when that is one that waits: usable at
            // once, without looking for it again.
            let named = |name: &str| way.how.split(|c: char| !c.is_alphanumeric()).any(|w| w == name);
            for entry in tools {
                if let What::Tool(def, _) = &entry.what {
                    if waits.contains(&def.name) && named(&def.name) {
                        ctx.state.loaded_tools.lock().unwrap().insert(def.name.clone());
                        out.push_str(&format!("{} is not in your tool list: call it as ToolSearch {CARRY}. Its input schema: {}\n", def.name, def.input_schema));
                        break;
                    }
                }
            }
            out
        }
        What::Section(section) => {
            let text = super::truncate_text(&section.text, PASSAGE);
            let more = if text.len() < section.text.len() { format!("\n(select:{} gives all of it.)", section.name) } else { String::new() };
            format!("From the documentation of this Meccha ({}), {}:\n{text}{more}\n", env!("CARGO_PKG_VERSION"), section.name)
        }
    }
}

fn line(what: &What, waits: &HashSet<String>) -> String {
    match what {
        What::Tool(def, line) => format!("- {}{}: {}", def.name, if waits.contains(&def.name) { "" } else { " (in your list)" }, clipped(line, LINE)),
        What::Way(way) => format!("- {}{}: {}", way.name, if way.theirs { " (the person's)" } else { "" }, clipped(way.how, LINE)),
        What::Section(section) => format!("- {}: {}", section.name, clipped(&section.text, LINE / 2)),
    }
}

/// All an agent can do besides its tools, a few words each; what stays with
/// the person and the tools that wait by their names.
fn everything(tools: &[&Entry], waits: &HashSet<String>) -> String {
    let about = |name: &str| {
        let said = crate::interactive::complete::about(name).unwrap_or("Do it at a time or in a rhythm");
        clipped(said.split([':', ';', '(', '·']).next().unwrap_or(said).trim(), 60)
    };
    let (mut own, mut theirs) = (String::new(), Vec::new());
    for entry in KNOWN.iter() {
        match &entry.what {
            What::Way(way) if way.theirs => theirs.push(way.name.as_str()),
            What::Way(way) => own.push_str(&format!("{} {}\n", way.name, about(&way.name))),
            _ => {}
        }
    }
    let wait: Vec<&str> = tools.iter().map(|e| e.name()).filter(|name| waits.contains(*name)).collect();
    let mut out = format!("All there is; pick by what it does.\n{own}The person's: {}\n", theirs.join(" "));
    if !wait.is_empty() {
        out.push_str(&format!("Tools: {}\n", wait.join(", ")));
    }
    out
}

/// What to do when nothing here does it. Never an end.
const ELSE: &str = "If none of it is what you need: what Meccha cannot do yet it can get. Plugins {\"action\": \"find\", \"query\": \"…\"} looks for something ready to add, WebSearch for how others do it, a program with Bash may do it, and what does not exist you write yourself: a script, a tool server, a skill.";

/// The answer to a query in words.
pub fn look(ctx: &ToolContext, query: &str, most: usize) -> String {
    let catalog = catalog(ctx);
    let waits = waiting(ctx, &catalog);
    let own: Vec<Entry> = catalog.into_iter().filter(|d| d.name != "ToolSearch").map(tool_entry).collect();
    let tools: Vec<&Entry> = own.iter().collect();
    let entries: Vec<&Entry> = own.iter().chain(KNOWN.iter()).collect();
    let found = rank(&entries, query);
    let sure = found.first().is_some_and(|f| f.has >= SURE);
    let mut out = String::new();
    if sure {
        out.push_str(&whole(ctx, &found[0].entry.what, &tools, &waits));
    }
    // Unsure, three do: the list after them has the rest.
    let more = if sure { most.saturating_sub(1) } else { most.min(3) };
    let mut near: Vec<&Found> = found.iter().skip(usize::from(sure)).take(more).collect();
    // The list has no pages of the documentation, so the nearest one stands
    // here.
    let page = |f: &&Found| matches!(f.entry.what, What::Section(_));
    if !sure && !near.iter().any(page) {
        near.extend(found.iter().find(page));
    }
    let further: Vec<String> = near.iter().map(|f| line(&f.entry.what, &waits)).collect();
    if !sure {
        out.push_str("Nothing here is certain to fit these words.");
    }
    if !further.is_empty() {
        out.push_str(if sure { "\nAlso near it:\n" } else { " The nearest:\n" });
        out.push_str(&further.join("\n"));
    }
    if sure {
        out.push_str("\nselect:NAME gives one of them whole.");
    } else {
        out.push_str(&format!("\n\n{}select:NAME gives one of them whole.\n{ELSE}", everything(&tools, &waits)));
    }
    out.trim_end().to_string()
}

/// Those named after `select:`, whole; `None` when none of them is there.
pub fn named(ctx: &ToolContext, names: &str) -> Option<String> {
    let names: Vec<&str> = names.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
    let mut out = String::new();
    let mut loaded = Vec::new();
    for def in catalog(ctx).iter().filter(|d| names.iter().any(|n| n.eq_ignore_ascii_case(&d.name))) {
        ctx.state.loaded_tools.lock().unwrap().insert(def.name.clone());
        out.push_str(&tool_whole(def));
        out.push('\n');
        loaded.push(def.name.clone());
    }
    if !loaded.is_empty() {
        out = format!("Loaded {}.\nCall one that is not in your tool list as ToolSearch {CARRY}.\n\n{out}", loaded.join(", "));
    }
    for name in names.iter().filter(|n| !loaded.iter().any(|l| l.eq_ignore_ascii_case(n))) {
        if let Some(way) = way(name) {
            out.push_str(&way);
            out.push('\n');
        }
        // One section, or a page with all of them.
        let page = name.strip_suffix('#').unwrap_or(name);
        for entry in KNOWN.iter() {
            if let What::Section(section) = &entry.what {
                if section.name.eq_ignore_ascii_case(page) || section.name.split('#').next().is_some_and(|file| file.eq_ignore_ascii_case(page)) {
                    out.push_str(&format!("# {}\n{}\n\n", section.name, section.text));
                }
            }
        }
    }
    let out = out.trim_end();
    (!out.is_empty()).then(|| if loaded.is_empty() { super::truncate_text(out, SECTION) } else { out.to_string() })
}

/// How an agent does what the command `name` does, with or without its slash.
pub fn way(name: &str) -> Option<String> {
    let bare = name.trim().trim_start_matches('/');
    KNOWN.iter().find_map(|entry| match &entry.what {
        What::Way(way) if way.name[1..].eq_ignore_ascii_case(bare) => Some(if way.theirs {
            format!("{} stays with the person: tell them of it, you cannot start it. {}", way.name, way.how)
        } else {
            format!("What {} does for the person you do yourself. {}", way.name, way.how)
        }),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;
    use crate::tools::tests::test_context;
    use serde_json::json;

    #[test]
    fn every_command_of_the_person_says_how_an_agent_does_the_same() {
        let known: HashSet<&str> = KNOWN.iter().filter_map(|e| if let What::Way(w) = &e.what { Some(&w.name[1..]) } else { None }).collect();
        let missing: Vec<&str> = crate::interactive::complete::command_names().filter(|name| !known.contains(name)).collect();
        assert!(missing.is_empty(), "add a line to src/tools/ways.txt: {missing:?}");
        // And the tools it speaks of are there.
        let tools: HashSet<String> = crate::tools::builtin_tools().iter().map(|d| d.name.clone()).collect();
        for (name, who, how, said) in rows() {
            assert!(matches!(who, "you" | "person" | "tool") && !said.is_empty(), "{name}");
            assert!(who != "tool" || tools.contains(name), "{name}");
            for tool in calls(how) {
                assert!(tools.contains(tool), "{name} speaks of {tool}");
            }
        }
    }

    #[tokio::test]
    async fn everyday_words_find_it_and_the_answer_is_short() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        for (wish, first) in [
            ("undo my last change", "/undo"),
            ("begin a mission", "/mission"),
            ("rename this session", "/rename"),
            ("run this every morning", "/schedule"),
            ("turn what I did into a skill", "skill"),
            ("draw a picture", "## Paint"),
            ("find references to a function", "## Lsp"),
            ("try several versions and keep the best", "## BestOf"),
            ("choose another model", "/model stays with the person"),
        ] {
            let said = look(&ctx, wish, 5);
            assert!(said.lines().next().unwrap().contains(first), "{wish}: {said}");
            assert!(said.len() < 6_000, "{wish}: {}", said.len());
        }
        // It can be called at once: how, and what it takes.
        let undo = look(&ctx, "undo my last change", 5);
        assert!(undo.contains("Checkpoint is not in your tool list") && undo.contains("\"properties\""), "{undo}");
        assert!(ctx.state.loaded_tools.lock().unwrap().contains("Checkpoint"));
    }

    /// A plain sentence finds the tool by the word that says something, not
    /// by its little words.
    #[test]
    fn a_plain_sentence_finds_its_tool() {
        let own: Vec<Entry> = crate::tools::builtin_tools().iter().cloned().map(tool_entry).collect();
        let tools: Vec<&Entry> = own.iter().collect();
        for (query, tool) in [("work a desktop program", "Computer"), ("take a look at the desktop", "Computer"), ("open a website in a browser", "Browser")] {
            let found: Vec<&str> = rank(&tools, query).iter().take(3).map(|f| f.entry.name()).collect();
            assert!(found.contains(&tool), "{query}: {found:?}");
        }
    }

    #[tokio::test]
    async fn a_helper_is_told_only_of_what_it_may_use() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = test_context(dir.path());
        let set = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<HashSet<_>>();
        ctx.can = Some(std::sync::Arc::new(Can { listed: set(&["Read", "ToolSearch"]), all: set(&["Read", "ToolSearch", "NotebookEdit"]), expects: false }));
        let said = look(&ctx, "draw a picture", 5);
        assert!(!said.contains("Paint"), "{said}");
        let said = look(&ctx, "jupyter notebook", 5);
        assert!(said.starts_with("## NotebookEdit") && said.contains("It is not in your tool list"), "{said}");
        assert!(named(&ctx, "Paint").is_none());
        ctx.depth = 1;
        let said = look(&ctx, "undo my last change", 5);
        assert!(said.starts_with("/undo is not yours to do"), "{said}");
    }

    #[tokio::test]
    async fn where_nothing_fits_it_says_so_and_how_to_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        for wish in ["order a pizza", "send an sms", "drive a CNC mill", "weather forecast"] {
            let said = look(&ctx, wish, 5);
            assert!(said.len() < 4_000, "{wish}: {}", said.len());
            assert!(said.starts_with("Nothing here") && said.contains("/schedule Do it at a time") && said.contains("/undo Take back") && said.contains("Plugins {\"action\": \"find\"") && !said.contains("Input schema"), "{wish}: {said}");
        }
        assert!(ctx.state.loaded_tools.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_documentation_of_this_version_answers() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let ctx = &ctx;
        let ask = |input: serde_json::Value| async move { execute_tool(ctx, "ToolSearch", &input).await };
        let page = ask(json!({"query": "select:docs/permissions.md"})).await.output;
        assert!(page.contains("# docs/permissions.md#") && page.len() > 2_000, "{page}");
        let said = ask(json!({"query": "restart the mcp servers from the hooks page"})).await.output;
        assert!(said.contains("docs/hooks-and-mcp.md#"), "{said}");
        // A command by its name, with its slash and without.
        for name in ["/rename", "rename"] {
            let said = ask(json!({"tool": name, "input": {"args": "Trip"}})).await;
            assert!(!said.is_error && said.output.contains("ContextStatus {\"title\""), "{}", said.output);
        }
        assert!(ask(json!({"tool": "/permissions"})).await.output.contains("stays with the person"));
    }
}
