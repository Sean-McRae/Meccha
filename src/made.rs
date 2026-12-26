//! What a step made is seen in the answer to that step.
//!
//! Whoever makes a page, a sheet or a document sees it while making it. A
//! model writes a file and goes on, and what is wrong with its look is found
//! by the person. So after the calls of a reply are done, what they made and
//! can be looked at (a document, slides, a table, a page for the browser) is
//! drawn and comes back with their results: each state once, nothing where
//! nothing can be seen to have changed, and nothing the person brought.

use crate::provider::Block;
use crate::tools::{pages, ToolContext, ToolOutcome};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Files shown after one reply; the others are named.
const AT_ONCE: usize = 3;
/// All drawing after one reply is over by then.
const PATIENCE: Duration = Duration::from_secs(30);
/// Files a page is built from that are followed.
const PARTS: usize = 200;

pub fn enabled(app: &crate::config::AppConfigFile) -> bool {
    // Scripted conversations in tests must not wait for a browser.
    app.look_at_made.unwrap_or(!cfg!(test))
}

/// Calls after which there may be something new to see.
pub fn makes(name: &str) -> bool {
    crate::look::works(name) && !matches!(name, "Agent" | "AgentWait" | "Paint" | "Generate") && !name.starts_with("mcp__")
}

/// What each agent was shown of its own files, and which commands of its go
/// on in the background, since when: what they make belongs to no step.
#[derive(Default)]
pub struct Shown(Mutex<HashMap<(String, PathBuf), State>>, Mutex<HashMap<String, (SystemTime, Vec<String>)>>);

struct State {
    /// Of the content, and of the picture made of it.
    content: u64,
    picture: u64,
    web: bool,
}

fn hash(value: &impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The text of a page for the browser that can be opened as it lies there: no
/// template, no piece of one, nothing that needs a server.
fn web_page(path: &Path) -> Option<String> {
    if !matches!(ext(path).as_str(), "html" | "htm" | "xhtml") {
        return None;
    }
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    let low = text.to_ascii_lowercase();
    let whole = ["<!doctype html", "<html", "<body"].iter().any(|t| low.contains(t));
    let filled = ["{{", "{%", "<%", "<?php"].iter().any(|t| text.contains(t));
    // Counted from the top of a server, not from where the file lies.
    let served = ["src=\"/", "src='/", "src=/"].iter().any(|t| low.match_indices(t).any(|(i, _)| !low[i + t.len()..].starts_with('/')));
    (whole && !filled && !served).then_some(text)
}

/// The state of a file as it can be seen: its content, for a page also what
/// it is built from.
fn state(path: &Path) -> Option<(u64, bool)> {
    let Some(text) = web_page(path) else {
        return pages::reads(path).then(|| std::fs::read(path).ok().map(|b| (hash(&b), false)))?;
    };
    let near = path.parent()?;
    let mut parts: Vec<(PathBuf, String)> = ignore::WalkBuilder::new(near).max_depth(Some(4)).build().flatten().take(5_000).filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter(|e| matches!(ext(e.path()).as_str(), "js" | "mjs" | "css" | "json" | "csv" | "tsv" | "svg" | "png" | "jpg" | "jpeg" | "webp" | "gif" | "glb" | "gltf"))
        .filter_map(|e| Some((e.path().to_path_buf(), e.file_name().to_str()?.to_string()))).take(PARTS).collect();
    parts.sort();
    let (mut texts, mut seen) = (vec![text], Vec::new());
    while let Some(text) = texts.pop() {
        seen.push(hash(&text));
        parts.retain(|(file, name)| {
            if !text.contains(name.as_str()) {
                return true;
            }
            match ext(file).as_str() {
                "js" | "mjs" | "css" => texts.push(std::fs::read_to_string(file).unwrap_or_default()),
                _ => seen.push(hash(&std::fs::metadata(file).ok().map(|m| (m.len(), m.modified().ok())))),
            }
            false
        });
    }
    seen.sort();
    Some((hash(&seen), true))
}

/// Whether a command took the file from elsewhere rather than made it.
fn fetched(calls: &[(String, Value)], path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    calls.iter().filter_map(|(_, input)| input["command"].as_str()).any(|c| {
        c.split(|c: char| c.is_whitespace() || "\"'`;|&()<>".contains(c)).any(|word| word.contains("://") && word.split(['?', '#']).next().is_some_and(|w| w.ends_with(name)))
            || c.split(|c: char| c.is_whitespace() || ";|&(".contains(c)).any(|word| matches!(word, "curl" | "wget" | "unzip" | "rsync" | "scp"))
            || ["clone", "checkout", "pull", "switch", "restore", "stash", "merge", "reset", "rebase"].iter().any(|how| c.contains(&format!("git {how}")))
    })
}

/// Remember what this step, begun at `since`, left running.
pub fn goes_on(ctx: &ToolContext, since: SystemTime) {
    let running: Vec<String> = ctx.state.background.lock().unwrap_or_else(|p| p.into_inner()).values().filter(|t| *t.status.lock().unwrap() == "running").map(|t| t.id.clone()).collect();
    let mut open = ctx.state.shown.1.lock().unwrap_or_else(|p| p.into_inner());
    let new: Vec<String> = running.into_iter().filter(|id| !open.values().any(|(_, ids)| ids.contains(id))).collect();
    if !new.is_empty() {
        open.entry(ctx.session_id.clone()).or_insert((since, Vec::new())).1.extend(new);
    }
}

/// The commands of this agent that have ended since the last look, and since
/// when they may have made something.
fn ended(ctx: &ToolContext) -> Option<(SystemTime, Vec<(String, Value)>)> {
    let tasks = ctx.state.background.lock().unwrap_or_else(|p| p.into_inner());
    let mut open = ctx.state.shown.1.lock().unwrap_or_else(|p| p.into_inner());
    let (since, ids) = open.get_mut(&ctx.session_id)?;
    let since = *since;
    let mut done = Vec::new();
    ids.retain(|id| {
        let task = tasks.get(id);
        let runs = task.is_some_and(|t| *t.status.lock().unwrap() == "running");
        if !runs {
            done.push(("Bash".to_string(), json!({"command": task.map_or("", |t| t.command.as_str())})));
        }
        runs
    });
    if ids.is_empty() {
        open.remove(&ctx.session_id);
    }
    (!done.is_empty()).then_some((since, done))
}

struct Found {
    path: PathBuf,
    state: u64,
    web: bool,
}

/// What the calls since `since` made that this agent was not shown, the
/// newest first.
fn find(ctx: &ToolContext, calls: &[(String, Value)], since: SystemTime) -> Vec<Found> {
    let mut touched: Vec<PathBuf> = Vec::new();
    for (name, input) in calls {
        if matches!(name.as_str(), "Write" | "Edit" | "MultiEdit" | "SymbolEdit") {
            touched.extend(input["file_path"].as_str().map(|p| crate::config::resolve_user_path(p, &ctx.cwd)));
        }
    }
    if calls.iter().any(|(name, _)| !matches!(name.as_str(), "Write" | "Edit" | "MultiEdit" | "SymbolEdit")) {
        touched.extend(crate::clock::touched(&ctx.cwd, since));
    }
    let when = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    touched.retain(|p| when(p).is_some_and(|m| m >= since));
    touched.sort();
    touched.dedup();
    if touched.is_empty() {
        return Vec::new();
    }
    let shown = ctx.state.shown.0.lock().unwrap_or_else(|p| p.into_inner());
    let known = |p: &Path| shown.get(&(ctx.session_id.clone(), p.to_path_buf()));
    // A page already seen changes with the files it is built from.
    let pages: Vec<PathBuf> = shown.iter().filter(|((who, path), s)| *who == ctx.session_id && s.web && !touched.contains(path)).map(|((_, path), _)| path.clone()).collect();
    let mut found: Vec<(SystemTime, Found)> = Vec::new();
    for path in touched.iter().chain(&pages) {
        let Some((state, web)) = state(path) else { continue };
        if known(path).is_some_and(|s| s.content == state) || fetched(calls, path) || copy_of_older(path, since) {
            continue;
        }
        found.push((when(path).unwrap_or(since), Found { path: path.clone(), state, web }));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|f| f.1).collect()
}

/// The same content lies beside it, from before: a copy of what was there.
fn copy_of_older(path: &Path, since: SystemTime) -> bool {
    let Ok(size) = std::fs::metadata(path).map(|m| m.len()) else { return false };
    let kind = ext(path);
    let near = [path.parent(), path.parent().and_then(Path::parent)];
    let older = near.iter().flatten().filter_map(|dir| std::fs::read_dir(dir).ok()).flat_map(|d| d.flatten().take(500)).map(|e| e.path()).filter(|p| p != path && ext(p) == kind);
    older.filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == size && m.modified().is_ok_and(|t| t < since))).any(|p| std::fs::read(&p).ok() == std::fs::read(path).ok())
}

/// Look at what the calls of a reply made: what is to be said goes to the
/// last result, the pictures come back.
pub async fn after(ctx: &ToolContext, mut calls: Vec<(String, Value)>, mut since: SystemTime, outcome: &mut ToolOutcome) -> Vec<Block> {
    let begun = since;
    if let Some((from, commands)) = ended(ctx) {
        since = since.min(from);
        calls.extend(commands);
    }
    if !calls.is_empty() {
        goes_on(ctx, begun);
    }
    if !enabled(&ctx.runtime.app_config) || calls.is_empty() || !ctx.runtime.provider.images_allowed() {
        return Vec::new();
    }
    // The clock of a file ticks coarser than this one.
    let since = since - Duration::from_millis(20);
    let own = ctx.clone();
    let asked = calls.clone();
    let mut found = tokio::task::spawn_blocking(move || find(&own, &asked, since)).await.unwrap_or_default();
    // A page the agent has open itself is looked at there.
    if crate::look::has_page_open(ctx) {
        found.retain(|f| !f.web);
    }
    found.retain(|f| allowed(ctx, f));
    if found.is_empty() {
        return Vec::new();
    }
    let mut pictures = Vec::new();
    let mut said = Vec::new();
    let end = tokio::time::Instant::now() + PATIENCE;
    let name = |p: &Path| crate::tools::fs_tools::rel_display(&ctx.cwd, p);
    for f in found.iter().take(AT_ONCE) {
        let input = json!({"file_path": f.path.display().to_string(), "look": true});
        let mut seen = match tokio::time::timeout_at(end, pages::made(ctx, &f.path, f.web)).await {
            Ok(Ok(seen)) => seen,
            Ok(Err(why)) => {
                said.push(format!("{} was made, but it could not be shown: {why}", name(&f.path)));
                remember(ctx, f, 0);
                continue;
            }
            Err(_) => {
                said.push(format!("{} was made; drawing it took too long to be shown here.", name(&f.path)));
                remember(ctx, f, 0);
                continue;
            }
        };
        let picture = match &seen.image {
            Some(Block::Image { data, .. }) => hash(data),
            _ => continue,
        };
        if remember(ctx, f, picture) == Some(picture) {
            continue;
        }
        let row = crate::look::after(ctx, "Read", &input, &mut seen).await;
        said.push(seen.output);
        pictures.extend(row);
        pictures.extend(seen.image);
    }
    if found.len() > AT_ONCE {
        let others: Vec<String> = found[AT_ONCE..].iter().take(12).map(|f| name(&f.path)).collect();
        let more = found.len() - AT_ONCE - others.len();
        said.push(format!("Also made, not shown: {}{}.", others.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() }));
    }
    if !said.is_empty() {
        outcome.output.push_str(&format!("\n\n[What was made, as it looks now]\n{}", said.join("\n")));
    }
    pictures
}

/// What was shown before of this file, as a picture.
fn remember(ctx: &ToolContext, f: &Found, picture: u64) -> Option<u64> {
    let mut shown = ctx.state.shown.0.lock().unwrap_or_else(|p| p.into_inner());
    shown.insert((ctx.session_id.clone(), f.path.clone()), State { content: f.state, picture, web: f.web }).map(|s| s.picture)
}

/// Only what the agent may do unasked by its own call is done for it.
fn allowed(ctx: &ToolContext, f: &Found) -> bool {
    use crate::permissions::Decision;
    let path = f.path.display().to_string();
    let read = matches!(ctx.permissions.check("Read", &json!({"file_path": path})), Decision::Allow);
    let Ok(url) = url::Url::from_file_path(&f.path) else { return false };
    read && (!f.web || matches!(ctx.permissions.check("Browser", &json!({"action": "open", "url": url.to_string()})), Decision::Allow))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(dir: &Path) -> ToolContext {
        let mut ctx = crate::tools::tests::test_context(dir);
        std::sync::Arc::get_mut(&mut ctx.runtime).expect("fresh runtime").app_config.look_at_made = Some(true);
        ctx
    }

    fn call(name: &str, input: Value) -> Vec<(String, Value)> {
        vec![(name.to_string(), input)]
    }

    /// What is found after a command, each remembered as shown.
    fn found(ctx: &ToolContext, command: &str, work: impl FnOnce()) -> Vec<String> {
        std::thread::sleep(Duration::from_millis(60));
        let since = SystemTime::now() - Duration::from_millis(20);
        work();
        let found = find(ctx, &call("Bash", json!({"command": command})), since);
        found.iter().map(|f| {
            remember(ctx, f, 1);
            f.path.strip_prefix(&ctx.cwd).unwrap().display().to_string()
        }).collect()
    }

    const PAGE: &str = "<!doctype html><link rel=stylesheet href=look.css><body><h1>Tea</h1><script src='https://x.example/a.js'></script>";

    #[test]
    fn what_can_be_seen_is_found_once_for_each_state() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        put("brought.pdf", "%PDF-1.4 theirs");
        let ctx = at(&dir);
        assert_eq!(found(&ctx, "python make.py", || (put("tea.html", PAGE), put("look.css", "h1{color:red}"), put("notes.txt", "x")).0), ["tea.html"]);
        // Nothing new, then the look of it, then something it does not use.
        assert!(found(&ctx, "touch", || put("tea.html", PAGE)).is_empty());
        assert_eq!(found(&ctx, "sed", || put("look.css", "h1{color:blue}")), ["tea.html"]);
        assert!(found(&ctx, "sed", || put("other.css", "h1{color:blue}")).is_empty());
        // Neither a template, nor a piece, nor what a server has to serve.
        assert!(found(&ctx, "python make.py", || (put("a.html", "<body>{{ name }}"), put("b.html", "<li>one"), put("c.html", "<html><script type=module src=\"/src/main.js\"></script>")).0).is_empty());
        // Neither a copy of what was brought nor what was fetched.
        assert!(found(&ctx, "cp brought.pdf copy.pdf", || put("copy.pdf", "%PDF-1.4 theirs")).is_empty());
        assert!(found(&ctx, "curl -sO https://x.example/paper.pdf", || put("paper.pdf", "%PDF-1.4 paper")).is_empty());
        assert_eq!(found(&ctx, "python report.py && git commit -qam report", || put("report.pdf", "%PDF-1.4 mine")), ["report.pdf"]);
    }

    #[test]
    fn what_a_command_makes_in_the_background_is_found_when_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let ctx = at(&dir);
        let status = std::sync::Arc::new(Mutex::new("running".to_string()));
        let task = crate::tools::BackgroundTask {
            id: "bg_1".into(),
            command: "pip install it && python make.py".into(),
            description: String::new(),
            output_path: dir.join("log"),
            child: Default::default(),
            status: status.clone(),
            started_at: String::new(),
            read_offset: Default::default(),
            going: Default::default(),
        };
        ctx.state.background.lock().unwrap().insert("bg_1".into(), task);
        let began = SystemTime::now() - Duration::from_millis(20);
        goes_on(&ctx, began);
        assert!(ended(&ctx).is_none());
        std::fs::write(dir.join("talk.pdf"), "%PDF-1.4 mine").unwrap();
        *status.lock().unwrap() = "exited 0".into();
        // Another agent does not get what this one made.
        let mut other = ctx.clone();
        other.session_id = "other".into();
        assert!(ended(&other).is_none());
        let (since, calls) = ended(&ctx).unwrap();
        assert_eq!((since, find(&ctx, &calls, since).len(), ended(&ctx).is_none()), (began, 1, true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_comes_back_with_its_picture_and_its_errors() {
        let _turn = pages::DRAWS.lock().await;
        if crate::browser::find_chrome(None).is_err() {
            eprintln!("SKIP: no Chrome");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let ctx = at(&dir);
        let step = async |text: &str| {
            let since = SystemTime::now();
            std::fs::write(dir.join("a.html"), text).unwrap();
            let mut outcome = ToolOutcome { output: "Wrote a.html".into(), is_error: false, image: None, further: Vec::new() };
            let pictures = after(&ctx, call("Write", json!({"file_path": "a.html"})), since, &mut outcome).await;
            (outcome.output, pictures.len())
        };
        let (said, pictures) = step("<!doctype html><body style='background:#dde'><h1>Tea</h1><img src=gone.png><script>nothing.here()</script>").await;
        assert!(pictures == 1 && said.contains("a.html") && said.contains("nothing is not defined") && said.contains("Could not be loaded: gone.png"), "{said}");
        // Another text, the same look: nothing is said.
        let (said, pictures) = step("<!doctype html><!-- tea --><body style='background:#dde'><h1>Tea</h1><img src=gone.png><script>nothing.here()</script>").await;
        assert_eq!((said.as_str(), pictures), ("Wrote a.html", 0));
        let (said, pictures) = step("<!doctype html><body style='background:#dde'><h1>Tea</h1><p style='width:1500px'>wide</p>").await;
        assert!(pictures >= 1 && said.contains("scrolls sideways") && !said.contains("not defined"), "{said}");
        pages::close().await;
    }
}
