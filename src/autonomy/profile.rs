//! Harness knobs and per-model profiles.
//!
//! Every number the autonomy layer uses that is worth tuning lives in
//! [`Knobs`]. A knob's value comes from, in order: the built-in default,
//! the `harness` section of the model's override file written by the
//! offline evolution loop (`<config dir>/models/<model>.json`, see
//! `crate::bench::evolve`), then the user's `"autonomy": {"knobs": {…}}` in
//! settings.json. The evolution
//! loop may change only the knobs in [`ALLOWLIST`], within their ranges; it
//! never touches sealed checks, bench tasks or graders, the permission
//! layer or the evidence model, and nothing changes Rust code at runtime.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// `"autonomy": {…}` in settings.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomySettings {
    /// Knob overrides (`{"continuations": 4, "attemptFanout": "1"}`); they
    /// win over the model's profile.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub knobs: Map<String, Value>,
    /// Models the mission auditor uses, in turn (a model other than the
    /// session's is preferred). Empty: the session's model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audit_models: Vec<String>,
    /// Use the `harness` section of the model's override file in
    /// `<config dir>/models/` (default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profiles: Option<bool>,
    /// Idle-time practice on tasks mined from the project's history, when
    /// the daemon has nothing else to run (default off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub practice: Option<bool>,
    /// Minutes between practice cycles (default 360).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub practice_interval_mins: Option<u64>,
    /// Tasks per practice cycle (default 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub practice_tasks: Option<usize>,
}

impl AutonomySettings {
    pub fn merge(&mut self, other: AutonomySettings) {
        for (k, v) in other.knobs {
            self.knobs.insert(k, v);
        }
        if !other.audit_models.is_empty() {
            self.audit_models = other.audit_models;
        }
        if other.profiles.is_some() {
            self.profiles = other.profiles;
        }
        if other.practice.is_some() {
            self.practice = other.practice;
        }
        if other.practice_interval_mins.is_some() {
            self.practice_interval_mins = other.practice_interval_mins;
        }
        if other.practice_tasks.is_some() {
            self.practice_tasks = other.practice_tasks;
        }
    }
    pub fn practice_enabled(&self) -> bool {
        self.practice.unwrap_or(false)
    }
    pub fn practice_interval_secs(&self) -> u64 {
        self.practice_interval_mins.unwrap_or(360).max(10) * 60
    }
    pub fn practice_batch(&self) -> usize {
        self.practice_tasks.unwrap_or(2).clamp(1, 20)
    }
}

/// How many attempts run side by side after a verified failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fanout {
    /// One at a time on a slow or saturated provider; a small team (up to
    /// [`AUTO_TEAM_MAX`]) where the swarm probe shows parallel headroom.
    Auto,
    Fixed(usize),
}

pub const AUTO_TEAM_MAX: usize = 3;

impl Fanout {
    pub fn parse(raw: &str) -> Option<Fanout> {
        let raw = raw.trim();
        if raw.eq_ignore_ascii_case("auto") {
            return Some(Fanout::Auto);
        }
        raw.parse::<usize>().ok().filter(|n| (1..=8).contains(n)).map(Fanout::Fixed)
    }
    pub fn label(self) -> String {
        match self {
            Fanout::Auto => "auto".into(),
            Fanout::Fixed(n) => n.to_string(),
        }
    }
}

/// The tunable harness settings (see the module docs for where each value
/// comes from).
#[derive(Clone, Debug, PartialEq)]
pub struct Knobs {
    /// "Keep going" continuations before the turn ends with open work
    /// (reset whenever the open work changes).
    pub continuations: usize,
    /// Independent audits in a row that find no fewer gaps before another way
    /// is tried.
    pub audit_rounds: usize,
    /// Attempts side by side after a verified failure.
    pub attempt_fanout: Fanout,
    /// Attempt summaries carried into a shift's ground truth.
    pub attempt_summaries: usize,
    /// Run agent checks against the pre-mission code too (fail-to-pass).
    pub differential_proof: bool,
    /// The auditor writes its expectations before it looks (one short call).
    pub preregister: bool,
    /// The auditor is asked to challenge what every account agrees on.
    pub challenge_consensus: bool,
    /// Write a hidden repo-grounded rubric for criteria without a check.
    pub rubrics: bool,
    /// Re-run met milestones' checks when a new criterion is met.
    pub revalidate_milestones: bool,
    /// Show the model its measured calibration history.
    pub calibration_line: bool,
    /// Keep time for the audit and report out of the working budget.
    pub audit_reserve: bool,
    /// With criteria met early and budget to spare, strengthen weak
    /// verification once before the audit.
    pub strengthen_on_slack: bool,
}

impl Default for Knobs {
    fn default() -> Self {
        Self {
            continuations: 3,
            audit_rounds: 2,
            attempt_fanout: Fanout::Auto,
            attempt_summaries: 3,
            differential_proof: true,
            preregister: true,
            challenge_consensus: true,
            rubrics: true,
            revalidate_milestones: true,
            calibration_line: true,
            audit_reserve: true,
            strengthen_on_slack: true,
        }
    }
}

/// One knob the evolution loop may change, and its legal values.
#[derive(Clone, Debug)]
pub struct KnobSpec {
    pub name: &'static str,
    pub kind: KnobKind,
    pub what: &'static str,
}

#[derive(Clone, Debug)]
pub enum KnobKind {
    Int { min: i64, max: i64 },
    Bool,
    /// `auto` or 1..=max.
    Fanout { max: usize },
}

/// Everything the offline evolution loop may change. Nothing else.
pub const ALLOWLIST: &[KnobSpec] = &[
    KnobSpec { name: "continuations", kind: KnobKind::Int { min: 1, max: 8 }, what: "keep-going continuations before a turn ends with open work" },
    KnobSpec { name: "auditRounds", kind: KnobKind::Int { min: 1, max: 4 }, what: "audits in a row that find no fewer gaps before another way is tried" },
    KnobSpec { name: "attemptFanout", kind: KnobKind::Fanout { max: 4 }, what: "attempts side by side after a verified failure (auto: by swarm headroom)" },
    KnobSpec { name: "attemptSummaries", kind: KnobKind::Int { min: 0, max: 6 }, what: "attempt summaries carried into a shift" },
    KnobSpec { name: "differentialProof", kind: KnobKind::Bool, what: "run checks on the pre-mission code too (fail-to-pass)" },
    KnobSpec { name: "preregister", kind: KnobKind::Bool, what: "auditor writes expectations before looking" },
    KnobSpec { name: "challengeConsensus", kind: KnobKind::Bool, what: "auditor challenges what every account agrees on" },
    KnobSpec { name: "rubrics", kind: KnobKind::Bool, what: "hidden repo-grounded rubric for criteria without a check" },
    KnobSpec { name: "revalidateMilestones", kind: KnobKind::Bool, what: "re-run met milestones' checks at each new milestone" },
    KnobSpec { name: "calibrationLine", kind: KnobKind::Bool, what: "show the model its measured estimate and done-claim history" },
    KnobSpec { name: "auditReserve", kind: KnobKind::Bool, what: "reserve time for the audit and report" },
    KnobSpec { name: "strengthenOnSlack", kind: KnobKind::Bool, what: "strengthen weak verification once when budget is to spare" },
];

pub fn spec(name: &str) -> Option<&'static KnobSpec> {
    ALLOWLIST.iter().find(|s| s.name == name)
}

/// Validate one knob value against the allowlist; returns it normalized.
pub fn validate(name: &str, value: &Value) -> Result<Value, String> {
    let spec = spec(name).ok_or_else(|| format!("'{name}' is not an evolvable knob (allowed: {})", ALLOWLIST.iter().map(|s| s.name).collect::<Vec<_>>().join(", ")))?;
    match spec.kind {
        KnobKind::Int { min, max } => {
            let n = value.as_i64().or_else(|| value.as_str().and_then(|s| s.trim().parse().ok())).ok_or_else(|| format!("{name} must be a whole number"))?;
            if n < min || n > max {
                return Err(format!("{name} must be between {min} and {max}"));
            }
            Ok(json!(n))
        }
        KnobKind::Bool => value.as_bool().or_else(|| value.as_str().and_then(|s| s.trim().parse().ok())).map(Value::Bool).ok_or_else(|| format!("{name} must be true or false")),
        KnobKind::Fanout { max } => {
            let raw = value.as_str().map(str::to_string).or_else(|| value.as_u64().map(|n| n.to_string())).unwrap_or_default();
            match Fanout::parse(&raw) {
                Some(Fanout::Fixed(n)) if n > max => Err(format!("{name} must be auto or 1..{max}")),
                Some(f) => Ok(json!(f.label())),
                None => Err(format!("{name} must be auto or 1..{max}")),
            }
        }
    }
}

impl Knobs {
    /// Apply a JSON map of knob values (unknown or invalid entries are
    /// skipped and returned as warnings).
    pub fn apply(&mut self, map: &Map<String, Value>) -> Vec<String> {
        let mut warnings = Vec::new();
        for (name, value) in map {
            let value = match validate(name, value) {
                Ok(v) => v,
                Err(e) => {
                    warnings.push(e);
                    continue;
                }
            };
            let int = || value.as_i64().unwrap_or(0).max(0) as usize;
            let flag = || value.as_bool().unwrap_or(false);
            match name.as_str() {
                "continuations" => self.continuations = int(),
                "auditRounds" => self.audit_rounds = int(),
                "attemptFanout" => self.attempt_fanout = Fanout::parse(value.as_str().unwrap_or("auto")).unwrap_or(Fanout::Auto),
                "attemptSummaries" => self.attempt_summaries = int(),
                "differentialProof" => self.differential_proof = flag(),
                "preregister" => self.preregister = flag(),
                "challengeConsensus" => self.challenge_consensus = flag(),
                "rubrics" => self.rubrics = flag(),
                "revalidateMilestones" => self.revalidate_milestones = flag(),
                "calibrationLine" => self.calibration_line = flag(),
                "auditReserve" => self.audit_reserve = flag(),
                "strengthenOnSlack" => self.strengthen_on_slack = flag(),
                _ => {}
            }
        }
        warnings
    }

    /// The knobs as a JSON map (allowlisted names).
    pub fn to_map(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("continuations".into(), json!(self.continuations));
        map.insert("auditRounds".into(), json!(self.audit_rounds));
        map.insert("attemptFanout".into(), json!(self.attempt_fanout.label()));
        map.insert("attemptSummaries".into(), json!(self.attempt_summaries));
        map.insert("differentialProof".into(), json!(self.differential_proof));
        map.insert("preregister".into(), json!(self.preregister));
        map.insert("challengeConsensus".into(), json!(self.challenge_consensus));
        map.insert("rubrics".into(), json!(self.rubrics));
        map.insert("revalidateMilestones".into(), json!(self.revalidate_milestones));
        map.insert("calibrationLine".into(), json!(self.calibration_line));
        map.insert("auditReserve".into(), json!(self.audit_reserve));
        map.insert("strengthenOnSlack".into(), json!(self.strengthen_on_slack));
        map
    }

    /// Short stable hash of the values (for a bench run's harness revision).
    pub fn hash(&self) -> String {
        let text = serde_json::to_string(&self.to_map()).unwrap_or_default();
        crate::evidence::sha256_hex(text.as_bytes())[..10].to_string()
    }

    /// Defaults, then the model's profile, then the user's overrides.
    pub fn resolve(config_dir: &Path, settings: &AutonomySettings, model: &str) -> Knobs {
        let mut knobs = Knobs::default();
        if settings.profiles.unwrap_or(true) {
            if let Some(section) = load_harness(config_dir, model) {
                knobs.apply(&section.knobs);
            }
        }
        knobs.apply(&settings.knobs);
        knobs
    }

    /// The knobs for a runtime and model.
    pub fn for_runtime(runtime: &crate::runtime::Runtime, model: &str) -> Knobs {
        Knobs::resolve(&runtime.config_dir, &runtime.loaded.settings.autonomy, model)
    }
}

// ───────────────────────────── profiles ─────────────────────────────
//
// The evolution loop's output is one *model override file* per model:
//
//     <config dir>/models/<model slug>.json
//     {"id": "<model id>", "harness": {"continuations": 4, …, "evolved": {…}}}
//
// It is shaped as a user override of the single model-profile table (one
// entry per model, with extension sections such as `tools` and `harness`):
// this layer owns only the `harness` section ([`HarnessSection`]), reads
// only that section, and when it writes the file it keeps every other key
// that is already there.

/// Provenance of evolved knob values: what they were accepted on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evolved {
    /// The archive variant the values came from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub variant: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suite: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub accepted_at: String,
    /// Held-out, regression and canary figures they were accepted on.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evidence: String,
}

/// The `harness` section of a model's profile: allowlisted knob values
/// (camelCase names, as in [`ALLOWLIST`]) plus their provenance.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HarnessSection {
    #[serde(flatten)]
    pub knobs: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evolved: Option<Evolved>,
}

/// One model override file. `rest` keeps the sections this layer does not
/// own (`tools`, matching rules, anything else) unchanged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelOverride {
    pub id: String,
    #[serde(default)]
    pub harness: HarnessSection,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// File-name-safe form of a model name.
pub fn model_slug(model: &str) -> String {
    let slug: String = model
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    let slug = slug.trim_matches('.').to_string();
    if slug.is_empty() {
        "default".to_string()
    } else {
        slug
    }
}

pub fn overrides_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("models")
}

pub fn override_path(config_dir: &Path, model: &str) -> PathBuf {
    overrides_dir(config_dir).join(format!("{}.json", model_slug(model)))
}

/// The model's `harness` section, if its override file has one.
pub fn load_harness(config_dir: &Path, model: &str) -> Option<HarnessSection> {
    let text = std::fs::read_to_string(override_path(config_dir, model)).ok()?;
    let file: ModelOverride = serde_json::from_str(&text).ok()?;
    (file.id == model || model_slug(&file.id) == model_slug(model)).then_some(file.harness)
}

/// Write the model's `harness` section, keeping the rest of its override
/// file. Only allowlisted knobs in range are written.
pub fn save_harness(config_dir: &Path, model: &str, section: &HarnessSection) -> anyhow::Result<PathBuf> {
    let path = override_path(config_dir, model);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file: ModelOverride = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    file.id = model.to_string();
    let mut knobs = Map::new();
    for (name, value) in &section.knobs {
        knobs.insert(name.clone(), validate(name, value).map_err(anyhow::Error::msg)?);
    }
    file.harness = HarnessSection { knobs, evolved: section.evolved.clone() };
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_string_pretty(&file)?)?;
    std::fs::rename(&temp, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knobs_come_from_defaults_then_the_models_harness_section_then_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = AutonomySettings::default();
        assert_eq!(Knobs::resolve(dir.path(), &settings, "m"), Knobs::default());
        let mut knobs = Map::new();
        knobs.insert("continuations".into(), json!(5));
        knobs.insert("rubrics".into(), json!(false));
        // Another section of the same override file is kept.
        let path = override_path(dir.path(), "org/m:7b");
        assert!(path.ends_with("models/org_m_7b.json"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"id": "org/m:7b", "tools": {"editFormat": "diff"}}"#).unwrap();
        let section = HarnessSection { knobs, evolved: Some(Evolved { variant: "v3".into(), ..Default::default() }) };
        save_harness(dir.path(), "org/m:7b", &section).unwrap();
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["tools"]["editFormat"], "diff");
        assert_eq!(written["harness"]["continuations"], 5);
        assert_eq!(written["harness"]["evolved"]["variant"], "v3");
        assert_eq!(load_harness(dir.path(), "org/m:7b").unwrap(), section);
        // Nothing outside the allowlist is written.
        let mut bad = Map::new();
        bad.insert("permissionMode".into(), json!("bypass"));
        assert!(save_harness(dir.path(), "org/m:7b", &HarnessSection { knobs: bad, evolved: None }).is_err());
        let resolved = Knobs::resolve(dir.path(), &settings, "org/m:7b");
        assert_eq!((resolved.continuations, resolved.rubrics), (5, false));
        // Another model is unaffected.
        assert_eq!(Knobs::resolve(dir.path(), &settings, "other"), Knobs::default());
        settings.knobs.insert("continuations".into(), json!(2));
        assert_eq!(Knobs::resolve(dir.path(), &settings, "org/m:7b").continuations, 2);
        settings.profiles = Some(false);
        assert!(Knobs::resolve(dir.path(), &settings, "org/m:7b").rubrics);
    }

    #[test]
    fn only_allowlisted_knobs_in_range_are_accepted() {
        assert!(validate("continuations", &json!(9)).is_err());
        assert!(validate("permissionMode", &json!("bypass")).is_err());
        assert_eq!(validate("attemptFanout", &json!(2)).unwrap(), json!("2"));
        assert_eq!(validate("attemptFanout", &json!("auto")).unwrap(), json!("auto"));
        assert!(validate("attemptFanout", &json!(9)).is_err());
        let mut knobs = Knobs::default();
        let mut map = Map::new();
        map.insert("sealedChecks".into(), json!(false));
        map.insert("auditRounds".into(), json!(3));
        let warnings = knobs.apply(&map);
        assert_eq!(warnings.len(), 1);
        assert_eq!(knobs.audit_rounds, 3);
        // Round trip.
        let mut again = Knobs::default();
        again.apply(&knobs.to_map());
        assert_eq!(again, knobs);
        assert_ne!(knobs.hash(), Knobs::default().hash());
    }
}
