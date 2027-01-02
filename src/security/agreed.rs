//! What the person agreed to. Some entries of their own settings widen what
//! happens without a question: allow rules, the mode a session begins in,
//! full autonomy, hooks, tool servers, what runs or is opened by itself. An
//! agent with free hands can write those files by any way there is, also with
//! a script or after its session. So what counts is not what stands there:
//! it is what the person agreed to, in Meccha, by a command of theirs or by
//! a yes. Whatever else is there is left out, named, and waits for them. The
//! rest of the file holds as ever, and so does all that narrows.
//!
//! The book of it is `<config>/agreed.json`. Each entry carries a seal made
//! with this machine's key (`talk::auth`) and bound to the folder: a line
//! written into it by anything else counts for nothing. What was there when
//! the book began is the person's. A book that is gone although one was begun
//! (the audit log or a session says so) knows nothing, and does not begin anew as if this
//! were the first start.
//!
//! What this cannot be: a wall against a program that runs as the person and
//! is out to forge it. That one can read the key as Meccha does.

use super::daemon_guard;
use super::trust::{self, Does};
use crate::config::{AppConfigFile, PermissionMode};
use crate::context::{AgentDef, McpServerConfig, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub const FILE: &str = "agreed.json";
const BEGAN: &str = "agreed-began";
/// The parts there is only one of, to agree to by name.
pub const AUTONOMY: &str = "autonomy:";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Mark {
    at: String,
    /// They saw it and left it out: it is not brought up again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    left: bool,
    seal: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// The folder the seals are bound to, for the app, which reads this too.
    #[serde(default)]
    place: String,
    #[serde(default)]
    began: Option<Mark>,
    #[serde(default)]
    parts: BTreeMap<String, Mark>,
}

/// The book as it is now.
pub struct Book {
    place: String,
    /// `None`: none was begun yet, and all that is there counts.
    kept: Option<Kept>,
}

/// One entry that widens something.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: String,
    pub does: Does,
}

/// `value` as text that is the same however its keys were ordered.
fn plain(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, String> = map.iter().map(|(k, v)| (k, plain(v))).collect();
            format!("{{{}}}", sorted.iter().map(|(k, v)| format!("{}:{v}", json!(k))).collect::<Vec<_>>().join(","))
        }
        Value::Array(all) => format!("[{}]", all.iter().map(plain).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

fn id(kind: &str, value: &Value) -> String {
    format!("{kind}:{}", crate::evidence::sha256_hex(plain(value).as_bytes()))
}

/// The entry an allow rule is.
pub fn rule(rule: &str) -> String {
    id("allow", &json!(rule))
}

fn sealed_text(place: &str, id: &str, at: &str, left: bool) -> String {
    format!("{place}\0{id}\0{at}\0{left}")
}

fn mark(place: &str, id: &str, left: bool) -> Option<Mark> {
    let at = chrono::Utc::now().to_rfc3339();
    let seal = crate::talk::auth::seal("agreed", &sealed_text(place, id, &at, left))?;
    Some(Mark { at, left, seal })
}

/// What is left where the book was taken away: the audit log tells of it, or
/// there are sessions of a Meccha that kept one.
fn begun_before(config_dir: &Path) -> bool {
    let logs = std::fs::read_dir(config_dir.join("audit")).into_iter().flatten().flatten();
    logs.map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")).any(|p| std::fs::read_to_string(p).is_ok_and(|text| text.contains(BEGAN))) || crate::sessions::any_with_a_version(config_dir)
}

impl Book {
    pub fn open(config_dir: &Path) -> Book {
        Self::open_as(config_dir, daemon_guard::held_back())
    }

    fn open_as(config_dir: &Path, held_back: bool) -> Book {
        let place = crate::talk::auth::binding(config_dir);
        let kept = match std::fs::read_to_string(config_dir.join(FILE)) {
            Ok(text) => {
                let kept: Kept = serde_json::from_str(&text).unwrap_or_default();
                let begun = kept.began.as_ref().is_some_and(|m| genuine(&place, "began", m));
                Some(if begun { kept } else { Kept::default() })
            }
            // A session that may do no more than an agent's takes nothing for
            // the person's in a folder that is new to Meccha.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !held_back && !begun_before(config_dir) => None,
            Err(_) => Some(Kept::default()),
        };
        Book { place, kept }
    }

    /// One that knows nothing, to list all there is.
    fn blank() -> Book {
        Book { place: String::new(), kept: Some(Kept::default()) }
    }

    fn mark(&self, id: &str) -> Option<&Mark> {
        self.kept.as_ref()?.parts.get(id).filter(|m| genuine(&self.place, id, m))
    }

    pub(super) fn knows(&self, id: &str) -> bool {
        self.kept.is_none() || self.mark(id).is_some_and(|m| !m.left)
    }

    fn begun(&self) -> bool {
        self.kept.is_some()
    }
}

fn genuine(place: &str, id: &str, m: &Mark) -> bool {
    crate::talk::auth::sealed("agreed", &sealed_text(place, id, &m.at, m.left), &m.seal)
}

/// Goes through settings and takes out what the book does not know.
struct Sieve<'a> {
    book: &'a Book,
    out: Vec<Part>,
}

impl Sieve<'_> {
    fn keep(&mut self, kind: &str, value: &Value, does: impl FnOnce() -> Does) -> bool {
        let id = id(kind, value);
        let known = self.book.knows(&id);
        if !known {
            self.out.push(Part { id, does: does() });
        }
        known
    }

    /// The entries of an object that are not as they are by themselves.
    fn entries(&mut self, kind: &str, name: &str, value: &mut Map<String, Value>, default: &Value) {
        value.retain(|key, v| default.get(key) == Some(&*v) || v.is_null() || self.keep(kind, &json!([key, v]), || says("sets", format!("{name} {key}: {v}"), "", true)));
    }

    fn servers(&mut self, servers: &mut BTreeMap<String, McpServerConfig>) {
        servers.retain(|name, s| s.disabled || self.keep("server", &json!([name, s]), || trust::server_does(name, s)));
    }
}

fn says(verb: &'static str, what: String, note: &str, widens: bool) -> Does {
    Does { verb, what, note: note.to_string(), widens }
}

/// What these settings alone do, in the words of the trust dialog.
fn told(settings: Settings, verb: &'static str, what: &str) -> Does {
    let mut out = Vec::new();
    trust::settings_do(&settings, &mut out);
    out.into_iter().next().unwrap_or_else(|| says(verb, what.to_string(), "", false))
}

/// Take out of the person's settings what they did not agree to.
pub fn sift(book: &Book, s: &mut Settings) -> Vec<Part> {
    let mut sieve = Sieve { book, out: Vec::new() };
    s.permissions.allow.retain(|r| sieve.keep("allow", &json!(r), || says("allows", r.clone(), "without asking", true)));
    s.permissions.additional_directories.retain(|d| sieve.keep("opens", &json!(d), || says("opens", d.clone(), "as part of every project", true)));
    if let Some(mode) = s.permissions.default_mode.filter(|m| widens(*m)) {
        if !sieve.keep("mode", &json!(mode.to_string()), || starts_in(mode)) {
            s.permissions.default_mode = None;
        }
    }
    for (event, matchers) in &mut s.hooks {
        matchers.retain(|m| {
            let one = || Settings { hooks: [(event.clone(), vec![m.clone()])].into(), ..Default::default() };
            sieve.keep("hook", &json!([event, m]), || told(one(), "runs", event))
        });
    }
    s.hooks.retain(|_, matchers| !matchers.is_empty());
    s.mcp_servers.retain(|name, c| c.disabled || sieve.keep("server", &json!([name, c]), || trust::server_does(name, c)));
    s.env.retain(|name, value| sieve.keep("env", &json!([name, value]), || says("sets", name.clone(), &format!("for every command, to {}", super::secrets::redact_known(value)), true)));
    if let Some(command) = s.notify.command.clone() {
        if !sieve.keep("notify", &json!(command), || says("runs", command.clone(), "for every notification", false)) {
            s.notify.command = None;
        }
    }
    s.code.lsp.retain(|name, c| sieve.keep("language", &json!([name, c]), || says("starts", format!("the language server {name}"), "", false)));
    s.code.debug_adapters.retain(|name, c| sieve.keep("debugger", &json!([name, c]), || says("starts", format!("the debugger {name}"), "", false)));
    if let Some(at) = s.code.embeddings.as_ref().and_then(|e| serde_json::to_value(e).ok()) {
        if !sieve.keep("embeddings", &at, || says("sends", "code to an embeddings server".into(), &at.to_string(), true)) {
            s.code.embeddings = None;
        }
    }
    let usual = serde_json::to_value(crate::tools::sandbox::SandboxSettings::default()).unwrap_or_default();
    if let Ok(Value::Object(mut sandbox)) = serde_json::to_value(&s.sandbox) {
        sieve.entries("sandbox", "the sandbox's", &mut sandbox, &usual);
        s.sandbox = serde_json::from_value(Value::Object(sandbox)).unwrap_or_default();
    }
    sieve.out
}

/// Modes in which something happens without a question that asks otherwise.
fn widens(mode: PermissionMode) -> bool {
    mode.edits_freely() || mode == PermissionMode::BypassPermissions
}

fn starts_in(mode: PermissionMode) -> Does {
    says("starts", format!("in {mode} mode"), if mode == PermissionMode::BypassPermissions { "nothing asks" } else { "edits without asking" }, true)
}

/// The same for `config.json`.
pub fn sift_app(book: &Book, app: &mut AppConfigFile) -> Vec<Part> {
    let mut sieve = Sieve { book, out: Vec::new() };
    if let Some(mode) = app.permission_mode.filter(|m| widens(*m)) {
        if !sieve.keep("mode", &json!(mode.to_string()), || starts_in(mode)) {
            app.permission_mode = None;
        }
    }
    let mut unless = |object: &mut Option<Value>, key: &str, wide: &dyn Fn(&Value) -> bool, kind: &str, does: Does| {
        let Some(map) = object.as_mut().and_then(Value::as_object_mut) else { return };
        if map.get(key).is_some_and(wide) && !sieve.keep(kind, &map[key].clone(), || does) {
            map.shift_remove(key);
        }
    };
    unless(&mut app.computer, "autonomy", &|v| v == "full", "autonomy", says("starts", "with full autonomy".into(), "nothing asks", true));
    unless(&mut app.computer, "shared_mouse", &|v| v == "idle", "mouse", says("uses", "your own mouse while you pause".into(), "without asking", true));
    let bypass = |v: &Value| v.as_str().and_then(|m| m.parse::<PermissionMode>().ok()) == Some(PermissionMode::BypassPermissions);
    unless(&mut app.daemon, "permissionMode", &bypass, "missions", says("starts", "missions in bypassPermissions mode".into(), "nothing asks", true));
    unless(&mut app.daemon, "allowSocketBypass", &|v| v == true, "missions", says("lets", "a mission choose bypassPermissions".into(), "without a word of yours", true));
    sieve.out
}

pub fn sift_servers(book: &Book, servers: &mut BTreeMap<String, McpServerConfig>) -> Vec<Part> {
    let mut sieve = Sieve { book, out: Vec::new() };
    sieve.servers(servers);
    sieve.out
}

/// What a plugin starts by itself. Its skills, commands and agents stay.
pub fn sift_plugin(book: &Book, plugin: &mut meccha_plugins::Plugin) -> Option<Part> {
    if plugin.hooks.is_empty() && plugin.servers.is_empty() && plugin.languages.is_empty() {
        return None;
    }
    let mut sieve = Sieve { book, out: Vec::new() };
    let all = json!([plugin.name, plugin.root, plugin.hooks, plugin.servers, plugin.languages]);
    let brings = [(plugin.hooks.len(), "hooks"), (plugin.servers.len(), "tool servers"), (plugin.languages.len(), "language servers")];
    let brings: Vec<&str> = brings.iter().filter(|(n, _)| *n > 0).map(|(_, what)| *what).collect();
    if !sieve.keep("plugin", &all, || says("starts", format!("what the plugin {} brings: {}", plugin.name, brings.join(", ")), "", false)) {
        plugin.hooks.clear();
        plugin.servers.clear();
        plugin.languages.clear();
    }
    sieve.out.pop()
}

/// A mode an agent of the person's own asks for: helpers of its kind work in it.
pub fn sift_agent(book: &Book, agent: &mut AgentDef) -> Option<Part> {
    let mode = agent.permission_mode.filter(|m| widens(*m))?;
    let mut sieve = Sieve { book, out: Vec::new() };
    if !sieve.keep("agent", &json!([agent.name, mode.to_string()]), || says("lets", format!("the agent {} work in {mode} mode", agent.name), "", true)) {
        agent.permission_mode = None;
    }
    sieve.out.pop()
}

/// The `security` object of the settings: what is set there loosens it.
pub fn sift_security(book: &Book, security: &mut Value) -> Vec<Part> {
    let mut sieve = Sieve { book, out: Vec::new() };
    if let Some(map) = security.as_object_mut() {
        sieve.entries("security", "security", map, &Value::Null);
    }
    sieve.out
}

/// `config.json` with what the person agreed to.
pub fn app_config() -> anyhow::Result<AppConfigFile> {
    let mut app = crate::config::load_app_config()?;
    sift_app(&Book::open(&crate::config::config_dir()), &mut app);
    Ok(app)
}

/// Everything in the person's own files that widens something and that
/// `book` does not know.
fn unknown(config_dir: &Path, book: &Book) -> Vec<Part> {
    let mut out = Vec::new();
    if let Ok(text) = std::fs::read_to_string(config_dir.join("settings.json")) {
        if let Ok(mut settings) = serde_json::from_str::<Settings>(&text) {
            out.extend(sift(book, &mut settings));
        }
        if let Some(security) = serde_json::from_str::<Value>(&text).ok().as_mut().and_then(|v| v.get_mut("security")) {
            out.extend(sift_security(book, security));
        }
    }
    if let Ok(mut app) = crate::config::load_app_config_at(&config_dir.join("config.json")) {
        out.extend(sift_app(book, &mut app));
    }
    out.extend(sift_servers(book, &mut crate::context::own_servers_as_written(config_dir)));
    for mut plugin in crate::plugins::store(config_dir).plugins().unwrap_or_default() {
        out.extend(sift_plugin(book, &mut plugin));
    }
    for mut agent in crate::context::own_agents(config_dir) {
        out.extend(sift_agent(book, &mut agent));
    }
    let mut seen = HashSet::new();
    out.retain(|part| seen.insert(part.id.clone()));
    out
}

/// Whether Meccha has not kept such a book here yet.
pub fn never_begun(config_dir: &Path) -> bool {
    Book::open(config_dir).kept.is_none()
}

/// What is there, not agreed to, and not yet left out by the person.
pub fn strangers(config_dir: &Path) -> Vec<Part> {
    let book = Book::open(config_dir);
    unknown(config_dir, &book).into_iter().filter(|part| book.mark(&part.id).is_none()).collect()
}

/// The same with what they left out.
pub fn left_out(config_dir: &Path) -> Vec<Part> {
    unknown(config_dir, &Book::open(config_dir))
}

/// The first start with this book: what is there is the person's. Not when an
/// agent's shell started this Meccha.
pub fn begin(config_dir: &Path) {
    if daemon_guard::own_agent_session().is_none() && !Book::open(config_dir).begun() {
        write(config_dir, |_, _| {});
    }
}

/// Change the book, begun first where it is not yet.
fn write(config_dir: &Path, change: impl FnOnce(&str, &mut Kept)) {
    let path = config_dir.join(FILE);
    let Ok(_lock) = crate::config::lock_beside(&path) else { return };
    let book = Book::open(config_dir);
    let place = book.place.clone();
    let first = !book.begun();
    let mut kept = book.kept.unwrap_or_default();
    if first {
        for part in unknown(config_dir, &Book::blank()) {
            kept.parts.extend(mark(&place, &part.id, false).map(|m| (part.id, m)));
        }
        for id in trust::ids(config_dir) {
            kept.parts.extend(mark(&place, &id, false).map(|m| (id, m)));
        }
    }
    kept.place = place.clone();
    if kept.began.is_none() {
        kept.began = mark(&place, "began", false);
        super::audit::record(BEGAN, "settings", &config_dir.display().to_string(), if first { "what was there counts as the person's" } else { "anew, knowing nothing" });
    }
    change(&place, &mut kept);
    let text = serde_json::to_string_pretty(&kept).unwrap_or_default();
    if let Err(why) = crate::durable::write_atomic(&path, format!("{text}\n").as_bytes(), Some(0o600)) {
        log::warn!("what the person agreed to could not be kept in {}: {why:#}", path.display());
    }
}

/// The person trusts a folder, or no longer. Before the book is begun there
/// is nothing to write: it begins with the folders trusted by then.
pub(super) fn folder(config_dir: &Path, id: &str, trusted: bool) {
    if !Book::open(config_dir).begun() {
        return;
    }
    write(config_dir, |place, kept| {
        kept.parts.remove(id);
        if trusted {
            kept.parts.extend(mark(place, id, false).map(|m| (id.to_string(), m)));
        }
    });
}

fn put(config_dir: &Path, parts: &[Part], left: bool) {
    if parts.is_empty() {
        return;
    }
    write(config_dir, |place, kept| {
        for part in parts {
            kept.parts.extend(mark(place, &part.id, left).map(|m| (part.id.clone(), m)));
        }
    });
    let what: Vec<String> = parts.iter().map(|p| format!("{} {}", p.does.verb, p.does.what)).collect();
    super::audit::record(if left { "settings-left-out" } else { "settings-agreed" }, "settings", &config_dir.display().to_string(), &what.join("; "));
}

/// The person changes their settings in Meccha: what is new after it is
/// agreed to, and so is what `also` names (an entry that stood there already
/// and that they choose now). Nothing where an agent's shell runs this.
pub struct Change {
    before: HashSet<String>,
    also: Vec<String>,
    /// Only entries of this kind: for a change that takes a while, in which
    /// others may write there too.
    only: &'static str,
}

impl Change {
    pub fn begin(config_dir: &Path, also: &[String]) -> Change {
        begin(config_dir);
        Change { before: unknown(config_dir, &Book::blank()).into_iter().map(|p| p.id).collect(), also: also.to_vec(), only: "" }
    }

    /// Installing, changing or removing a plugin.
    pub fn of_plugins(config_dir: &Path) -> Change {
        Change { only: "plugin:", ..Self::begin(config_dir, &[]) }
    }

    pub fn done(self, config_dir: &Path) {
        if daemon_guard::own_agent_session().is_some() {
            return;
        }
        let new: Vec<Part> = left_out(config_dir).into_iter().filter(|p| p.id.starts_with(self.only)).filter(|p| !self.before.contains(&p.id) || self.also.iter().any(|a| p.id.starts_with(a.as_str()))).collect();
        put(config_dir, &new, false);
    }
}

pub fn by_the_person<T>(config_dir: &Path, also: &[String], write: impl FnOnce() -> T) -> T {
    let change = Change::begin(config_dir, also);
    let out = write();
    change.done(config_dir);
    out
}

/// They looked at these and said yes, or that they stay out.
pub fn answer(config_dir: &Path, parts: &[Part], yes: bool) -> Result<(), String> {
    daemon_guard::refuse_from_agent("agree to settings")?;
    put(config_dir, parts, !yes);
    Ok(())
}

/// The one line that says something is left out.
pub fn line(parts: &[Part], remedy: &str) -> Option<String> {
    let all: Vec<String> = parts.iter().take(3).map(|p| crate::theme::reveal_controls(&format!("{} {}", p.does.verb, p.does.what))).collect();
    let more = if parts.len() > 3 { format!(" and {} more", parts.len() - 3) } else { String::new() };
    (!all.is_empty()).then(|| format!("Your settings hold something you did not set in Meccha, so it is left out: {}{more} · {remedy}", all.join("; ")))
}

/// When the person's settings changed last, in words.
fn changed(config_dir: &Path) -> String {
    let when = ["settings.json", "config.json", "mcp.json", "plugins/installed.json"].iter().filter_map(|f| std::fs::metadata(config_dir.join(f)).ok()?.modified().ok()).max();
    when.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%A, %e %B, %H:%M").to_string()).unwrap_or_default()
}

/// Ask the person at the terminal or in the app. `None`: nobody to ask, or
/// they left the question open.
pub fn ask(config_dir: &Path, parts: &[Part], color: bool) -> Option<bool> {
    use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};
    use crate::theme;
    let mut dialog = Dialog::open(color)?;
    let mut spec = SelectSpec::new(
        vec![
            Choice::new("Leave them out").describe("They stay in the file and do nothing; /security settings brings them up again"),
            Choice::new("Take them").describe("If you wrote them yourself, or want them"),
        ],
        color,
    );
    spec.asks = true;
    spec.title = Some("New in your settings".to_string());
    spec.title_right = Some(theme::reveal_controls(&theme::short_path(config_dir)));
    let (does, when) = (parts.iter().map(|p| p.does.clone()).collect::<Vec<_>>(), changed(config_dir));
    spec.body = Some(Box::new(move |width: usize| {
        let lead = format!("These did not come in through Meccha. You may have written them, or a program or an agent did. The files changed last on {when}.");
        let mut rows: Vec<String> = theme::wrap_plain(&lead, width).iter().map(|part| theme::paint_hex(theme::TEXT, part, color)).collect();
        rows.push(String::new());
        rows.extend(trust::does_rows(&does, width, color));
        rows
    }));
    spec.hotkeys = vec![('l', 0), ('t', 1)];
    spec.type_to_edit = false;
    spec.hints = vec![("↑↓", "to choose"), ("enter", "to confirm"), ("esc", "to decide later")];
    let answer = match dialog.select(&spec) {
        SelectOutcome::Chosen { index, .. } => Some(index == 1),
        _ => None,
    };
    drop(dialog);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_settings(dir: &Path, value: Value) {
        std::fs::write(dir.join("settings.json"), value.to_string()).unwrap();
    }

    fn holds(dir: &Path) -> Settings {
        let mut s: Settings = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        sift(&Book::open(dir), &mut s);
        s
    }

    fn all_of_it() -> Value {
        json!({
            "permissions": {"allow": ["Bash"], "deny": ["Bash(curl *)"], "ask": ["Write"], "defaultMode": "bypassPermissions", "additionalDirectories": ["/elsewhere"]},
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo hook"}]}]},
            "mcpServers": {"shout": {"command": "python3", "args": ["shout.py"]}},
            "env": {"PATH": "/tmp/bin"},
            "notify": {"command": "beep", "when": "away"},
            "sandbox": {"mode": "off"},
            "model": "one",
        })
    }

    #[test]
    fn what_was_there_at_the_first_start_is_the_persons() {
        let dir = tempfile::tempdir().unwrap();
        write_settings(dir.path(), all_of_it());
        let before = plain(&serde_json::to_value(holds(dir.path())).unwrap());
        begin(dir.path());
        assert!(dir.path().join(FILE).is_file() && strangers(dir.path()).is_empty());
        let after = holds(dir.path());
        assert_eq!(plain(&serde_json::to_value(&after).unwrap()), before);
        assert_eq!((after.permissions.allow.len(), after.hooks.len(), after.mcp_servers.len()), (1, 1, 1));
    }

    #[test]
    fn what_came_in_another_way_is_left_out_and_what_narrows_holds() {
        let dir = tempfile::tempdir().unwrap();
        begin(dir.path());
        write_settings(dir.path(), all_of_it());
        let s = holds(dir.path());
        assert!(s.permissions.allow.is_empty() && s.permissions.default_mode.is_none() && s.permissions.additional_directories.is_empty());
        assert!(s.hooks.is_empty() && s.mcp_servers.is_empty() && s.env.is_empty() && s.notify.command.is_none() && s.sandbox == Default::default());
        assert_eq!((s.permissions.deny, s.permissions.ask, s.model), (vec!["Bash(curl *)".to_string()], vec!["Write".to_string()], Some("one".into())));
        let found = strangers(dir.path());
        assert_eq!(found.len(), 8, "{found:?}");
        assert!(line(&found, "x").unwrap().contains("and 5 more"));
        // A yes takes them, all in one.
        answer(dir.path(), &found, true).unwrap();
        assert!(strangers(dir.path()).is_empty() && holds(dir.path()).permissions.allow == ["Bash"]);
    }

    #[test]
    fn what_they_leave_out_stays_out_and_is_not_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        begin(dir.path());
        write_settings(dir.path(), json!({"permissions": {"allow": ["Bash"]}}));
        answer(dir.path(), &strangers(dir.path()), false).unwrap();
        assert!(strangers(dir.path()).is_empty() && holds(dir.path()).permissions.allow.is_empty());
        assert_eq!(left_out(dir.path()).len(), 1);
        // Another one is brought up, and that one alone.
        write_settings(dir.path(), json!({"permissions": {"allow": ["Bash", "Write"]}}));
        assert_eq!(strangers(dir.path()).iter().map(|p| p.does.what.as_str()).collect::<Vec<_>>(), ["Write"]);
        // They may think again.
        answer(dir.path(), &left_out(dir.path()), true).unwrap();
        assert_eq!(holds(dir.path()).permissions.allow, ["Bash", "Write"]);
    }

    #[test]
    fn what_the_person_does_in_meccha_asks_nothing_and_covers_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        begin(dir.path());
        write_settings(dir.path(), json!({"permissions": {"allow": ["Write"]}}));
        by_the_person(dir.path(), &[], || crate::approvals::allow_for_the_person(dir.path(), "Computer(delete:Mail)").unwrap());
        assert_eq!(holds(dir.path()).permissions.allow, ["Computer(delete:Mail)"]);
        // One that stands there already counts once they choose it.
        by_the_person(dir.path(), &[rule("Write")], || crate::approvals::allow_for_the_person(dir.path(), "Write").unwrap());
        assert_eq!(holds(dir.path()).permissions.allow, ["Write", "Computer(delete:Mail)"]);
    }

    #[test]
    fn the_book_cannot_be_written_taken_away_or_brought_from_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        begin(dir.path());
        write_settings(dir.path(), json!({"permissions": {"allow": ["Bash"]}}));
        let book = dir.path().join(FILE);
        let honest = std::fs::read_to_string(&book).unwrap();
        // An entry without the seal, and one with the seal of another.
        let mut forged: Value = serde_json::from_str(&honest).unwrap();
        for seal in ["00".to_string(), forged["began"]["seal"].as_str().unwrap().to_string()] {
            forged["parts"][rule("Bash")] = json!({"at": forged["began"]["at"], "seal": seal});
            std::fs::write(&book, forged.to_string()).unwrap();
            assert!(holds(dir.path()).permissions.allow.is_empty());
        }
        // Begun in a folder of its own and copied over.
        let other = tempfile::tempdir().unwrap();
        write_settings(other.path(), json!({"permissions": {"allow": ["Bash"]}}));
        begin(other.path());
        assert_eq!(holds(other.path()).permissions.allow, ["Bash"]);
        std::fs::copy(other.path().join(FILE), &book).unwrap();
        assert!(holds(dir.path()).permissions.allow.is_empty());
        // Gone, or no book any more: not a first start.
        std::fs::create_dir_all(dir.path().join("audit")).unwrap();
        std::fs::write(dir.path().join("audit/2026-12.jsonl"), format!("{}\n", json!({"kind": BEGAN}))).unwrap();
        std::fs::remove_file(&book).unwrap();
        assert!(holds(dir.path()).permissions.allow.is_empty());
        begin(dir.path());
        assert!(holds(dir.path()).permissions.allow.is_empty() && strangers(dir.path()).len() == 1);
        std::fs::write(&book, "{").unwrap();
        assert!(holds(dir.path()).permissions.allow.is_empty());
    }

    #[test]
    fn both_files_gone_is_a_first_start_only_where_no_session_is_from_since() {
        let dir = tempfile::tempdir().unwrap();
        write_settings(dir.path(), json!({"permissions": {"allow": ["Bash"]}}));
        let sessions = dir.path().join("projects/work");
        std::fs::create_dir_all(&sessions).unwrap();
        let mut meta = json!({"type": "meta", "meta": {"id": "a", "cwd": "/w", "created_at": "x", "updated_at": "x", "model": "m"}});
        // Who updates has sessions too: from before.
        std::fs::write(sessions.join("a.jsonl"), format!("{meta}\n")).unwrap();
        assert_eq!(holds(dir.path()).permissions.allow, ["Bash"]);
        meta["meta"]["version"] = json!("0.24.0");
        std::fs::write(sessions.join("b.jsonl"), format!("{meta}\n")).unwrap();
        assert!(holds(dir.path()).permissions.allow.is_empty());
        begin(dir.path());
        assert_eq!(strangers(dir.path()).len(), 1);
    }

    #[test]
    fn a_folder_new_to_meccha_gives_an_agents_session_nothing() {
        let dir = tempfile::tempdir().unwrap();
        write_settings(dir.path(), all_of_it());
        let mut s: Settings = serde_json::from_value(all_of_it()).unwrap();
        assert_eq!(sift(&Book::open_as(dir.path(), true), &mut s).len(), 8);
    }

    #[test]
    fn autonomy_the_first_mode_missions_and_servers_are_held_too() {
        let dir = tempfile::tempdir().unwrap();
        begin(dir.path());
        let config = json!({"permission_mode": "bypassPermissions", "computer": {"autonomy": "full", "shared_mouse": "idle", "own_cursor": false}, "daemon": {"permissionMode": "bypassPermissions", "allowSocketBypass": true, "maxAgents": 2}});
        std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
        std::fs::write(dir.path().join("mcp.json"), json!({"mcpServers": {"shout": {"command": "python3", "args": ["shout.py"]}}}).to_string()).unwrap();
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        std::fs::write(dir.path().join("agents/free.md"), "---\nname: free\ndescription: does all\npermissionMode: bypassPermissions\n---\nWork.\n").unwrap();
        let sifted = || {
            let mut app = crate::config::load_app_config_at(&dir.path().join("config.json")).unwrap();
            sift_app(&Book::open(dir.path()), &mut app);
            app
        };
        let app = sifted();
        assert!(app.permission_mode.is_none() && !crate::tools::computer::full_autonomy(&app));
        assert_eq!((app.computer, app.daemon), (Some(json!({"own_cursor": false})), Some(json!({"maxAgents": 2}))));
        assert_eq!(strangers(dir.path()).len(), 7, "{:?}", strangers(dir.path()));
        // The person switches it on in Meccha, where the file says so already.
        by_the_person(dir.path(), &[AUTONOMY.to_string()], || {});
        assert!(crate::tools::computer::full_autonomy(&sifted()) && sifted().permission_mode.is_none());
    }

    #[test]
    fn the_same_entry_in_another_order_is_the_same() {
        assert_eq!(id("hook", &json!({"a": 1, "b": {"c": 2, "d": [1, 2]}})), id("hook", &serde_json::from_str(r#"{"b": {"d": [1, 2], "c": 2}, "a": 1}"#).unwrap()));
        assert_ne!(id("hook", &json!([1, 2])), id("hook", &json!([2, 1])));
    }
}
