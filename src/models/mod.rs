//! Model adaptivity: one data-driven profile per (server, model), resolved
//! once per session from layers (the built-in table, a passive startup
//! probe, the observed ledger, user profile files, explicit config), plus
//! the session's learned state (fields the server rejected, a window
//! learned from an overflow or a silent truncation, cache health).
//!
//! Nothing here changes the system prompt, the tool list or the effort in
//! the middle of a session: the profile is fixed when a model is first
//! used, and the ledger only feeds the next session.

pub mod doctor;
pub mod ids;
pub mod calls;
pub mod ledger;
pub mod probe;
pub mod profile;
pub mod repair;
pub mod session;
pub mod side;
pub mod table;
pub mod textmode;
pub mod tier;

pub use profile::{CallMode, Effort, IdFormat, ModelProfile, Replay, SamplingMode};

use crate::config::ProviderConfig;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// Where probe caches and the ledger live: `<config dir>/models`.
pub fn state_dir() -> PathBuf {
    #[cfg(test)]
    {
        // Tests never touch the user's config directory.
        std::env::temp_dir().join(format!("meccha-models-test-{}", std::process::id()))
    }
    #[cfg(not(test))]
    {
        crate::config::config_dir().join("models")
    }
}

/// Write `text` to `path` through a temporary file, creating parents.
pub fn write_atomic(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// A resolved profile and where each of its fields came from.
#[derive(Clone, Debug, Default)]
pub struct Resolved {
    pub model: String,
    pub profile: ModelProfile,
    /// Leaf path (`sampling.temperature`) → layer (`default`,
    /// `server:llama_cpp`, `model:qwen3`, `probe`, `ledger`, `user:x.json`,
    /// `config`).
    pub sources: BTreeMap<String, String>,
    /// Layers in the order applied.
    pub layers: Vec<String>,
}

impl Resolved {
    /// The layer that set `path` (or its nearest parent).
    pub fn source(&self, path: &str) -> &str {
        let mut probe = path;
        loop {
            if let Some(src) = self.sources.get(probe) {
                return src;
            }
            match probe.rfind('.') {
                Some(at) => probe = &probe[..at],
                None => return "default",
            }
        }
    }

    /// The user chose this value (config or a user profile file): it is
    /// sent even in server-default mode and never dropped silently.
    pub fn user_set(&self, path: &str) -> bool {
        let src = self.source(path);
        src == "config" || src.starts_with("user:")
    }
}

/// Which request this is, for slot pinning and the cache monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lane {
    /// The root agent's own turns.
    Main,
    /// A subagent or organization worker.
    Agent,
    /// A summary or other side call on its own prefix.
    Side,
    /// A side call built on the main prefix (shares its cache).
    SideShared,
    /// Anything else (doctor, benchmarks).
    #[default]
    Other,
}

impl Lane {
    pub fn label(self) -> &'static str {
        match self {
            Lane::Main => "main",
            Lane::Agent => "agent",
            Lane::Side => "side",
            Lane::SideShared => "side_shared",
            Lane::Other => "other",
        }
    }
}

/// Per-request options beyond the [`crate::provider::ChatRequest`].
#[derive(Clone, Copy, Debug, Default)]
pub struct CallOptions {
    pub lane: Lane,
    /// Overrides the session effort (side calls run at `side_calls`).
    pub effort: Option<Effort>,
    /// This one reply without any thought, where the server allows it; else
    /// at `effort`.
    pub no_thought: bool,
    /// The caller goes on from a reply that broke off (see
    /// [`crate::provider::LlmResponse::cut_off`]) instead of asking anew.
    pub goes_on: bool,
}

impl CallOptions {
    pub fn lane(lane: Lane) -> CallOptions {
        CallOptions { lane, ..CallOptions::default() }
    }
}

/// Tracks expected against reported prompt-cache reuse on the main lane.
#[derive(Clone, Debug, Default)]
pub struct CacheMonitor {
    /// (hash, chars) of each prefix unit of the previous request: system
    /// and tools first, then each message.
    prev: Vec<(u64, usize)>,
    pub reports_cache: bool,
    pub shortfalls: u32,
    pub last_expected: usize,
    pub last_reported: usize,
    pub noticed: bool,
    /// Tokens of the previous prompt as the server counted them: it cannot
    /// have more than that to reuse, whatever the estimate says.
    prev_prompt: usize,
}

/// What the server made of one picture.
#[derive(Default)]
struct Picture {
    taken: bool,
    /// Requests refused with it in them since it was last taken.
    refusals: u32,
    /// Not sent.
    out: bool,
}

/// This often refused, a picture stays out.
const REFUSED: u32 = 2;

#[derive(Default)]
struct Learned {
    rejected: BTreeSet<String>,
    /// The same by model.
    refused: BTreeSet<(String, String)>,
    /// Signatures of thinking the server no longer takes back.
    stale_thinking: BTreeSet<String>,
    pictures: HashMap<u64, Picture>,
    windows: HashMap<String, usize>,
    /// The window the server stated when it was asked again.
    stated: HashMap<String, usize>,
    /// The first reply that looked cut, by model: (reported, expected).
    suspects: HashMap<String, (usize, usize)>,
    ratios: HashMap<String, f64>,
    cache: HashMap<String, CacheMonitor>,
    pending_expected: HashMap<String, usize>,
    notices: Vec<String>,
    said: BTreeSet<String>,
    ledger: HashMap<String, ledger::LedgerEntry>,
    calls: calls::Log,
    /// Bytes a second as last written down.
    line: Option<f64>,
    /// When the ledger was last written while the work went on.
    written: Option<std::time::Instant>,
    /// How the server is silent, known from earlier or seen by now.
    signs: Option<crate::provider::silence::Signs>,
    /// The longest it took to begin an answer, in milliseconds.
    wait: Option<u64>,
}

/// One per provider endpoint, shared by every copy of its client.
pub struct Registry {
    protocol: String,
    base_url: String,
    user: Vec<(String, table::Entry, bool)>,
    pub warnings: Vec<String>,
    /// The model the config was written for: its window is that model's.
    model: String,
    config_layer: Value,
    probe: RwLock<Option<Arc<probe::ProbeReport>>>,
    resolved: Mutex<HashMap<String, Arc<Resolved>>>,
    learned: Mutex<Learned>,
    /// Ledger observations are kept for the next session (off in tests
    /// and benchmarks that should not teach anything).
    pub record: std::sync::atomic::AtomicBool,
}

fn f32_json(v: f32) -> Value {
    // The shortest text that round-trips the f32 is what was written
    // (`0.7`), not its f64 widening (`0.699999988079071`).
    format!("{v}").parse::<f64>().map(|f| json!(f)).unwrap_or(Value::Null)
}

impl Registry {
    pub fn new(config: &ProviderConfig) -> Registry {
        let (user, warnings) = if cfg!(test) {
            (Vec::new(), Vec::new())
        } else {
            table::load_user_entries(&crate::config::config_dir().join("profiles"))
        };
        Registry::with_user(config, user, warnings)
    }

    pub fn with_user(config: &ProviderConfig, user: Vec<(String, table::Entry, bool)>, warnings: Vec<String>) -> Registry {
        let mut layer = json!({});
        if config.context_window > 0 {
            layer["limits"]["context_window"] = json!(config.context_window);
        }
        if let Some(t) = config.temperature {
            layer["sampling"]["temperature"] = f32_json(t);
        }
        if let Some(p) = config.top_p {
            layer["sampling"]["top_p"] = f32_json(p);
        }
        let env_effort = std::env::var("MECCHA_EFFORT").ok().and_then(|v| Effort::parse(&v));
        if let Some(effort) = env_effort.or_else(|| config.effort.as_deref().and_then(Effort::parse)) {
            layer["effort"]["default"] = json!(effort);
        }
        if let Some(profile) = config.profile.as_ref().filter(|p| p.is_object()) {
            table::merge_patch(&mut layer, profile);
        }
        Registry {
            protocol: config.protocol.to_string(),
            base_url: config.base_url.trim_end_matches('/').to_string(),
            user,
            warnings,
            model: config.model.clone(),
            config_layer: layer,
            probe: RwLock::new(None),
            resolved: Mutex::new(HashMap::new()),
            learned: Mutex::new(Learned::default()),
            record: std::sync::atomic::AtomicBool::new(!cfg!(test)),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn probe_report(&self) -> Option<Arc<probe::ProbeReport>> {
        self.probe.read().unwrap().clone()
    }

    /// Install the session's probe. Profiles resolved before it are
    /// dropped, so call this at session start, before the first request.
    pub fn set_probe(&self, report: probe::ProbeReport) {
        *self.probe.write().unwrap() = Some(Arc::new(report));
        self.resolved.lock().unwrap().clear();
    }

    fn facts(&self, probe: Option<&probe::ProbeReport>) -> table::ServerFacts {
        let (host, port) = table::host_port(&self.base_url);
        table::ServerFacts {
            protocol: self.protocol.clone(),
            host,
            port,
            owned_by: probe.map(|p| p.owned_by.clone()).unwrap_or_default(),
            fields: probe.map(|p| p.item_fields.clone()).unwrap_or_default(),
            props: probe.and_then(|p| p.props.as_ref()).is_some(),
        }
    }

    /// The server entry this endpoint matches first, if any.
    pub fn server_kind(&self) -> Option<String> {
        self.kind_for(self.probe_report().as_deref())
    }

    /// The server entry matched by `report` (or the base URL alone).
    pub fn kind_for(&self, report: Option<&probe::ProbeReport>) -> Option<String> {
        let facts = self.facts(report);
        self.user
            .iter()
            .filter(|(_, _, server)| *server)
            .map(|(_, e, _)| e)
            .chain(table::builtin().servers.iter())
            .find(|e| !e.detect.is_empty() && e.detect.matches(&facts))
            .map(|e| e.name.clone())
    }

    /// Extra passive probes the detected server kind asks for.
    pub fn probe_steps(&self, report: &probe::ProbeReport) -> Vec<String> {
        let facts = self.facts(Some(report));
        let mut steps = Vec::new();
        for entry in table::builtin().servers.iter().chain(self.user.iter().filter(|u| u.2).map(|u| &u.1)) {
            if entry.detect.matches(&facts) {
                for step in &entry.probe {
                    if !steps.contains(step) {
                        steps.push(step.clone());
                    }
                }
            }
        }
        steps
    }

    /// The profile for `model`, resolved on first use and then fixed.
    pub fn resolve(&self, model: &str) -> Arc<Resolved> {
        if let Some(found) = self.resolved.lock().unwrap().get(model) {
            return found.clone();
        }
        let probe = self.probe_report();
        let ledger = if cfg!(test) { None } else { ledger::load(&self.base_url, model) };
        if let Some(rate) = ledger.as_ref().and_then(|l| l.line_now()) {
            crate::tools::picture::line_was(&self.base_url, rate);
        }
        if let Some(signs) = ledger.as_ref().and_then(|l| l.signs_now()) {
            self.learned.lock().unwrap().signs.get_or_insert(signs);
        }
        if let Some(wait) = ledger.as_ref().and_then(|l| l.wait_now()) {
            let mut learned = self.learned.lock().unwrap();
            learned.wait = learned.wait.max(Some(wait));
        }
        let resolved = Arc::new(self.build(model, probe.as_deref(), ledger.as_ref()));
        self.resolved.lock().unwrap().entry(model.to_string()).or_insert(resolved).clone()
    }

    /// As a later session finds it, with what an earlier one wrote down.
    #[cfg(test)]
    pub fn after(&self, model: &str, earlier: &ledger::LedgerEntry) {
        let resolved = Arc::new(self.build(model, self.probe_report().as_deref(), Some(earlier)));
        self.resolved.lock().unwrap().insert(model.to_string(), resolved);
    }

    /// Resolution itself, with every input explicit (tests call it).
    pub fn build(&self, model: &str, probe: Option<&probe::ProbeReport>, ledger: Option<&ledger::LedgerEntry>) -> Resolved {
        let table = table::builtin();
        let mut merged = json!({});
        let mut sources = BTreeMap::new();
        let mut layers = Vec::new();
        let mut matched = Vec::new();
        let mut apply = |merged: &mut Value, patch: &Value, name: &str| {
            if !patch.is_object() || patch.as_object().is_some_and(|m| m.is_empty()) {
                return;
            }
            table::merge_patch(merged, patch);
            let mut leaves = Vec::new();
            table::patch_leaves(patch, "", &mut leaves);
            for (path, deleted) in leaves {
                sources.retain(|k: &String, _| k != &path && !k.starts_with(&format!("{path}.")));
                if !deleted {
                    sources.insert(path, name.to_string());
                }
            }
            layers.push(name.to_string());
        };
        apply(&mut merged, &table.defaults, "default");
        let facts = self.facts(probe);
        let mut server = None;
        let user_servers = self.user.iter().filter(|u| u.2).map(|(file, e, _)| (format!("user:{file}"), e));
        let builtin_servers = table.servers.iter().map(|e| (format!("server:{}", e.name), e));
        for (label, entry) in builtin_servers.chain(user_servers) {
            if entry.detect.matches(&facts) {
                if !entry.detect.is_empty() {
                    server.get_or_insert_with(|| entry.name.clone());
                }
                matched.push(entry.name.clone());
                apply(&mut merged, &entry.profile, &label);
            }
        }
        let ids = match probe {
            Some(p) => p.candidate_ids(model),
            None => vec![table::normalize_id(model)],
        };
        let template = probe.and_then(|p| p.props.as_ref()).and_then(|p| p.chat_template.as_deref());
        let fits_server = |e: &table::Entry| e.servers.is_empty() || server.as_ref().is_some_and(|s| e.servers.contains(s));
        let mut hits: Vec<(usize, usize, &table::Entry)> = table
            .models
            .iter()
            .enumerate()
            .filter(|(_, e)| fits_server(e))
            .filter_map(|(i, e)| table::model_specificity(e, &ids, template).map(|s| (s, i, e)))
            .collect();
        hits.sort_by_key(|(s, i, _)| (*s, *i));
        for (_, _, entry) in hits {
            matched.push(entry.name.clone());
            apply(&mut merged, &entry.profile, &format!("model:{}", entry.name));
        }
        if let Some(p) = probe {
            apply(&mut merged, &p.layer(model), "probe");
        }
        if let Some(entry) = ledger {
            let current: ModelProfile = serde_json::from_value(merged.clone()).unwrap_or_default();
            apply(&mut merged, &entry.layer(&current), "ledger");
        }
        let mut user_hits: Vec<(usize, usize, &str, &table::Entry)> = self
            .user
            .iter()
            .enumerate()
            .filter(|(_, (_, e, server))| !*server && fits_server(e))
            .filter_map(|(i, (file, e, _))| {
                let always = e.patterns.is_empty() && e.template.is_empty();
                let spec = if always { Some(0) } else { table::model_specificity(e, &ids, template) };
                spec.map(|s| (s, i, file.as_str(), e))
            })
            .collect();
        user_hits.sort_by_key(|(s, i, _, _)| (*s, *i));
        for (_, _, file, entry) in user_hits {
            matched.push(format!("{} ({file})", entry.name));
            apply(&mut merged, &entry.profile, &format!("user:{file}"));
        }
        // A window set in the config describes the configured model. For
        // another one it only stands in when nothing else is known.
        let mut config_layer = self.config_layer.clone();
        let known = |key: &str| merged["limits"][key].as_u64().is_some_and(|w| w > 0);
        if table::normalize_id(model) != table::normalize_id(&self.model) && (known("served_window") || known("context_window")) {
            if let Some(limits) = config_layer.get_mut("limits").and_then(Value::as_object_mut) {
                limits.remove("context_window");
            }
        }
        apply(&mut merged, &config_layer, "config");
        let mut profile: ModelProfile = serde_json::from_value(merged).unwrap_or_else(|_| {
            serde_json::from_value(table.defaults.clone()).unwrap_or_default()
        });
        profile.matched = matched;
        profile.server = server;
        Resolved { model: model.to_string(), profile, sources, layers }
    }

    /// The window to plan for now: the profile's, lowered by what this
    /// session learned (an overflow or a silent truncation).
    pub fn window(&self, model: &str) -> usize {
        let resolved = self.resolve(model);
        let learned = self.learned.lock().unwrap();
        let base = match learned.stated.get(model) {
            Some(stated) => profile::Limits { served_window: Some(*stated), ..resolved.profile.limits.clone() }.window(),
            None => resolved.profile.limits.window(),
        };
        learned.windows.get(model).map_or(base, |w| base.min(*w)).max(1024)
    }

    /// The window the server states for `model`, newest answer first.
    pub fn stated_window(&self, model: &str) -> Option<usize> {
        let again = self.learned.lock().unwrap().stated.get(model).copied();
        again.or_else(|| self.probe_report().and_then(|p| p.served_window(model)))
    }

    /// Whether the server was asked again during this session.
    pub fn asked_again(&self, model: &str) -> bool {
        self.learned.lock().unwrap().stated.contains_key(model)
    }

    /// What the server answered when asked again. A window it states now
    /// replaces one this session worked out by itself.
    pub fn state_window(&self, model: &str, window: Option<usize>) {
        let Some(window) = window else { return };
        let before = self.stated_window(model);
        let mut learned = self.learned.lock().unwrap();
        learned.stated.insert(model.to_string(), window);
        learned.suspects.remove(model);
        if before != Some(window) {
            learned.windows.remove(model);
        }
    }

    /// The window this session learned for `model`, if any.
    pub fn learned_window(&self, model: &str) -> Option<usize> {
        self.learned.lock().unwrap().windows.get(model).copied()
    }

    /// The server refused a prompt for its size: plan for `window` from now
    /// on. Returns whether that changed anything.
    pub fn learn_window(&self, model: &str, window: usize) -> bool {
        let window = window.max(1024);
        let current = self.window(model);
        if window >= current {
            return false;
        }
        self.learned.lock().unwrap().windows.insert(model.to_string(), window);
        self.observe(model, |e| e.refused_window = Some(ledger::RefusedWindow { tokens: window, at: chrono::Utc::now().timestamp() }));
        true
    }

    /// A reply whose prompt count is far below what was sent. That is either
    /// a server quietly cutting the prompt, or a wrong estimate, and one
    /// reply cannot tell them apart: a cut count stays put when more is
    /// sent, a wrong estimate grows with it. Returns the window to plan for
    /// once the count has stood still; kept for this session only.
    pub fn suspect_cut(&self, model: &str, reported: usize, expected: usize) -> CutVerdict {
        // The server says it holds this much: the estimate is what is off.
        if self.stated_window(model).is_some_and(|stated| stated >= expected) {
            return CutVerdict::Miscounted;
        }
        let mut learned = self.learned.lock().unwrap();
        let Some((first_reported, first_expected)) = learned.suspects.get(model).copied() else {
            learned.suspects.insert(model.to_string(), (reported, expected));
            return CutVerdict::Watching;
        };
        // Far below the first count: only the part the server had not cached.
        if reported * 10 < first_reported * 8 {
            return CutVerdict::Watching;
        }
        if expected < first_expected {
            learned.suspects.insert(model.to_string(), (reported, expected));
            return CutVerdict::Watching;
        }
        let grew = expected - first_expected;
        if grew < 1_000 {
            return CutVerdict::Watching;
        }
        learned.suspects.remove(model);
        if reported.saturating_sub(first_reported) * 4 >= grew {
            return CutVerdict::Miscounted;
        }
        let window = reported.max(first_reported).max(1024);
        learned.windows.insert(model.to_string(), window);
        CutVerdict::Cut(window)
    }

    /// Whether a reply that looked cut is waiting for a second one.
    pub fn cut_suspected(&self, model: &str) -> bool {
        self.learned.lock().unwrap().suspects.contains_key(model)
    }

    /// The server read a prompt of `tokens`: its window is at least that,
    /// whatever was worked out before.
    pub fn prove_window(&self, model: &str, tokens: usize) {
        let mut learned = self.learned.lock().unwrap();
        if learned.windows.get(model).is_some_and(|w| *w < tokens) {
            learned.windows.remove(model);
        }
    }

    /// Reported prompt tokens over the chars/4 estimate: this session's
    /// running value, else the ledger's.
    pub fn token_ratio(&self, model: &str) -> f64 {
        if let Some(r) = self.learned.lock().unwrap().ratios.get(model) {
            return *r;
        }
        self.resolve(model).profile.limits.ratio()
    }

    pub fn record_ratio(&self, model: &str, ratio: f64) {
        if !(ratio.is_finite() && ratio > 0.2 && ratio < 5.0) {
            return;
        }
        let old = self.token_ratio(model);
        self.learned.lock().unwrap().ratios.insert(model.to_string(), (old * 0.7 + ratio * 0.3).clamp(0.5, 2.0));
        self.observe(model, |e| e.record_ratio(ratio));
    }

    /// A body field Meccha added on its own that the server refused.
    pub fn reject(&self, field: &str, model: &str) {
        {
            let mut learned = self.learned.lock().unwrap();
            learned.rejected.insert(field.to_string());
            learned.refused.insert((model.to_string(), field.to_string()));
        }
        // Whether pictures are taken is found out anew in every session.
        if field.starts_with("images") {
            return;
        }
        let field = field.to_string();
        self.observe(model, move |e| {
            e.rejected_fields.insert(field.clone());
        });
        // At once: a session that is stopped has learned it too.
        self.flush_ledger();
    }

    /// Send again what was refused for a reason that may have been another.
    pub fn allow(&self, field: &str, model: &str) {
        self.learned.lock().unwrap().rejected.remove(field);
        let field = field.to_string();
        self.observe(model, move |e| {
            e.rejected_fields.remove(&field);
        });
    }

    /// Leave these signed thinking blocks out from now on. False when all
    /// of them already were.
    pub fn drop_thinking(&self, signatures: Vec<String>) -> bool {
        let stale = &mut self.learned.lock().unwrap().stale_thinking;
        let before = stale.len();
        stale.extend(signatures);
        stale.len() > before
    }

    pub fn stale_thinking(&self) -> BTreeSet<String> {
        self.learned.lock().unwrap().stale_thinking.clone()
    }

    pub fn refused_pictures(&self) -> BTreeSet<u64> {
        self.learned.lock().unwrap().pictures.iter().filter(|(_, p)| p.out).map(|(key, _)| *key).collect()
    }

    pub fn took_pictures(&self) -> bool {
        self.learned.lock().unwrap().pictures.values().any(|p| p.taken)
    }

    /// A request with these was refused: those the server never took are
    /// left out, or all where it took each before. Returns which.
    pub fn refuse_pictures(&self, sent: &[u64], named: bool) -> Vec<u64> {
        let pictures = &mut self.learned.lock().unwrap().pictures;
        let new: Vec<u64> = sent.iter().filter(|k| !pictures.get(k).is_some_and(|p| p.taken)).copied().collect();
        let blamed = if new.is_empty() { sent.to_vec() } else { new };
        for key in &blamed {
            let picture = pictures.entry(*key).or_default();
            picture.refusals = if named { REFUSED } else { picture.refusals + 1 };
            picture.out = true;
        }
        blamed
    }

    /// A request went through with `sent`, and without `left_out`: of these
    /// only what was refused for good stays out.
    pub fn settle_pictures(&self, sent: &[u64], left_out: &[u64]) {
        let pictures = &mut self.learned.lock().unwrap().pictures;
        for key in sent {
            pictures.insert(*key, Picture { taken: true, ..Picture::default() });
        }
        for key in left_out {
            if let Some(picture) = pictures.get_mut(key) {
                picture.out = picture.refusals >= REFUSED;
            }
        }
    }

    /// Leaving these out did not help: it was not them.
    pub fn clear_pictures(&self, keys: &[u64]) {
        let pictures = &mut self.learned.lock().unwrap().pictures;
        for key in keys {
            if let Some(picture) = pictures.get_mut(key) {
                (picture.refusals, picture.out) = (0, false);
            }
        }
    }

    /// What was refused for this model, now or in an earlier session, and
    /// what the server says it would refuse.
    pub fn refused(&self, model: &str, resolved: &Resolved) -> BTreeSet<String> {
        let learned = self.learned.lock().unwrap();
        let now = learned.refused.iter().filter(|(m, _)| m == model).map(|(_, f)| f.clone());
        let stated = self.probe_report().and_then(|p| Some(p.model_entry(model)?.refuses.clone())).unwrap_or_default();
        now.chain(resolved.profile.request.drop_fields.iter().cloned()).chain(stated).collect()
    }

    pub fn is_rejected(&self, field: &str) -> bool {
        self.learned.lock().unwrap().rejected.contains(field)
    }

    pub fn rejected(&self) -> Vec<String> {
        self.learned.lock().unwrap().rejected.iter().cloned().collect()
    }

    /// Count something for the ledger.
    pub fn observe(&self, model: &str, f: impl FnOnce(&mut ledger::LedgerEntry)) {
        let mut learned = self.learned.lock().unwrap();
        let entry = learned.ledger.entry(model.to_string()).or_insert_with(|| ledger::LedgerEntry {
            server: self.base_url.clone(),
            model: model.to_string(),
            ..Default::default()
        });
        f(entry);
    }

    pub fn signs(&self) -> crate::provider::silence::Signs {
        self.learned.lock().unwrap().signs.unwrap_or_default()
    }

    /// What one more reply showed of the server's silences. Several run
    /// side by side: none takes back what another saw.
    pub fn note_signs(&self, model: &str, seen: crate::provider::silence::Signs) {
        let known = self.signs();
        let signs = known.with(seen);
        if signs != known {
            self.learned.lock().unwrap().signs = Some(signs);
            if signs.any() {
                self.observe(model, |e| (e.signs, e.signs_at) = (Some(signs), chrono::Utc::now().timestamp()));
            }
        }
    }

    /// The longest the server ever took to begin an answer.
    pub fn longest_wait(&self) -> Option<std::time::Duration> {
        self.learned.lock().unwrap().wait.map(std::time::Duration::from_millis)
    }

    pub fn note_wait(&self, model: &str, wait: std::time::Duration) {
        let wait = wait.as_millis() as u64;
        {
            let mut learned = self.learned.lock().unwrap();
            if learned.wait.is_some_and(|known| known >= wait) {
                return;
            }
            learned.wait = Some(wait);
        }
        self.observe(model, |e| (e.wait, e.wait_at) = (Some(wait), chrono::Utc::now().timestamp()));
    }

    /// The line to the server takes `rate` bytes a second. Known at once to
    /// the next session: one that is stopped or killed writes nothing at its
    /// end, and the one after it would send its first calls in the slow way.
    pub fn keep_line(&self, model: &str, rate: f64) {
        self.observe(model, |e| e.record_line(rate));
        let news = {
            let mut learned = self.learned.lock().unwrap();
            let news = learned.line.is_none_or(|kept| (kept / rate).max(rate / kept) > 1.3);
            if news {
                learned.line = Some(rate);
            }
            news
        };
        if news && self.record.load(std::sync::atomic::Ordering::Relaxed) {
            let mut delta = ledger::LedgerEntry { server: self.base_url.clone(), model: model.to_string(), ..Default::default() };
            delta.record_line(rate);
            ledger::flush(&self.base_url, model, &delta);
        }
    }

    /// Write down what was observed while the work goes on, at most once a
    /// minute: a turn can take hours, and a run that is stopped or killed in
    /// the middle never comes to its end. How long an answer took to begin is
    /// noted before anything else of it: that goes along with the rest, and
    /// does not use up the minute alone.
    pub fn keep_ledger(&self) {
        {
            let mut learned = self.learned.lock().unwrap();
            let only_waited = |e: &ledger::LedgerEntry| ledger::LedgerEntry { wait: None, wait_at: 0, ..e.clone() }.is_empty();
            if learned.written.is_some_and(|at| at.elapsed().as_secs() < 60) || learned.ledger.values().all(only_waited) {
                return;
            }
            learned.written = Some(std::time::Instant::now());
        }
        self.flush_ledger();
    }

    /// Write this session's observations (called at the end of each turn).
    pub fn flush_ledger(&self) {
        // Not recording (tests, benchmarks): the observations stay pending.
        if !self.record.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let deltas: Vec<(String, ledger::LedgerEntry)> = self.learned.lock().unwrap().ledger.iter_mut().map(|(model, seen)| (model.clone(), seen.take())).collect();
        let template = self.probe_report().and_then(|p| p.props.as_ref().and_then(|pp| pp.template_hash.clone()));
        for (model, mut delta) in deltas {
            delta.template_hash = template.clone();
            ledger::flush(&self.base_url, &model, &delta);
        }
    }

    /// Pending observations (for tests and `/status`).
    pub fn pending(&self, model: &str) -> Option<ledger::LedgerEntry> {
        self.learned.lock().unwrap().ledger.get(model).cloned()
    }

    /// Say something once per session (keyed), for `--verbose` and `/status`.
    pub fn notice_once(&self, key: &str, text: String) {
        let mut learned = self.learned.lock().unwrap();
        if learned.said.insert(key.to_string()) {
            learned.notices.push(text);
        }
    }

    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.learned.lock().unwrap().notices)
    }

    /// The server slot for a lane: the main loop and side calls get their
    /// own when the server has several, so neither evicts the other's
    /// prompt cache. Subagents are left to the server.
    pub fn slot_for(&self, model: &str, lane: Lane) -> Option<i64> {
        if !self.resolve(model).profile.request.slot_pinning {
            return None;
        }
        let slots = self.probe_report().and_then(|p| p.props.as_ref().and_then(|pp| pp.total_slots))?;
        if slots < 2 {
            return None;
        }
        match lane {
            Lane::Main | Lane::SideShared => Some(0),
            Lane::Side => Some(1),
            Lane::Agent | Lane::Other => None,
        }
    }

    /// Before a main-lane request: the units of its prefix. Returns the
    /// expected reusable tokens (the units shared with the last request).
    pub fn cache_before(&self, model: &str, units: Vec<(u64, usize)>) -> usize {
        let ratio = self.token_ratio(model);
        let mut learned = self.learned.lock().unwrap();
        let monitor = learned.cache.entry(model.to_string()).or_default();
        let shared: usize = monitor.prev.iter().zip(&units).take_while(|(a, b)| a.0 == b.0).map(|(a, _)| a.1).sum();
        monitor.prev = units;
        let expected = ((shared as f64 / 4.0) * ratio) as usize;
        learned.pending_expected.insert(model.to_string(), expected);
        expected
    }

    /// After a main-lane response: compare the reported reuse with the
    /// expected one; repeated large shortfalls produce one quiet notice.
    pub fn cache_after(&self, model: &str, reported: usize, prompt: usize) {
        let profile = self.resolve(model).profile.cache.clone();
        if !profile.monitor {
            return;
        }
        let mut learned = self.learned.lock().unwrap();
        let mut expected = learned.pending_expected.remove(model).unwrap_or(0);
        let monitor = learned.cache.entry(model.to_string()).or_default();
        let before = std::mem::replace(&mut monitor.prev_prompt, prompt);
        if before > 0 {
            expected = expected.min(before);
        }
        monitor.reports_cache |= reported > 0;
        monitor.last_expected = expected;
        monitor.last_reported = reported;
        if !monitor.reports_cache || expected < profile.min_expected_tokens {
            return;
        }
        if (reported as f64) < expected as f64 * profile.shortfall_ratio {
            monitor.shortfalls += 1;
        } else {
            monitor.shortfalls = 0;
        }
        let notify = monitor.shortfalls >= profile.notice_after.max(1) && !monitor.noticed;
        if notify {
            monitor.noticed = true;
        }
        let entry = learned.ledger.entry(model.to_string()).or_insert_with(|| ledger::LedgerEntry {
            server: self.base_url.clone(),
            model: model.to_string(),
            ..Default::default()
        });
        entry.cache_expected += expected as u64;
        entry.cache_reported += reported.min(expected * 2) as u64;
        if notify && learned.said.insert("cache".into()) {
            learned.notices.push(format!(
                "Prompt cache: the server re-read most of a prompt it had already seen ({} of about {} tokens reused) several requests in a row. Likely causes: a chat template that does not round-trip whitespace or reasoning, a hybrid or sliding-window model without enough checkpoints (llama.cpp --swa-full, --ctx-checkpoints), or another client sharing the slot (-np).",
                reported, expected
            ));
        }
    }

    /// Keep this session's call log at `path`.
    pub fn log_calls(&self, path: PathBuf) {
        self.learned.lock().unwrap().calls.follow(path);
    }

    pub fn record_call(&self, call: calls::Call) {
        self.learned.lock().unwrap().calls.record(call);
    }

    pub fn call_totals(&self) -> calls::Totals {
        self.learned.lock().unwrap().calls.totals()
    }

    pub fn cache_status(&self, model: &str) -> Option<CacheMonitor> {
        self.learned.lock().unwrap().cache.get(model).cloned()
    }
}

/// What the prompt size a server reports says about its window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PromptCheck {
    /// Too small to judge, or a count the cache may have shrunk.
    Skip,
    /// A sound measurement: reported tokens over the chars/4 estimate.
    Ratio(f64),
    /// The server counted far fewer tokens than were sent: it dropped part
    /// of the prompt to fit a smaller window than planned for.
    Truncated { reported: usize, expected: usize },
}

/// What a run of too-small prompt counts means (see `Registry::suspect_cut`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CutVerdict {
    /// Not enough to tell yet.
    Watching,
    /// The count follows what is sent: the estimate was off, not the window.
    Miscounted,
    /// The count stands still while more is sent: the server cuts at this.
    Cut(usize),
}

/// Judge one reply's prompt count. `estimated` is chars/4 of the request;
/// `ratio` the current tokens-per-estimate; `expected_cached` the prefix
/// the server should have had cached; `reports_cache` whether it has ever
/// reported cached tokens (a server that leaves them out of its count
/// looks truncated whenever its cache helps, so such requests are skipped).
pub fn check_prompt(reported: usize, estimated: usize, ratio: f64, expected_cached: usize, reports_cache: bool, truncation_ratio: f64) -> PromptCheck {
    // A handful of tokens for a large request is a placeholder count
    // (proxies, test servers), not a window.
    if reported < 256 || estimated < 2_000 {
        return PromptCheck::Skip;
    }
    if !reports_cache && expected_cached * 10 > estimated {
        return PromptCheck::Skip;
    }
    let expected = (estimated as f64 * ratio.clamp(0.5, 2.0)) as usize;
    if (reported as f64) < expected as f64 * truncation_ratio.clamp(0.1, 0.95) && expected - reported > 1_500 {
        return PromptCheck::Truncated { reported, expected };
    }
    PromptCheck::Ratio(reported as f64 / estimated as f64)
}

/// The session's adaptive plan, fixed at session start: the main model's
/// profile, the tier and what it defers, the effort, the window.
#[derive(Clone, Debug, Default)]
pub struct SessionPlan {
    pub profile: Arc<Resolved>,
    pub tier: tier::TierChoice,
    pub window: usize,
    pub effort: Option<Effort>,
    /// Inline tool-output limit as a share of the usual one.
    pub inline_output_factor: f64,
    pub text_calls: bool,
}

impl SessionPlan {
    /// No adaptation (tests and copies that inherit nothing).
    pub fn fixed(window: usize) -> SessionPlan {
        SessionPlan { window, inline_output_factor: 1.0, ..SessionPlan::default() }
    }

    pub fn defers(&self, tool: &str) -> bool {
        self.tier.defers(tool)
    }

    /// Build the plan for `model`: the tier `chosen` names (the user's or
    /// the table's `defaultSet`/`tier`), else the largest that fits the
    /// prefix and tool budgets (`measure` sizes a tier).
    pub fn build(resolved: Arc<Resolved>, window: usize, chosen: Option<&str>, measure: impl Fn(&tier::TierSpec) -> tier::Measure) -> SessionPlan {
        let profile = &resolved.profile;
        let budget = window * profile.limits.prefix_budget_pct.clamp(1, 100) as usize / 100;
        let tool_budget = window * profile.limits.tool_budget_pct.clamp(1, 100) as usize / 100;
        let slow = profile.speed.is_slow();
        let max_tier = if slow { profile.speed.slow_max_tier.as_deref() } else { None };
        let forced = chosen.or(Some(profile.tools.tier.as_str())).filter(|t| !t.is_empty());
        let tier = tier::choose(&table::builtin().tiers, forced, max_tier, budget, tool_budget, measure);
        let factor = if slow { profile.speed.slow_inline_output_factor.clamp(0.1, 1.0) } else { 1.0 };
        SessionPlan {
            effort: profile.effort.default,
            text_calls: profile.calls.mode == CallMode::Text,
            profile: resolved.clone(),
            tier,
            window,
            inline_output_factor: if factor > 0.0 { factor } else { 1.0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Protocol;

    fn registry(base_url: &str, protocol: Protocol) -> Registry {
        Registry::with_user(&ProviderConfig { protocol, base_url: base_url.into(), ..ProviderConfig::default() }, vec![], vec![])
    }

    fn entry(json: Value) -> table::Entry {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn what_is_observed_is_written_while_the_work_goes_on_and_seldom() {
        let registry = Registry::new(&crate::config::ProviderConfig { base_url: "http://going.test:1".into(), model: "m".into(), ..Default::default() });
        registry.record.store(true, std::sync::atomic::Ordering::Relaxed);
        let kept = || ledger::load("http://going.test:1", "m");
        registry.keep_ledger();
        assert!(kept().is_none(), "nothing to say");
        registry.observe("m", |e| e.record_rate(Some(50.0), Some(2_000.0)));
        registry.keep_ledger();
        assert_eq!(kept().unwrap().prefill_tps, Some(2_000.0));
        // This session still knows it, and goes on from there.
        assert_eq!(registry.pending("m").unwrap().reading(), Some(2_000.0));
        registry.observe("m", |e| e.record_rate(Some(50.0), Some(3_000.0)));
        assert_eq!(registry.pending("m").unwrap().reading().map(f64::round), Some(2_300.0));
        registry.keep_ledger();
        assert_eq!(kept().unwrap().rate_samples, 1, "not every reply writes");
        registry.flush_ledger();
        registry.flush_ledger();
        let last = kept().unwrap();
        assert_eq!((last.rate_samples, last.prefill_tps.map(f64::round)), (2, Some(2_090.0)), "each is counted once");
    }

    #[test]
    fn the_longest_wait_is_known_to_the_next_session() {
        let registry = Registry::new(&crate::config::ProviderConfig { base_url: "http://queue.test:1".into(), model: "m".into(), ..Default::default() });
        registry.record.store(true, std::sync::atomic::Ordering::Relaxed);
        let secs = std::time::Duration::from_secs;
        assert_eq!(registry.longest_wait(), None);
        registry.note_wait("m", secs(290));
        registry.note_wait("m", secs(3));
        assert_eq!(registry.longest_wait(), Some(secs(290)));
        registry.flush_ledger();
        registry.note_wait("m", secs(300));
        registry.flush_ledger();
        let kept = ledger::load("http://queue.test:1", "m").unwrap();
        assert_eq!(kept.wait_now(), Some(300_000));
        assert_eq!(ledger::LedgerEntry { wait_at: 0, ..kept }.wait_now(), None, "long ago");
    }

    #[test]
    fn a_wait_alone_does_not_keep_the_speed_from_being_written() {
        let registry = Registry::new(&crate::config::ProviderConfig { base_url: "http://first.test:1".into(), model: "m".into(), ..Default::default() });
        registry.record.store(true, std::sync::atomic::Ordering::Relaxed);
        registry.note_wait("m", std::time::Duration::from_millis(3));
        registry.keep_ledger();
        assert!(ledger::load("http://first.test:1", "m").is_none(), "nothing worth a write yet");
        registry.observe("m", |e| e.record_rate(None, Some(2_000.0)));
        registry.keep_ledger();
        let kept = ledger::load("http://first.test:1", "m").unwrap();
        assert_eq!((kept.prefill_tps.map(f64::round), kept.wait_now()), (Some(2_000.0), Some(3)));
    }

    #[test]
    fn the_pace_of_the_line_is_known_to_the_next_session_before_this_one_ends() {
        let registry = Registry::new(&crate::config::ProviderConfig { base_url: "http://line.test:1".into(), model: "m".into(), ..Default::default() });
        registry.record.store(true, std::sync::atomic::Ordering::Relaxed);
        let kept = || ledger::load("http://line.test:1", "m").and_then(|l| l.line_now());
        registry.keep_line("m", 200_000.0);
        assert_eq!(kept(), Some(200_000.0));
        registry.keep_line("m", 210_000.0);
        assert_eq!(kept(), Some(200_000.0), "no news");
        registry.keep_line("m", 900_000.0);
        assert!(kept().unwrap() > 300_000.0);
    }

    #[test]
    fn a_prompt_count_far_below_what_was_sent_means_truncation() {
        assert_eq!(check_prompt(4_096, 20_000, 1.0, 0, false, 0.7), PromptCheck::Truncated { reported: 4_096, expected: 20_000 });
        assert_eq!(check_prompt(19_000, 20_000, 1.0, 0, false, 0.7), PromptCheck::Ratio(0.95));
        // Placeholder counts and small requests say nothing.
        assert_eq!(check_prompt(10, 20_000, 1.0, 0, false, 0.7), PromptCheck::Skip);
        assert_eq!(check_prompt(500, 1_000, 1.0, 0, false, 0.7), PromptCheck::Skip);
        // A server that never reports cached tokens may count only the
        // uncached part: a well-cached request cannot be judged.
        assert_eq!(check_prompt(1_000, 20_000, 1.0, 18_000, false, 0.7), PromptCheck::Skip);
        assert!(matches!(check_prompt(1_000, 20_000, 1.0, 18_000, true, 0.7), PromptCheck::Truncated { .. }));
        // The calibrated ratio moves the expectation.
        assert_eq!(check_prompt(9_000, 20_000, 0.5, 0, false, 0.7), PromptCheck::Ratio(0.45));
    }

    #[test]
    fn layers_apply_in_order_and_record_their_source() {
        let reg = registry("http://10.0.0.5:8080", Protocol::Openai);
        let mut report = probe::ProbeReport::default();
        probe::parse_model_list(&json!({"data": [{"id": "/m/Qwen3-30B-A3B-Q4_K_M.gguf", "owned_by": "llamacpp", "meta": {"n_ctx": 16384}}]}), &mut report);
        let r = reg.build("qwen3-30b", Some(&report), None);
        assert_eq!(r.profile.server.as_deref(), Some("llama_cpp"));
        assert_eq!(r.profile.matched, vec!["llama_cpp", "qwen3"]);
        assert_eq!(r.profile.sampling.temperature, Some(0.6));
        assert_eq!(r.source("sampling.temperature"), "model:qwen3");
        assert_eq!(r.profile.limits.window(), 16_384);
        assert_eq!(r.source("limits.served_window"), "probe");
        assert_eq!(r.profile.reasoning.replay, Replay::All);
        assert_eq!(r.source("reasoning.replay"), "server:llama_cpp");
        assert_eq!(r.profile.request.extra_body.get("cache_prompt"), Some(&json!(true)));
        assert_eq!(r.layers, vec!["default", "server:llama_cpp", "model:qwen3", "probe"]);

        // Ledger, user file, then config: each overrides the one before.
        let ledger = ledger::LedgerEntry { rejected_fields: ["parallel_tool_calls".to_string()].into(), ..Default::default() };
        let user = vec![("mine.json".to_string(), entry(json!({"name": "mine", "match": ["qwen3*"], "profile": {"sampling": {"temperature": 0.5}, "limits": {"context_window": 12000}}})), false)];
        let config = ProviderConfig { protocol: Protocol::Openai, base_url: "http://10.0.0.5:8080".into(), temperature: Some(0.3), ..ProviderConfig::default() };
        let reg = Registry::with_user(&config, user, vec![]);
        let r = reg.build("qwen3-30b", Some(&report), Some(&ledger));
        assert_eq!(r.profile.request.drop_fields, vec!["parallel_tool_calls"]);
        assert_eq!(r.source("request.drop_fields"), "ledger");
        assert_eq!(r.profile.sampling.temperature, Some(0.3), "explicit config wins");
        assert!(r.user_set("sampling.temperature"));
        assert_eq!(r.profile.limits.window(), 12_000, "a user window below the served one");
        assert_eq!(r.source("limits.context_window"), "user:mine.json");
        assert_eq!(r.profile.matched.last().unwrap(), "mine (mine.json)");
    }

    #[test]
    fn hosts_select_first_party_behaviour_without_a_probe() {
        let anthropic = registry("https://api.anthropic.com", Protocol::Anthropic).build("claude-opus-4-5", None, None);
        assert_eq!(anthropic.profile.server.as_deref(), Some("anthropic_api"));
        assert_eq!(anthropic.profile.sampling.mode, SamplingMode::ServerDefault);
        assert_eq!(anthropic.profile.reasoning.replay, Replay::All);
        assert_eq!(anthropic.profile.limits.window(), 200_000);
        let local = registry("http://192.168.1.20:8731", Protocol::Anthropic).build("my-model", None, None);
        assert_eq!(local.profile.server, None);
        assert_eq!(local.profile.matched, ["anthropic_compatible"], "how to speak to it is known, not what it is");
        assert_eq!(local.profile.sampling.temperature, Some(0.7));
        assert_eq!(local.profile.limits.window(), 32_768, "unknown and unprobed: the fallback, not 200k");
        // A Claude model behind a gateway keeps the server's sampling.
        let gateway = registry("http://litellm.local:4000", Protocol::Openai).build("anthropic.claude-sonnet-4-5", None, None);
        assert_eq!(gateway.profile.sampling.mode, SamplingMode::ServerDefault);
        assert!(gateway.profile.sampling.exclusive_temperature_top_p);
    }

    #[test]
    fn template_markers_match_a_renamed_model() {
        let reg = registry("http://10.0.0.9:8080", Protocol::Openai);
        let mut report = probe::ProbeReport::default();
        probe::parse_model_list(&json!({"data": [{"id": "my-house-model", "owned_by": "llamacpp"}]}), &mut report);
        report.props = probe::parse_props(&json!({"chat_template": "{%- if x %}<|start|>assistant<|channel|>analysis", "total_slots": 2}));
        let r = reg.build("my-house-model", Some(&report), None);
        assert!(r.profile.matched.contains(&"gpt-oss".to_string()), "{:?}", r.profile.matched);
        assert_eq!(r.profile.sampling.top_p, Some(1.0));
        reg.set_probe(report);
        assert_eq!(reg.slot_for("my-house-model", Lane::Main), Some(0));
        assert_eq!(reg.slot_for("my-house-model", Lane::Side), Some(1));
        assert_eq!(reg.slot_for("my-house-model", Lane::Agent), None);
    }

    #[test]
    fn a_refused_size_lowers_the_window_and_the_cache_monitor_speaks_once() {
        let reg = registry("http://10.0.0.5:8080", Protocol::Openai);
        assert_eq!(reg.window("m"), 32_768);
        assert!(reg.learn_window("m", 8_192));
        assert!(!reg.learn_window("m", 16_000));
        assert_eq!(reg.window("m"), 8_192);
        assert_eq!(reg.pending("m").unwrap().refused_window.unwrap().tokens, 8_192);
        // A prompt the server did read is proof that it holds more.
        reg.prove_window("m", 8_000);
        assert_eq!(reg.window("m"), 8_192);
        reg.prove_window("m", 9_000);
        assert_eq!(reg.window("m"), 32_768);
        let units = |n: usize| (0..n).map(|i| (i as u64, 4_000)).collect::<Vec<_>>();
        assert_eq!(reg.cache_before("m", units(3)), 0, "nothing to reuse on the first request");
        reg.cache_after("m", 100, 3_000);
        for step in 4..8 {
            assert!(reg.cache_before("m", units(step)) >= 3_000);
            reg.cache_after("m", 0, step * 1_000);
        }
        let notices = reg.take_notices();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("Prompt cache"));
        // The server's own count of the last prompt is the most it can reuse.
        assert!(reg.cache_before("m", units(8)) >= 7_000);
        reg.cache_after("m", 6_900, 7_100);
        assert_eq!(reg.cache_status("m").unwrap().last_expected, 7_000);
        reg.cache_before("m", units(20));
        reg.cache_after("m", 7_000, 7_200);
        assert_eq!(reg.cache_status("m").unwrap().last_expected, 7_100);
        assert!(reg.take_notices().is_empty());
    }

    #[test]
    fn one_odd_count_never_shrinks_the_window() {
        let reg = registry("http://10.0.0.5:8080", Protocol::Openai);
        // An estimate that is off by a constant share grows with the prompt.
        assert_eq!(reg.suspect_cut("m", 10_000, 20_000), CutVerdict::Watching);
        assert_eq!(reg.window("m"), 32_768);
        assert_eq!(reg.suspect_cut("m", 10_200, 20_500), CutVerdict::Watching, "too little was added to tell");
        assert_eq!(reg.suspect_cut("m", 12_000, 24_000), CutVerdict::Miscounted);
        assert_eq!(reg.window("m"), 32_768);
        // A count that stands still while more is sent is a cut.
        assert_eq!(reg.suspect_cut("m", 8_100, 20_000), CutVerdict::Watching);
        assert_eq!(reg.suspect_cut("m", 8_190, 24_000), CutVerdict::Cut(8_190));
        assert_eq!(reg.window("m"), 8_190);
        assert_eq!(reg.pending("m").and_then(|e| e.refused_window), None, "worked out, not told: this session only");
        // The server's own word settles it.
        reg.state_window("m", Some(65_536));
        assert_eq!(reg.window("m"), 65_536);
        assert_eq!(reg.suspect_cut("m", 8_100, 20_000), CutVerdict::Miscounted);
    }

    #[test]
    fn a_configured_window_belongs_to_the_configured_model() {
        let config = ProviderConfig { base_url: "http://10.0.0.5:8080".into(), protocol: Protocol::Openai, model: "big".into(), context_window: 500_000, ..ProviderConfig::default() };
        let reg = Registry::with_user(&config, vec![], vec![]);
        let mut report = probe::ProbeReport::default();
        probe::parse_model_list(&json!({"data": [{"id": "big", "context_length": 1_000_000}, {"id": "little", "context_length": 65_536}, {"id": "huge", "context_length": 2_000_000}, {"id": "quiet"}]}), &mut report);
        reg.set_probe(report);
        assert_eq!(reg.window("big"), 500_000, "the user's own limit holds for their model");
        assert_eq!(reg.window("little"), 65_536);
        assert_eq!(reg.window("huge"), 2_000_000);
        assert_eq!(reg.window("quiet"), 500_000, "nothing else is known about this one");
    }

    #[test]
    fn config_floats_serialize_as_written() {
        assert_eq!(f32_json(0.7).to_string(), "0.7");
        assert_eq!(f32_json(0.95).to_string(), "0.95");
        let reg = Registry::with_user(&ProviderConfig { temperature: Some(0.7), ..ProviderConfig::default() }, vec![], vec![]);
        assert_eq!(serde_json::to_string(&reg.build("x", None, None).profile.sampling.temperature).unwrap(), "0.7");
    }

    /// Per-vendor knowledge belongs in `assets/models.json`; code reads
    /// profile fields and server answers. Guard against a model or vendor
    /// name test creeping into the code.
    #[test]
    fn no_model_name_matching_outside_the_table() {
        let names = ["qwen", "llama", "deepseek", "kimi", "glm", "minimax", "gpt-oss", "mistral", "devstral", "gemma", "phi-", "claude-"];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in walkdir::WalkDir::new(&root).into_iter().filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(path).unwrap_or_default();
            // Test modules may name models in fixtures.
            let code = text.split("#[cfg(test)]").next().unwrap_or("");
            for (n, line) in code.lines().enumerate() {
                let lower = line.to_ascii_lowercase();
                let matching = lower.contains("contains(\"") || lower.contains("starts_with(\"") || lower.contains("== \"") || lower.contains("ends_with(\"");
                if matching && names.iter().any(|name| lower.contains(&format!("\"{name}")) || lower.contains(&format!("{name}\""))) {
                    offenders.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
                }
            }
        }
        assert!(offenders.is_empty(), "model-name matching outside assets/models.json:\n{}", offenders.join("\n"));
    }
}
