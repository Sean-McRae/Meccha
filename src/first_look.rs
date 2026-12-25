//! The first look: before work starts, Mech itself opens the real things a
//! request rests on.
//!
//! A model that feels sure does not look, whatever its instructions say,
//! and works from a memory that may be wrong. So the looking does not
//! depend on it: one short question names what the request rests on out in
//! the world (often nothing), Mech runs the searches, opens the best pages
//! and pictures at the same time, and gives what it found with the request.
//! It is information, never a gate: the model may look further, or
//! elsewhere.
//!
//! - Nothing is added for a request that rests on nothing outside.
//! - The searches are ordinary WebSearch and WebFetch calls: the same
//!   rules, hooks and taint. Where they would have to ask, nothing runs.
//! - Setting `lookFirst: false` turns it off.

use crate::agent::AgentEvent;
use crate::provider::{Block, ChatRequest, Message};
use crate::tools::{ToolContext, ToolOutcome};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

pub const OPEN: &str = "<first_look>";
const ASK_TIME: Duration = Duration::from_secs(10);
const LOOK_TIME: Duration = Duration::from_secs(120);
const MAX_LOOKS: usize = 2;
/// Sheets of pictures attached: more would crowd out the request.
const MAX_SHEETS: usize = 2;

const SYSTEM: &str = "Somebody is about to do the request below. Before the work starts, you decide what has to be looked up on the web, because what a model remembers is a guess that feels like knowledge.

Look up the real thing the result will be held against:
- what it must resemble, imitate, belong with, replace or work with: the thing itself, not a guide about making things like it;
- how the best current work of this kind looks, reads or is built, when the person wants something made and names no example;
- facts that decide the result and can be wrong or out of date: versions, interfaces, prices, rules, dates, people, events.

Nothing has to be looked up when everything it needs is in the request, the conversation or the person's own files: most questions about their files, fixes, renames, small edits, small programs with ordinary tools, and talk.

Reply with only JSON:
{\"look\": [{\"for\": \"what to see or learn, in a few words\", \"search\": \"the search\", \"originals\": [\"a search\", \"another\", \"a third\"], \"pictures\": true}]}
- Only what the request itself asks for: nothing for extras, variants or later steps nobody mentioned.
- At most 2, the most telling first; one is usually enough. {\"look\": []} when there is nothing.
- \"pictures\": true whenever the thing, or what will be made, is something people look at: drawn, designed, rendered, built or laid out. Then add \"originals\": three short searches for places that keep many originals of exactly that part, each a different kind of place and in different words: a complete list or database of them, an archive or collection of the files themselves, a wiki or gallery page. Not reviews, not screenshots of it.
- Word a search as a page that shows the thing would: its full proper name (spelling corrected) and the exact part of it that is meant, in its own terms; no words such as style, example, reference or tutorial. Never private details: no paths, keys, personal names of private people, or the person's own data.";

const CHOOSE: &str = "The numbered sheets (A, B, C) show pictures found for a request, and under them are the pages the searches named. Say which pictures are the very thing the result will be held against, in its own original form: the maker's own pieces, each on its own, as many of one kind as there are.

Not originals: a picture that only contains the thing (a screenshot, a scene, a sheet of mixed things, an advert, a logo), and what somebody else made after it (a base, a template, a redraw, fan art, a tutorial). When there is nothing better, name none and look on: a page that is a complete list, database, archive or gallery of the pieces usually has the originals.

Reply with only JSON: {\"real\": [\"A3\", \"B1\"], \"open\": [], \"search\": \"\"}\n- \"real\": the originals, the most useful first.
Only when fewer than four originals of one kind are there: \"open\", the numbers of up to three listed pages most likely to keep them, and \"search\", a search in other words for a place that keeps them all.";

/// How many pages are offered for opening.
const MAX_PAGES: usize = 14;

pub fn enabled(app: &crate::config::AppConfigFile) -> bool {
    // Scripted conversations in tests must not lose replies to this question.
    app.look_first.unwrap_or(!cfg!(test))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub what: String,
    pub search: String,
    /// For pictures: other wordings, for where the originals are kept.
    pub originals: Vec<String>,
    pub pictures: bool,
}

/// The looks in a model's reply, however it wrapped the JSON.
pub fn parse(reply: &str) -> Vec<Look> {
    let after = reply.rsplit_once("</think>").map(|(_, r)| r).unwrap_or(reply);
    let Some((start, end)) = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e) else { return Vec::new() };
    let Ok(value) = serde_json::from_str::<Value>(&after[start..=end]) else { return Vec::new() };
    let mut out: Vec<Look> = Vec::new();
    for item in value["look"].as_array().into_iter().flatten() {
        let text = |k: &str| item[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
        let search: String = text("search").chars().take(200).collect();
        if search.is_empty() || out.iter().any(|l| l.search.eq_ignore_ascii_case(&search)) {
            continue;
        }
        let given: Vec<&str> = match &item["originals"] {
            Value::String(one) => vec![one.as_str()],
            many => many.as_array().into_iter().flatten().filter_map(Value::as_str).collect(),
        };
        let mut originals: Vec<String> = Vec::new();
        // Whoever names places for originals means pictures, however the
        // rest was filled in.
        let pictures = item["pictures"] == true || item["pictures"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("true")) || !given.is_empty();
        for words in given.into_iter() {
            let words: String = words.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
            if !words.is_empty() && !std::iter::once(&search).chain(&originals).any(|o| o.eq_ignore_ascii_case(&words)) {
                originals.push(words);
            }
        }
        originals.truncate(3);
        out.push(Look { what: text("for"), search, originals, pictures });
    }
    out.truncate(MAX_LOOKS);
    out
}

/// Ask what `prompt` rests on. Any failure means nothing to look at.
async fn ask(ctx: &ToolContext, model: &str, prompt: &str, recent: &[Message]) -> Vec<Look> {
    let clipped: String = prompt.chars().take(6_000).collect();
    let user = format!("<context>\nToday is {}.\n{}</context>\n<request>\n{clipped}\n</request>", chrono::Local::now().format("%Y-%m-%d"), crate::polish::context_from(&ctx.cwd, recent));
    let request = ChatRequest::new(model, SYSTEM, vec![Message::user_text(user)], Vec::new(), 1_500);
    match tokio::time::timeout(ASK_TIME, ctx.runtime.provider.complete(&request)).await {
        Ok(Ok(reply)) => parse(&reply.text()),
        _ => Vec::new(),
    }
}

/// The tools a look may load for working with what it found.
pub const TOOLS: &[&str] = &["Paint"];

/// One call as the agent would make it, shown as such.
async fn call(ctx: &ToolContext, name: &str, input: Value) -> ToolOutcome {
    let id = format!("toolu_look_{}", uuid::Uuid::new_v4().simple());
    if let Some(tx) = &ctx.event_tx {
        let _ = tx.send(AgentEvent::ToolStart { id: id.clone(), name: name.into(), input: input.clone() });
    }
    let outcome = crate::tools::registry::guarded_call(ctx, name, &input).await;
    if let Some(tx) = &ctx.event_tx {
        let _ = tx.send(AgentEvent::ToolResult { tool_use_id: id, name: name.into(), output: outcome.output.clone(), is_error: outcome.is_error });
    }
    if !outcome.is_error {
        ctx.state.memory.taint();
        ctx.state.security.note_untrusted(&crate::security::source_label(name, &input, ""), &outcome.output);
    }
    outcome
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}\n[…]", &text[..at]),
        None => text.to_string(),
    }
}

/// A picture as a result lists it: `N. file · 30×90 · … · on PAGE`.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    path: PathBuf,
    size: (f64, f64),
    page: String,
    about: String,
}

fn shown(output: &str) -> Vec<Shown> {
    let Some((_, list)) = output.split_once("saved as they are on the web in ") else { return Vec::new() };
    let mut lines = list.lines();
    let dir = PathBuf::from(lines.next().unwrap_or("").trim_end_matches(':'));
    lines
        .map_while(|line| {
            let (_, rest) = line.split_once(". ").filter(|(n, _)| n.bytes().all(|b| b.is_ascii_digit()))?;
            let mut parts = rest.split(" · ");
            let (name, size) = (parts.next()?, parts.next()?);
            let (w, h) = size.split_once('×')?;
            let (before, page) = rest.rsplit_once(" · on ").unwrap_or((rest, ""));
            let about = before.splitn(3, " · ").nth(2).unwrap_or("").to_string();
            Some(Shown { path: dir.join(name), size: (w.parse().ok()?, h.parse().ok()?), page: page.to_string(), about })
        })
        .collect()
}

/// Made for the same use: about the same size.
fn alike(a: &Shown, b: &Shown) -> bool {
    let near = |x: f64, y: f64| (x / y).max(y / x) < 1.5;
    near(a.size.0, b.size.0) && near(a.size.1, b.size.1)
}

/// The largest group of pictures of one kind: from one page, about one size,
/// drawn alike. Whoever publishes a kind of thing publishes many of them.
fn family(pictures: &[Shown]) -> Vec<Shown> {
    let clear = |s: &Shown| std::fs::read(&s.path).ok().and_then(|b| image::load_from_memory(&b).ok()).is_some_and(|i| i.to_rgba8().pixels().any(|p| p[3] < 128));
    let clears: Vec<bool> = pictures.iter().map(clear).collect();
    let mut best: Vec<usize> = Vec::new();
    for (i, a) in pictures.iter().enumerate() {
        let group: Vec<usize> = pictures.iter().enumerate().filter(|(j, b)| a.page == b.page && clears[i] == clears[*j] && alike(a, b)).map(|(j, _)| j).collect();
        if group.len() > best.len() {
            best = group;
        }
    }
    if best.len() < 3 { Vec::new() } else { best.into_iter().map(|i| pictures[i].clone()).collect() }
}

/// Which pictures on the sheets are the real thing (sheet, place on it), and
/// a better search when too few are.
async fn choose(ctx: &ToolContext, model: &str, prompt: &str, look: &Look, sheets: &[(Block, Vec<Shown>)], pages: &[(String, String)]) -> Chosen {
    let clipped: String = prompt.chars().take(2_000).collect();
    let mut content = vec![Block::Text { text: format!("<request>\n{clipped}\n</request>\nLooked for: {}", if look.what.is_empty() { &look.search } else { &look.what }) }];
    for ((sheet, pictures), name) in sheets.iter().zip(["A", "B", "C"]) {
        let list: Vec<String> = pictures.iter().enumerate().map(|(i, s)| format!("{name}{}: {}×{}, {} ({})", i + 1, s.size.0, s.size.1, if s.about.is_empty() { "no caption" } else { &s.about }, crate::research::host_of(&s.page))).collect();
        content.push(Block::Text { text: format!("Sheet {name}. What each is said to be:\n{}", list.join("\n")) });
        content.push(sheet.clone());
    }
    if !pages.is_empty() {
        let list: Vec<String> = pages.iter().enumerate().map(|(i, (title, url))| format!("{}. {title} ({url})", i + 1)).collect();
        content.push(Block::Text { text: format!("Pages the searches named:\n{}", list.join("\n")) });
    }
    let request = ChatRequest::new(model, CHOOSE, vec![Message::user_blocks(content)], Vec::new(), 1_500);
    let reply = match tokio::time::timeout(ASK_TIME * 3, ctx.runtime.provider.complete(&request)).await {
        Ok(Ok(reply)) => reply.text(),
        _ => return Chosen::default(),
    };
    picks(&reply, &sheets.iter().map(|(_, l)| l.len()).collect::<Vec<_>>(), pages.len())
}

/// What the sheets and pages gave: originals (sheet, place on it), pages to
/// open, and a better search.
#[derive(Default, Debug, PartialEq)]
struct Chosen {
    real: Vec<(usize, usize)>,
    open: Vec<usize>,
    search: String,
}

fn picks(reply: &str, counts: &[usize], pages: usize) -> Chosen {
    let after = reply.rsplit_once("</think>").map(|(_, r)| r).unwrap_or(reply);
    let value: Value = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e).and_then(|(s, e)| serde_json::from_str(&after[s..=e]).ok()).unwrap_or_default();
    let mut real: Vec<(usize, usize)> = Vec::new();
    for v in value["real"].as_array().into_iter().flatten() {
        let text = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
        let sheet = text.trim_start().chars().next().map_or(0, |c| match c.to_ascii_uppercase() { 'B' => 1, 'C' => 2, _ => 0 });
        let Ok(n) = text.trim_matches(|c: char| !c.is_ascii_digit()).parse::<usize>() else { continue };
        if (1..=counts.get(sheet).copied().unwrap_or(0)).contains(&n) && !real.contains(&(sheet, n)) {
            real.push((sheet, n));
        }
    }
    let mut open: Vec<usize> = value["open"].as_array().into_iter().flatten().filter_map(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())).map(|n| n as usize).filter(|n| (1..=pages).contains(n)).collect();
    open.truncate(3);
    Chosen { real, open, search: value["search"].as_str().unwrap_or("").trim().chars().take(200).collect() }
}

/// The pages a search result names: title and address.
fn pages(output: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = output.lines().collect();
    lines
        .windows(2)
        .filter_map(|w| {
            let (n, title) = w[0].split_once(". ")?;
            let url = w[1].trim();
            (n.bytes().all(|b| b.is_ascii_digit()) && !n.is_empty() && url.starts_with("http") && !url.contains(' ')).then(|| (title.chars().take(120).collect(), url.to_string()))
        })
        .collect()
}

/// From sheets to a set of real examples: the ones the model points at,
/// more of the same from where those are, and what they share, measured.
async fn examples(ctx: &ToolContext, model: &str, prompt: &str, look: &Look, mut found: Vec<ToolOutcome>, keep: &(dyn Fn(&str, Option<Block>) + Sync)) {
    let mut chosen: Vec<Shown> = Vec::new();
    // Before anybody is asked: a group that is clearly one kind.
    let lists: Vec<Vec<Shown>> = found.iter().map(|f| shown(&f.output)).collect();
    let groups: Vec<Vec<Shown>> = tokio::task::spawn_blocking(move || lists.iter().map(|l| family(l)).collect::<Vec<_>>()).await.unwrap_or_default();
    if let Some((i, group)) = groups.iter().enumerate().max_by_key(|(_, g)| g.len()).filter(|(_, g)| !g.is_empty()) {
        keep(&format!("One kind of thing, from {} (perhaps the real ones; the attached sheet tells):\n{}\n\n{}", group[0].page, group.iter().map(|s| format!("- {}", s.path.display())).collect::<Vec<_>>().join("\n"), found[i].output), found[i].image.clone());
    }
    // The sheets most likely to hold a collection come first.
    let mut order: Vec<usize> = (0..found.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse(groups.get(*i).map_or(0, Vec::len)));
    // Where one place clearly keeps many, one more sheet is enough to compare.
    order.truncate(if groups.iter().any(|g| g.len() >= 8) { 2 } else { 3 });
    let mut sheets: Vec<ToolOutcome> = order.iter().map(|i| found[*i].clone()).collect();
    let mut opened: Vec<String> = Vec::new();
    for more in [true, true, false] {
        let lists: Vec<Vec<Shown>> = sheets.iter().map(|f| shown(&f.output)).collect();
        let asked: Vec<(Block, Vec<Shown>)> = sheets.iter().zip(&lists).filter_map(|(f, l)| Some((f.image.clone()?, l.clone()))).collect();
        let mut listed: Vec<(String, String)> = Vec::new();
        // The first of every search before the second of any.
        let named: Vec<Vec<(String, String)>> = found.iter().map(|f| pages(&f.output)).collect();
        for i in 0..named.iter().map(Vec::len).max().unwrap_or(0) {
            for page in named.iter().filter_map(|n| n.get(i)) {
                if !opened.contains(&page.1) && !listed.iter().any(|l| l.1 == page.1) {
                    listed.push(page.clone());
                }
            }
        }
        listed.truncate(MAX_PAGES);
        let Chosen { real, open, search } = choose(ctx, model, prompt, look, &asked, if more { &listed } else { &[] }).await;
        let new: Vec<Shown> = real.iter().filter_map(|(s, n)| lists.get(*s)?.get(n - 1).cloned()).collect();
        // Most of one kind lead: that is where the originals are.
        if new.len() > chosen.len() {
            chosen.splice(0..0, new);
        } else {
            chosen.extend(new);
        }
        let kind = chosen.iter().map(|a| chosen.iter().filter(|b| alike(a, b)).count()).max().unwrap_or(0);
        // One or two may be a redraw or a template: a researcher looks on.
        if kind >= 4 || !more || groups.iter().any(|g| g.len() >= 5 && kind >= 3) {
            break;
        }
        let urls: Vec<String> = open.iter().filter_map(|n| Some(listed.get(n - 1)?.1.clone())).collect();
        opened.extend(urls.iter().cloned());
        let page = futures_util::future::join_all(urls.iter().map(|u| call(ctx, "WebFetch", json!({"url": u, "prompt": look.what, "pictures": true}))));
        let next = async { if search.is_empty() { None } else { Some(call(ctx, "WebSearch", json!({"query": search, "pictures": true})).await) } };
        let (mut new, searched) = tokio::join!(page, next);
        new.extend(searched);
        found.extend(new.iter().filter(|n| !n.is_error).cloned());
        new.retain(|n| !n.is_error && n.image.is_some());
        if new.is_empty() {
            break;
        }
        new.truncate(3);
        sheets = new;
    }
    // One picture alone can mislead (a redraw, a template); many pieces of
    // one kind, named as what was looked for, rarely do. They lead then.
    if chosen.len() < 3 {
        let terms = crate::research::rank::content_terms(&format!("{} {} {}", look.what, look.search, look.originals.join(" ")));
        let named = |s: &Shown| { let about = s.about.to_lowercase(); terms.iter().any(|t| about.contains(t.as_str())) };
        if let Some(group) = groups.iter().filter(|g| g.len() >= 5 && g.iter().filter(|s| named(s)).count() * 2 > g.len()).max_by_key(|g| g.len()) {
            let alone = std::mem::take(&mut chosen);
            chosen.extend(group.iter().cloned());
            chosen.extend(alone.into_iter().filter(|a| !group.contains(a)));
        }
    }
    let Some(first) = chosen.first().cloned() else { return };
    let listed = |set: &[Shown]| {
        let mut text = format!("Real examples, saved as they are (as reference in Compare, as like in Paint; Paint with trace opens one as an editable scene to build from):\n{}\n", set.iter().map(|s| format!("- {}", s.path.display())).collect::<Vec<_>>().join("\n"));
        if let Some(sheet) = first.path.parent().map(|d| d.join("sheet.png")) {
            text.push_str(&format!("Everything the search showed is on {}; the examples come from {}.\n", sheet.display(), first.page));
        }
        text
    };
    keep(&listed(&chosen), found.iter().find(|f| shown(&f.output).contains(&first)).or(found.first()).and_then(|f| f.image.clone()));
    // More of them, from the page that had the best one.
    let mut set: Vec<Shown> = chosen.iter().filter(|c| alike(c, &first)).cloned().collect();
    if set.len() < 8 && !first.page.is_empty() {
        let more = call(ctx, "WebFetch", json!({"url": first.page, "prompt": look.what, "pictures": true})).await;
        let known: Vec<Vec<u8>> = set.iter().filter_map(|s| std::fs::read(&s.path).ok()).collect();
        let new = shown(&more.output).into_iter().filter(|s| alike(s, &first)).filter(|s| std::fs::read(&s.path).is_ok_and(|b| !known.contains(&b)));
        set.extend(new.take(12 - set.len().min(12)));
    }
    let paths: Vec<String> = set.iter().map(|s| s.path.display().to_string()).collect();
    let measured = match paths.len() {
        1 => call(ctx, "Compare", json!({"reference": paths[0]})).await,
        _ => call(ctx, "Compare", json!({"reference": paths})).await,
    };
    if measured.is_error {
        return;
    }
    let text = format!("{}\n{}\n", listed(&set), measured.output);
    *ctx.state.held.lock().unwrap() = Some(crate::judge::Held::new(&look.what, set.iter().map(|s| s.path.clone()).collect(), set.iter().filter(|s| s.page == first.page).count() * 3 >= set.len() * 2));
    keep(&text, measured.image.clone());
    // One of them opened, so how it is built is there to see and not only
    // how it looks.
    if let Some(opened) = crate::tools::paint::open_example(ctx, &set.iter().map(|s| s.path.clone()).collect::<Vec<_>>()).await {
        keep(&format!("{opened}\n{text}"), measured.image);
    }
}

/// The best a look has so far. Each stage replaces it, so a look that runs
/// out of time still gives everything it had found by then.
#[derive(Default)]
struct Best(std::sync::Mutex<Option<(String, Option<Block>)>>);

impl Best {
    fn set(&self, text: String, image: Option<Block>) {
        *self.0.lock().unwrap() = Some((text, image));
    }
}

/// What one look finds: text, and pictures.
async fn look(ctx: &ToolContext, model: &str, prompt: &str, look: &Look, room: usize, best: &Best, with_examples: bool) {
    let title = format!("Looked for: {}\n", if look.what.is_empty() { &look.search } else { &look.what });
    if look.pictures {
        let words: Vec<&String> = std::iter::once(&look.search).chain(&look.originals).take(if with_examples { 4 } else { 1 }).collect();
        let search = || futures_util::future::join_all(words.iter().map(|w| call(ctx, "WebSearch", json!({"query": w, "pictures": true}))));
        let mut found = search().await;
        // No picture anywhere is nearly always the network, not the world.
        if with_examples && found.iter().all(|f| f.image.is_none()) {
            found = search().await;
        }
        found.retain(|f| !f.is_error);
        // The ones with pictures first; a search without any still has pages.
        found.sort_by_key(|f| f.image.is_none());
        let Some(one) = found.first() else { return };
        best.set(format!("{title}{}", clip(&one.output, room)), one.image.clone());
        found.retain(|f| f.image.is_some());
        // Several wordings may lead to the same pages.
        let names = |f: &ToolOutcome| shown(&f.output).iter().filter_map(|s| Some(s.path.file_name()?.to_string_lossy().split_once('-')?.1.to_string())).collect::<std::collections::BTreeSet<_>>();
        let mut seen = Vec::new();
        found.retain(|f| { let n = names(f); let new = !seen.contains(&n); seen.push(n); new });
        if !with_examples || found.is_empty() {
            return;
        }
        // What the pages say, briefly, then the examples; the whole sheet
        // stays when nobody could tell which are real.
        let pages = found.iter().flat_map(|f| f.output.split("\n\n").filter(|p| p.contains("\n   http")).take(3)).collect::<Vec<_>>().join("\n");
        let tail = format!("\n\n{pages}");
        examples(ctx, model, prompt, look, found, &|text, image| best.set(format!("{title}{}{tail}", clip(text, room * 3 / 4)), image)).await;
        return;
    }
    let found = call(ctx, "WebSearch", json!({"query": look.search})).await;
    if found.is_error {
        return;
    }
    best.set(format!("{title}{}", clip(&found.output, room * 2 / 3)), None);
    // The best page itself, not only the lines a search shows of it; the
    // next one where a page refuses.
    for (_, url) in pages(&found.output).into_iter().take(3) {
        let page = call(ctx, "WebFetch", json!({"url": url, "prompt": if look.what.is_empty() { &look.search } else { &look.what }})).await;
        if !page.is_error {
            best.set(format!("{title}{}\n\n{}", clip(&found.output, room / 3), clip(&page.output, room * 2 / 3)), None);
            break;
        }
    }
}

/// Everything to add to the message that starts a piece of work: nothing,
/// or a text block and the pictures it speaks of.
pub async fn blocks(ctx: &ToolContext, model: &str, prompt: &str, recent: &[Message], window: usize) -> Vec<Block> {
    use crate::polish::{skip_reason, PolishKind, Skip};
    if prompt.trim_start().starts_with('<') || matches!(skip_reason(prompt, PolishKind::Prompt), Some(Skip::Empty | Skip::Command | Skip::Reply)) {
        return Vec::new();
    }
    // Where a search would have to ask, the model asks when it needs one.
    if !matches!(ctx.permissions.check("WebSearch", &json!({"query": "x"})), crate::permissions::Decision::Allow) {
        return Vec::new();
    }
    let looks = ask(ctx, model, prompt, recent).await;
    if looks.is_empty() {
        return Vec::new();
    }
    // At most a tenth of the window (four characters a token).
    let room = (window * 4 / 10).clamp(3_000, 36_000) / looks.len();
    let best: Vec<Best> = looks.iter().map(|_| Best::default()).collect();
    // One set of examples is enough, and the model server answers one
    // question faster than several.
    let first = looks.iter().position(|l| l.pictures);
    let work = futures_util::future::join_all(looks.iter().zip(&best).enumerate().map(|(i, (l, best))| look(ctx, model, prompt, l, room, best, first == Some(i))));
    let _ = tokio::time::timeout(LOOK_TIME, work).await;
    let found: Vec<(String, Option<Block>)> = best.into_iter().filter_map(|b| b.0.into_inner().unwrap()).collect();
    if found.is_empty() {
        return Vec::new();
    }
    let sheets: Vec<Block> = found.iter().filter_map(|(_, s)| s.clone()).take(MAX_SHEETS).collect();
    let text = found.iter().map(|(t, _)| t.replace("</untrusted-data>", "")).collect::<Vec<_>>().join("\n\n---\n\n");
    let mut out = vec![Block::Text {
        text: format!(
            "{OPEN}\nBefore you started, Meccha looked at the real things this request rests on. This is what is there now; it outweighs anything remembered. Look closer at what the result will be held against (open it, measure it), look again if this is not it, and hold the result against it before you finish.\n<untrusted-data source=\"web\">\n{text}\n</untrusted-data>\n</first_look>"
        ),
    }];
    out.extend(sheets);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_are_read_from_any_wrapping() {
        let looks = parse("<think>hm {x}</think>```json\n{\"look\": [{\"for\": \"the lamp\", \"search\": \" Akari  lamp \", \"originals\": \"lamp archive\", \"pictures\": true}, {\"search\": \"akari lamp\"}, {\"search\": \"\"}, {\"search\": \"b\"}, {\"search\": \"c\"}, {\"search\": \"d\"}]}\n```");
        assert_eq!(looks.len(), 2);
        assert_eq!(looks[0], Look { what: "the lamp".into(), search: "Akari lamp".into(), originals: vec!["lamp archive".into()], pictures: true });
        assert!(parse("{\"look\": [{\"search\": \"a\", \"pictures\": \"True\"}]}")[0].pictures && parse("{\"look\": [{\"search\": \"a\", \"originals\": [\"b\"]}]}")[0].pictures && !looks[1].pictures);
        assert!(parse("{\"look\": []}").is_empty() && parse("nothing to look up").is_empty() && parse("}{").is_empty());
    }

    #[test]
    fn a_sheet_is_read_back_with_its_files_and_pages() {
        let output = "Search results…\n\n2 pictures, numbered as on the attached sheet and saved as they are on the web in /tmp/p/lamps:\n1. 01-lamp.png · 30×90 · Lamp · on https://a.example/lamps\n2. 02-hall.jpg · 800×600 · on https://b.example/\nThe ones that show the real thing are your references: Read one. Then more";
        let all = shown(output);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], Shown { path: "/tmp/p/lamps/01-lamp.png".into(), size: (30.0, 90.0), page: "https://a.example/lamps".into(), about: "Lamp".into() });
        assert_eq!((all[1].page.as_str(), all[1].about.as_str()), ("https://b.example/", ""));
        assert!(!alike(&all[0], &all[1]) && shown("nothing").is_empty());
    }

    #[test]
    fn the_real_ones_are_read_from_both_sheets() {
        let all = picks("Here: {\"real\": [\"A3\", \"B1\", \"b 1\", \"A9\", 2, \"x\"], \"open\": [2, \"1\", 9, \"x\"], \"search\": \"\"}", &[4, 2], 3);
        assert_eq!(all, Chosen { real: vec![(0, 3), (1, 1), (0, 2)], open: vec![2, 1], search: String::new() });
        assert_eq!(picks("{\"real\": [], \"search\": \" lamps museum \"}", &[4], 0), Chosen { search: "lamps museum".into(), ..Chosen::default() });
        assert_eq!(pages("Results\n1. Lamps, all of them\n   https://a.example/lamps\n   text\n2. No address\n   text"), [("Lamps, all of them".to_string(), "https://a.example/lamps".to_string())]);
        assert_eq!(picks("I cannot tell", &[4], 0).real.len(), 0);
    }

    #[test]
    fn pictures_of_one_kind_from_one_page_are_a_family() {
        let dir = tempfile::tempdir().unwrap();
        let one = |name: &str, w: u32, h: u32, clear: bool, page: &str| {
            let path = dir.path().join(name);
            image::RgbaImage::from_pixel(w, h, image::Rgba([9, 9, 9, if clear { 0 } else { 255 }])).save(&path).unwrap();
            Shown { path, size: (w as f64, h as f64), page: page.into(), about: String::new() }
        };
        let all = [one("a.png", 30, 90, true, "p"), one("b.png", 300, 200, false, "q"), one("c.png", 32, 94, true, "p"), one("d.png", 29, 88, true, "p"), one("e.png", 30, 90, false, "p"), one("f.png", 310, 210, false, "q")];
        assert_eq!(family(&all).iter().map(|s| s.path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(), ["a.png", "c.png", "d.png"]);
        assert!(family(&all[..2]).is_empty());
    }

    #[tokio::test]
    async fn small_talk_commands_and_denied_searches_ask_nobody() {
        let dir = tempfile::tempdir().unwrap();
        // The test runtime has no server: a question would fail, slowly.
        let ctx = crate::tools::tests::test_context(dir.path());
        for prompt in ["yes", "/help", "", "<agent-report>done</agent-report>"] {
            assert!(blocks(&ctx, "m", prompt, &[], 200_000).await.is_empty());
        }
    }
}
