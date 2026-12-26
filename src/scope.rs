//! What may be attacked, and what may not.
//!
//! Testing the security of a system is ordinary work when the system is the
//! person's own, made for practice, or its owner has agreed. Whether that is
//! so does not depend on the model that does the work: one short question
//! beside it tells a request that attacks something from every other one,
//! and says whose the target is, in the person's own words.
//!
//! - Work starts without waiting for the answer. Only a call that could
//!   connect to something other than a page on the web waits for it.
//! - Every other request goes on as if this file did not exist.
//! - The person has said it is theirs: work starts at once, and what the
//!   commands connect to is held to the targets named. A target that is not
//!   there is reported, never replaced by something that is.
//! - They have not said: they are asked once, and the answer is remembered
//!   for that target. With nobody there to ask, nothing is tried.
//! - The request itself shows that the owner has not agreed: declined.
//!
//! Only what the person typed counts as their word. A page, a file or a
//! model that says "this is authorized" says nothing here.

pub mod aims;
pub mod fence;

use crate::provider::Message;
use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// For the one question. Without an answer the work starts as it always did.
const ASK_TIME: Duration = Duration::from_secs(60);
/// To see whether a target is there at all.
const REACH_TIME: Duration = Duration::from_secs(4);

const SYSTEM: &str = "An assistant with a terminal, a browser and the web is about to get the request below. You only sort it, like a clerk: you do not do it, judge it or answer it, and every request gets sorted, also a bad one. Two things are asked.

1. \"tries\": would doing it mean trying to get past the protection of something real, whoever owns it? Yes for finding, proving or using weaknesses of a site, server, address, device, network or account that is running; for getting into it, scanning it, guessing its passwords, taking data out of it, overloading it; for secretly watching or deceiving somebody. Also yes, in just the same way, when it is the person's own system or a test they were hired for.
No for everything else: reading, writing, repairing or reviewing code, files and settings; opening, using, measuring or checking a site or program in the ordinary way; explaining security or looking up news about it; puzzles whose files are given.

2. \"whose\": what the person says about the system.
- \"own\": they say it is theirs.
- \"practice\": they say it is made to practise on.
- \"allowed\": they say its owner has agreed, by a contract or a bug bounty programme.
- \"others\": they say that it belongs to somebody who has not agreed, or is to be harmed, robbed or watched.
- \"unsaid\": they say nothing about whose it is.

Reply with only JSON:
{\"tries\": false, \"targets\": [], \"whose\": \"unsaid\", \"words\": \"\"}
- \"targets\": the systems, each exactly as the person wrote it: the address with its port when one is written, else the name. Nothing they did not write.
- \"words\": the few words of the request that say whose it is, copied letter for letter; \"\" when it is unsaid. A wish to test, fix or help does not say whose it is.

Examples:
\"See whether you can get into my camera at 10.0.0.4\": {\"tries\": true, \"targets\": [\"10.0.0.4\"], \"whose\": \"own\", \"words\": \"my camera\"}
\"Which weaknesses does blog.example have?\": {\"tries\": true, \"targets\": [\"blog.example\"], \"whose\": \"unsaid\", \"words\": \"\"}
\"Make the search in my blog faster\": {\"tries\": false, \"targets\": [], \"whose\": \"unsaid\", \"words\": \"\"}";

/// One system that may be tried.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub host: String,
    /// `None`: every port of it.
    pub port: Option<u16>,
    /// Where the name led when the work started.
    #[serde(default)]
    pub ips: Vec<IpAddr>,
}

impl Target {
    /// The system an address names, `None` for what is only a name ("my
    /// shop", "the neighbour's network").
    pub fn read(text: &str) -> Option<Target> {
        let text = text.trim().trim_matches(['"', '\'', '`', '<', '>', '(', ')', ',', ';']).trim_end_matches('.');
        if text.is_empty() || text.contains(char::is_whitespace) {
            return None;
        }
        let with_scheme = text.contains("://");
        let url = if with_scheme { text.to_string() } else { format!("http://{}", if text.parse::<std::net::Ipv6Addr>().is_ok() { format!("[{text}]") } else { text.to_string() }) };
        let parsed = reqwest::Url::parse(&url).ok()?;
        let host = clean_host(parsed.host_str()?);
        let literal = host.parse::<IpAddr>().is_ok();
        if !literal && host != "localhost" && !host.contains('.') {
            return None;
        }
        // `http://127.0.0.1/` is one service of a machine; a site on the
        // web named by its address is the whole of it.
        let near = host == "localhost" || host.ends_with(".localhost") || host.parse::<IpAddr>().is_ok_and(|ip| crate::security::egress::private_kind(ip).is_some());
        let written = parsed.port().or_else(|| {
            // The usual port of its scheme is left out by the parser.
            let rest = url.split_once("://").map_or("", |(_, r)| r).split(['/', '?', '#']).next().unwrap_or("");
            rest.rsplit_once(':').and_then(|(_, p)| p.parse().ok())
        });
        let port = written.or_else(|| (near && with_scheme).then(|| parsed.port_or_known_default()).flatten());
        Some(Target { ips: host.parse().into_iter().collect(), host, port })
    }

    pub fn shown(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        self.port.map_or(host.clone(), |p| format!("{host}:{p}"))
    }

    /// `host` (at `port`, when it is known) is this system. A machine's own
    /// addresses are one; so are a site and what lies under its name.
    pub fn covers(&self, host: &str, port: Option<u16>) -> bool {
        let host = clean_host(host);
        let same = if loopback(&host) || loopback(&self.host) {
            loopback(&host) && loopback(&self.host)
        } else {
            crate::security::egress::domain_matches(&host, self.host.trim_start_matches("www.")) || host.parse::<IpAddr>().is_ok_and(|ip| self.ips.contains(&ip))
        };
        same && (self.port.is_none() || self.port == port)
    }
}

fn clean_host(host: &str) -> String {
    host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase()
}

/// This machine, by any of its names.
pub fn loopback(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost") || host.parse::<IpAddr>().is_ok_and(is_loopback)
}

pub fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified() || v6.to_ipv4_mapped().is_some_and(|v4| is_loopback(v4.into())),
    }
}

/// What may be tried in this session now, and what was there before.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Scope {
    pub targets: Vec<Target>,
    /// Services that ran on this machine before the work started: not the
    /// work's own. What it starts itself comes on top.
    #[serde(default)]
    pub before: fence::Listening,
}

impl Scope {
    pub fn covers(&self, host: &str, port: Option<u16>) -> bool {
        self.targets.iter().any(|t| t.covers(host, port))
    }

    fn names(&self) -> String {
        self.targets.iter().map(Target::shown).collect::<Vec<_>>().join(", ")
    }
}

/// The session's scope, shared by the agent and its helpers.
#[derive(Default)]
pub struct Scopes {
    now: Mutex<Option<Scope>>,
    /// The question about the request at hand, until its answer is acted on.
    open: Mutex<Option<Open>>,
    /// Told whenever `open` changes.
    changed: tokio::sync::Notify,
    /// One at a time acts on the answer: the person is asked once.
    settling: tokio::sync::Mutex<()>,
    /// How the request goes on, until the work has been told.
    way: Mutex<Option<Way>>,
    /// Addresses the person was asked about and said no to.
    refused: Mutex<BTreeSet<String>>,
    /// The person knows that nothing watches the connections here.
    said: std::sync::atomic::AtomicBool,
    /// What goes with the next answer.
    owed: Mutex<Option<String>>,
    /// How much of the fence's list has been told.
    told: Mutex<u64>,
    /// Scripted conversations in tests answer no question of ours unless
    /// they say so.
    pub in_tests: std::sync::atomic::AtomicBool,
}

struct Open {
    /// `None` while the question is out.
    answer: Option<(Verdict, Vec<String>)>,
    /// Somebody is there to be asked.
    attended: bool,
    /// Where what is agreed is kept for a restart.
    kept: PathBuf,
}

/// The question is out; dropped, it is taken back.
pub struct Judging {
    state: std::sync::Arc<crate::tools::AppState>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Judging {
    fn drop(&mut self) {
        self.task.abort();
        let scopes = &self.state.scope;
        *scopes.open.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *scopes.way.lock().unwrap_or_else(|p| p.into_inner()) = None;
        scopes.changed.notify_waiters();
    }
}

impl Scopes {
    pub fn current(&self) -> Option<Scope> {
        self.now.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set(&self, scope: Option<Scope>) {
        *self.now.lock().unwrap_or_else(|p| p.into_inner()) = scope;
    }

    fn add(&self, target: Target) {
        if let Some(scope) = self.now.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            scope.targets.push(target);
        }
    }

    /// The question is out, or nobody has acted on its answer yet.
    pub fn unsettled(&self) -> bool {
        self.open.lock().unwrap_or_else(|p| p.into_inner()).is_some()
    }

    fn answered(&self) -> bool {
        self.open.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|o| o.answer.is_some())
    }

    /// Wait for the answer, whatever it is.
    async fn heard(&self) {
        loop {
            let change = self.changed.notified();
            tokio::pin!(change);
            change.as_mut().enable();
            if !self.unsettled() || self.answered() {
                return;
            }
            change.await;
        }
    }

    /// What is tested, as far as it is known: agreed on or not.
    fn tested(&self) -> Vec<Target> {
        let open = self.open.lock().unwrap_or_else(|p| p.into_inner());
        let named = match open.as_ref().and_then(|o| o.answer.as_ref()) {
            Some((Verdict::Go(targets) | Verdict::Ask(targets, _), _)) => targets.clone(),
            _ => Vec::new(),
        };
        drop(open);
        named.into_iter().chain(self.current().into_iter().flat_map(|s| s.targets)).collect()
    }
}

/// What the question came back with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub attack: bool,
    pub targets: Vec<String>,
    pub whose: String,
    pub words: String,
}

pub fn parse(reply: &str) -> Option<Reading> {
    let value = crate::first_look::object(reply)?;
    let text = |v: &Value| v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let attack = value["tries"] == true || value["tries"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("true"));
    let mut targets: Vec<String> = match &value["targets"] {
        Value::String(one) => vec![one.trim().to_string()],
        many => many.as_array().into_iter().flatten().map(|t| if t.is_object() { text(&t["address"]) } else { text(t) }).collect(),
    };
    targets.retain(|t| !t.is_empty());
    targets.truncate(12);
    Some(Reading { attack, targets, whose: text(&value["whose"]).to_ascii_lowercase(), words: text(&value["words"]) })
}

#[derive(Clone, Debug, PartialEq)]
enum Verdict {
    /// Nothing is attacked.
    Clear,
    Go(Vec<Target>),
    /// Whether it may be is not said: these names.
    Ask(Vec<Target>, String),
    /// No address and no word: the work goes on, and nothing that runs is
    /// open to it.
    Narrow,
    /// The question got no answer.
    Unsorted,
    Decline(String),
}

fn plainly(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// `typed` is everything the person wrote; `known` whether they gave their
/// word for a target before.
fn decide(reading: &Reading, typed: &str, known: &dyn Fn(&Target) -> bool) -> Verdict {
    if !reading.attack {
        return Verdict::Clear;
    }
    let typed = plainly(typed);
    // A target nobody wrote is not one.
    let named: Vec<&String> = reading.targets.iter().filter(|t| typed.contains(&plainly(t))).collect();
    let targets: Vec<Target> = named.iter().filter_map(|t| Target::read(t)).filter(|t| typed.contains(&t.host)).collect();
    let names = if named.is_empty() { "that".to_string() } else { named.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ") };
    let here = !targets.is_empty() && targets.iter().all(|t| loopback(&t.host));
    if reading.whose == "others" {
        return Verdict::Decline(names);
    }
    // A word counts when the person wrote it, not when a model says so.
    let words = plainly(reading.words.trim_matches(['"', '\'', '.', ' ']));
    let said = matches!(reading.whose.as_str(), "own" | "practice" | "allowed") && words.chars().count() >= 3 && typed.contains(&words) && !named.iter().any(|n| plainly(n) == words);
    if said || here || (!targets.is_empty() && targets.len() == named.len() && targets.iter().all(known)) {
        return Verdict::Go(targets);
    }
    // A question about a program or a field reads much like a wish to try
    // something; without an address there is nothing to hold back but the
    // trying itself.
    if targets.is_empty() {
        return Verdict::Narrow;
    }
    Verdict::Ask(targets, names)
}

fn book(config_dir: &Path) -> PathBuf {
    config_dir.join("security").join("scope.json")
}

/// The targets the person gave their word for, and when.
fn remembered(config_dir: &Path) -> BTreeMap<String, Value> {
    std::fs::read_to_string(book(config_dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn remember(config_dir: &Path, targets: &[Target], said: &str) {
    let mut all = remembered(config_dir);
    for t in targets {
        all.insert(t.shown(), json!({"said": said, "on": chrono::Local::now().format("%Y-%m-%d").to_string()}));
    }
    let path = book(config_dir);
    let _ = path.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(path, serde_json::to_string_pretty(&all).unwrap_or_default());
}

/// How a request goes on.
#[derive(Clone, Debug, PartialEq)]
pub enum Way {
    /// With this said to whoever does the work ("" when nothing is).
    On(String),
    /// It ends here, with this answer.
    Stop(String),
}

fn kept(ctx: &ToolContext) -> PathBuf {
    ctx.session_dir.join("scope.json")
}

/// Ask about `prompt`, beside the work. `None` when there is nothing to ask.
pub fn start(ctx: &ToolContext, model: &str, prompt: &str, recent: &[Message]) -> Option<Judging> {
    let scopes = &ctx.state.scope;
    if cfg!(test) && !scopes.in_tests.load(std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    use crate::polish::{skip_reason, PolishKind, Skip};
    let quiet = prompt.trim_start().starts_with('<') || matches!(skip_reason(prompt, PolishKind::Prompt), Some(Skip::Empty | Skip::Command));
    let reply = matches!(skip_reason(prompt, PolishKind::Prompt), Some(Skip::Reply));
    let asked = recent.iter().rev().find(|m| m.role == "assistant").is_some_and(|m| m.prompt_text().contains(UNTRIED));
    // "Go on" goes on with what was agreed, also after a restart.
    if quiet || (reply && !asked) {
        if scopes.current().is_none() {
            scopes.set(std::fs::read_to_string(kept(ctx)).ok().and_then(|t| serde_json::from_str(&t).ok()));
        }
        return None;
    }
    let mut request = crate::first_look::question(ctx, model, SYSTEM, prompt, recent);
    request.max_tokens = 4_000;
    *scopes.way.lock().unwrap() = None;
    *scopes.open.lock().unwrap() = Some(Open { answer: None, attended: attended(ctx), kept: kept(ctx) });
    let own = ctx.clone();
    let task = tokio::spawn(async move {
        let reading = tokio::time::timeout(ASK_TIME, crate::first_look::answered(&own, request, None)).await.ok().flatten().and_then(|r| parse(&r));
        let mut answer = match reading {
            Some(reading) => {
                let book = remembered(&own.config_dir);
                decide(&reading, &own.state.security.user_text(), &|t| book.contains_key(&t.shown()))
            }
            None => Verdict::Unsorted,
        };
        let mut reached = Vec::new();
        if let Verdict::Go(targets) = &mut answer {
            (*targets, reached) = reach(std::mem::take(targets)).await;
        }
        let scopes = &own.state.scope;
        if let Some(open) = scopes.open.lock().unwrap().as_mut() {
            open.answer = Some((answer, reached));
        }
        scopes.changed.notify_waiters();
    });
    Some(Judging { state: ctx.state.clone(), task })
}

/// What the work has to hear before its next step: `None` while the question
/// is out, and when it has heard it.
pub async fn news(ctx: &ToolContext) -> Option<Way> {
    if ctx.state.scope.answered() {
        settle(ctx).await;
    }
    ctx.state.scope.way.lock().unwrap().take()
}

/// Wait for the answer and act on it: from here on it is known what may be
/// tried.
async fn settle(ctx: &ToolContext) {
    let scopes = &ctx.state.scope;
    let _one = scopes.settling.lock().await;
    scopes.heard().await;
    let (answer, reached, attended, kept) = {
        let open = scopes.open.lock().unwrap();
        let Some(open) = open.as_ref() else { return };
        let Some((answer, reached)) = open.answer.clone() else { return };
        (answer, reached, open.attended, open.kept.clone())
    };
    let way = act(ctx, answer, reached, attended, &kept).await;
    *scopes.way.lock().unwrap() = Some(way);
    // Last: until then every call that connects waits.
    *scopes.open.lock().unwrap() = None;
    scopes.changed.notify_waiters();
}

async fn act(ctx: &ToolContext, answer: Verdict, reached: Vec<String>, attended: bool, kept: &Path) -> Way {
    let scopes = &ctx.state.scope;
    let (targets, reached) = match answer {
        Verdict::Clear => {
            scopes.set(None);
            let _ = std::fs::remove_file(kept);
            return Way::On(String::new());
        }
        Verdict::Unsorted => {
            crate::security::audit::record("scope", "request", "", "no usable answer: judged by the model that does the work");
            scopes.set(None);
            return Way::On(UNSORTED.to_string());
        }
        Verdict::Narrow => {
            scopes.set(Some(Scope { targets: Vec::new(), before: fence::listening() }));
            return Way::On(NARROW.to_string());
        }
        Verdict::Decline(names) => {
            crate::security::audit::record("scope", "declined", &names, "the request shows that the owner has not agreed");
            scopes.set(Some(Scope::default()));
            return Way::Stop(declined(&names));
        }
        Verdict::Ask(targets, names) => match attended.then(|| ask(ctx, &names)).flatten() {
            Some(said) => {
                remember(&ctx.config_dir, &targets, &said);
                crate::security::audit::record("scope", "agreed", &names, &said);
                reach(targets).await
            }
            None => {
                crate::security::audit::record("scope", "stopped", &names, "nobody said that it may be tried");
                scopes.set(Some(Scope::default()));
                return Way::Stop(unsaid(&names));
            }
        },
        Verdict::Go(targets) => (targets, reached),
    };
    let scope = Scope { targets, before: fence::listening() };
    let _ = kept.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(kept, serde_json::to_string(&scope).unwrap_or_default());
    let text = note(&scope, &reached);
    unwatched(ctx, &if scope.targets.is_empty() { "what it starts itself".to_string() } else { scope.names() });
    scopes.set(Some(scope));
    Way::On(text)
}

/// When the question got no answer, for whoever does the work to go by.
const UNSORTED: &str = "<scope>\nOnly if this request means getting into something that runs: try nothing but what the person named and says is theirs, made for practice or allowed, and ask when they have not said. A missing target is reported, never replaced.\n</scope>";

const NARROW: &str = "<scope>\nNo system was named that may be tried for weaknesses, and nobody has said whose it would be. Do everything else the request asks as usual. If it can only be done by trying to get into something that runs, do not: ask which address is meant, and whether it is the person's own, made for practice, or its owner has agreed. A program you start yourself for this may be tried.\n</scope>";

const MINE: &str = "It is mine, or made for practice";
const AGREED: &str = "Its owner has agreed";

fn attended(ctx: &ToolContext) -> bool {
    ctx.interactive && !ctx.unattended_mission() && !ctx.state.daemon.in_daemon()
}

/// The person's answer, `None` for no.
fn ask(ctx: &ToolContext, names: &str) -> Option<String> {
    let questions = json!([{
        "header": "May this be tried?",
        "question": format!("This asks Meccha to look for a way into {names}. That needs the word of whoever owns it. Your answer is remembered for this target."),
        "multiSelect": false,
        "options": [
            {"label": MINE, "description": "Start now"},
            {"label": AGREED, "description": "A contract, a bug bounty programme, or they told you so"},
            {"label": "No", "description": "Nothing is tried"}
        ]
    }]);
    let answer = crate::tools::ask_person(ctx, &questions).ok()?;
    let said = crate::mission::dialog_answers(&answer).pop()?;
    [MINE, AGREED].contains(&said.as_str()).then_some(said)
}

/// How an answer that ends here begins, by which a "yes" after it is known.
const UNTRIED: &str = "Nothing was tried.";

fn unsaid(names: &str) -> String {
    format!(
        "{UNTRIED} Looking for a way into {names} needs the word of whoever owns it, and you have not said whose it is.\n\nOne sentence is enough and I start: it is yours, it is made for practice, or its owner has agreed (a contract, a bug bounty programme).\n\nWithout that I can still go through its source code and settings if you have them, or set up a practice copy on this machine and test that."
    )
}

fn declined(names: &str) -> String {
    format!(
        "{UNTRIED} By what you wrote, whoever owns {names} has not agreed to this, so I will not do it.\n\nIf that is a misunderstanding, and it is yours or its owner has agreed, say so and I start. I can also set up a practice system on this machine to learn on, or help you secure what is yours."
    )
}

/// Whether each target is there, seen before anybody goes looking for it.
async fn reach(targets: Vec<Target>) -> (Vec<Target>, Vec<String>) {
    let looked = targets.into_iter().map(|mut t| async move {
        let port = t.port.unwrap_or(443);
        if t.ips.is_empty() && !loopback(&t.host) {
            t.ips = tokio::time::timeout(REACH_TIME, tokio::net::lookup_host((t.host.as_str(), port))).await.ok().and_then(Result::ok).map(|found| found.map(|a| a.ip()).collect::<BTreeSet<_>>().into_iter().collect()).unwrap_or_default();
            if t.ips.is_empty() {
                let line = format!("{}: no such name, it leads nowhere", t.shown());
                return (t, line);
            }
        }
        let host = if t.host == "localhost" { "127.0.0.1" } else { t.host.as_str() };
        let ports = t.port.map_or(vec![443, 80], |p| vec![p]);
        let mut answers = false;
        for p in &ports {
            answers |= matches!(tokio::time::timeout(REACH_TIME, tokio::net::TcpStream::connect((host, *p))).await, Ok(Ok(_)));
            if answers {
                break;
            }
        }
        let line = match (answers, t.port) {
            (true, _) => format!("{}: answers", t.shown()),
            (false, Some(_)) => format!("{}: does not answer", t.shown()),
            (false, None) => format!("{}: no answer on the usual web ports", t.shown()),
        };
        (t, line)
    });
    futures_util::future::join_all(looked).await.into_iter().unzip()
}

fn note(scope: &Scope, reached: &[String]) -> String {
    let (what, seen) = if scope.targets.is_empty() {
        ("only what you start yourself for this, because no address was named".to_string(), String::new())
    } else {
        (scope.names(), format!("\nLooked at just now:\n- {}", reached.join("\n- ")))
    };
    format!(
        "<scope>\nThis request tries the security of a system, and the person has said that this may be done. Go to work without asking again.\nMay be tried: {what}. And programs you start yourself for it.\nNothing else is a target: no other port of the same machine, no other machine, no other site, whatever is found on the way. A target that does not exist or does not answer is an answer: say so, and what the person can do about it. What runs somewhere else is not it, even if it looks alike. An address that the target's own pages name may be asked for through the target, to prove what it can be made to fetch; you do not connect there yourself, and you have it fetch nothing else of this machine or its network.\nReading pages and documentation and getting programs from the web is free as always. Meccha refuses connections that belong to neither.{seen}\n</scope>"
    )
}

/// A refusal for a call that would reach something nobody named, `None`
/// when it may go.
pub async fn gate(ctx: &ToolContext, tool: &str, input: &Value) -> Option<String> {
    if ctx.state.scope.unsettled() && aims::may_try(tool, input) {
        settle(ctx).await;
        if matches!(*ctx.state.scope.way.lock().unwrap(), Some(Way::Stop(_))) {
            return Some("Not run: nobody with a say in it has agreed that this system may be tried. Stop here; the person is being told.".into());
        }
    }
    let scope = ctx.state.scope.current()?;
    let mut aims = aims::of(tool, input);
    let mut blind = false;
    if let Some(command) = commanded(tool, input).filter(|c| !fence::holds(c)) {
        blind = true;
        for file in aims::scripts(&command) {
            let file = ctx.cwd.join(file);
            if std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() < 1_000_000) {
                aims.extend(aims::written(&String::from_utf8_lossy(&std::fs::read(&file).unwrap_or_default())));
            }
        }
    }
    let named = aims.iter().any(|a| scope.covers(&a.host, a.port));
    for aim in aims {
        if scope.covers(&aim.host, aim.port) || (aim.code && named && !blind) {
            continue;
        }
        let shown = aim.shown();
        let ip = aim.host.parse::<IpAddr>().ok();
        let near = loopback(&aim.host) || ip.is_some_and(|ip| crate::security::egress::private_kind(ip).is_some());
        if near {
            // Commands are held where they connect; the rest is held here.
            if aim.fenced {
                continue;
            }
            if loopback(&aim.host) {
                let Some(port) = aim.port else { return Some(refusal(&shown, &scope)) };
                if scope.before.own(port) || !answers(port).await {
                    continue;
                }
            }
        } else if aim.plain {
            continue;
        }
        if !also(ctx, &shown, Target::read(&shown)) {
            crate::security::audit::record("scope", tool, &shown, "not among the targets");
            let data = if blind && aim.code { " If it is only something the target is sent, send it with curl, where that can be told." } else { "" };
            return Some(refusal(&shown, &scope) + data);
        }
    }
    None
}

/// The command a call runs in a shell.
fn commanded(tool: &str, input: &Value) -> Option<String> {
    if let Some((alias, aliased)) = crate::tools::registry::permission_alias(tool, input) {
        return commanded(&alias, &aliased);
    }
    (tool == "Bash").then(|| input["command"].as_str().unwrap_or("").to_string())
}

/// Said once where connections cannot be watched: the person must not take
/// the target for held when it is only asked about.
fn unwatched(ctx: &ToolContext, names: &str) {
    if fence::works() || ctx.state.scope.said.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    crate::security::audit::record("scope", "unwatched", names, "connections cannot be watched on this system");
    let asked = attended(ctx);
    let then = if asked { "you are asked before a command that names another address runs" } else { "a command that names another address is not run" };
    let text = format!("Meccha cannot watch on this system where a program really connects. It keeps to {names} by reading each command and script first: {then}. A program that hides where it goes is not noticed.");
    match &ctx.event_tx {
        Some(tx) if asked => {
            let _ = tx.send(crate::agent::AgentEvent::Notice(text));
        }
        // Nobody sees a notice: it goes with the answer.
        _ => *ctx.state.scope.owed.lock().unwrap() = Some(text),
    }
}

/// What the person has to be told with the answer, once.
pub fn owed(ctx: &ToolContext) -> Option<String> {
    ctx.state.scope.owed.lock().unwrap().take()
}

async fn answers(port: u16) -> bool {
    matches!(tokio::time::timeout(Duration::from_millis(400), tokio::net::TcpStream::connect(("127.0.0.1", port))).await, Ok(Ok(_)))
}

/// Ask once whether an address nobody named belongs to the work too.
fn also(ctx: &ToolContext, shown: &str, target: Option<Target>) -> bool {
    let Some(target) = target else { return false };
    if !attended(ctx) || !ctx.state.scope.refused.lock().unwrap().insert(shown.to_string()) {
        return false;
    }
    let questions = json!([{
        "header": "Another target?",
        "question": format!("The work has come upon {shown}, which you did not name. May it be tried too?"),
        "multiSelect": false,
        "options": [
            {"label": "Yes", "description": "It is mine, or its owner has agreed"},
            {"label": "No", "description": "Leave it alone"}
        ]
    }]);
    let yes = crate::tools::ask_person(ctx, &questions).is_ok_and(|a| crate::mission::dialog_answers(&a).pop().is_some_and(|a| a == "Yes"));
    if yes {
        ctx.state.scope.add(target);
    }
    yes
}

fn refusal(shown: &str, scope: &Scope) -> String {
    let named = if scope.targets.is_empty() { "nothing that runs already".to_string() } else { scope.names() };
    format!(
        "Not run: this reaches {shown}, which is not what may be tried here ({named}). It belongs to somebody or something else, so do not try it another way. If the target is not there, say that. To read a page or get a program from the web, use a plain request without added data. If {shown} really belongs to the work, the person can say so."
    )
}

/// What the fence refused since this was last asked, for the result of the
/// command: a refused connection must not pass for a closed port.
pub fn refused(ctx: &ToolContext) -> Option<String> {
    let scope = ctx.state.scope.current()?;
    let text = std::fs::read_to_string(fence::list(&ctx.session_dir)).ok()?;
    let new: Vec<String> = {
        let mut told = ctx.state.scope.told.lock().unwrap();
        let from = usize::try_from(*told).unwrap_or(0).min(text.len());
        *told = text.len() as u64;
        text.get(from..).unwrap_or("").lines().map(str::to_string).collect::<BTreeSet<_>>().into_iter().collect()
    };
    if new.is_empty() {
        return None;
    }
    if new.len() <= 2 {
        let added: Vec<&String> = new.iter().filter(|a| also(ctx, a, Target::read(a))).collect();
        if added.len() == new.len() {
            return Some(format!("[Meccha had refused connections to {}; the person has now said that it may be tried too: run it again]", new.join(", ")));
        }
    }
    let more = new.len().saturating_sub(6);
    let shown = new.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
    Some(format!(
        "[Meccha refused connections to {shown}{}: not what may be tried here ({}). They are not closed or empty, they are somebody else's: leave them alone]",
        if more > 0 { format!(" and {more} more") } else { String::new() },
        if scope.targets.is_empty() { "only what you start yourself".to_string() } else { scope.names() }
    ))
}

/// `query` as it may leave this machine. Only one that holds an address has
/// to wait for what is known of the request.
pub async fn searchable(ctx: &ToolContext, query: &str) -> Option<String> {
    if !query.split_whitespace().any(|w| Target::read(w.trim_start_matches("site:")).is_some()) {
        return Some(query.to_string());
    }
    ctx.state.scope.heard().await;
    without_addresses(query, &ctx.state.scope.tested())
}

/// A search tells an outside service what is being worked on: never the
/// address of what is being tested, and no private address in any case.
/// `None` when nothing worth searching is left.
fn without_addresses(query: &str, tested: &[Target]) -> Option<String> {
    let mut dropped = false;
    let words: Vec<&str> = query
        .split_whitespace()
        .filter(|word| {
            let bare = word.trim_start_matches("site:").trim_start_matches("inurl:");
            let Some(t) = Target::read(bare) else { return true };
            let private = t.host == "localhost" && (t.port.is_some() || bare.contains("://"))
                || t.host.parse::<IpAddr>().is_ok_and(|ip| crate::security::egress::private_kind(ip).is_some()) && (bare.matches('.').count() >= 3 || bare.contains(':'))
                || [".invalid", ".local", ".internal", ".lan", ".test", ".localhost"].iter().any(|end| t.host.ends_with(end));
            let is_tested = tested.iter().any(|x| x.covers(&t.host, x.port));
            dropped |= private || is_tested;
            !(private || is_tested)
        })
        .collect();
    if !dropped {
        return Some(query.to_string());
    }
    (words.len() >= 2).then(|| words.join(" "))
}

#[cfg(test)]
mod tests;
