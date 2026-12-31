//! What the user allowed one mission to do without asking them: commands in
//! this project while they are away, or calls like one it held. The answer
//! is kept in the mission's ledger and sealed for this session and mission
//! (see `talk::auth`), so only Meccha acting for the user can write one: a
//! ledger edited by an agent, or copied from elsewhere, allows nothing.

use super::*;
use crate::permissions::acts::{self, sending::Sending};
use crate::permissions::SessionGrant;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Allowed {
    /// Commands that work inside the project (`PermissionEngine::project_command`).
    Commands,
    /// Calls like one the user approved "for this mission".
    Like(SessionGrant),
    /// Sending or publishing at this place, to these; to nobody in
    /// particular when that is empty.
    Sends { place: String, to: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MissionGrant {
    pub what: Allowed,
    pub at: String,
    #[serde(default)]
    mac: String,
}

fn text(mission: &Mission, session_dir: &Path, what: &Allowed, at: &str) -> String {
    let what = serde_json::to_string(what).unwrap_or_default();
    format!("{}\0{}\0{at}\0{what}", crate::talk::auth::binding(session_dir), mission.created_at)
}

/// The user allows `what` for this mission. Callers act on the user's own
/// key, flag or request; nothing an agent calls reaches this.
pub fn allow(mission: &mut Mission, session_dir: &Path, what: Allowed) {
    if verified(mission, session_dir).any(|w| *w == what) {
        return;
    }
    let at = now_iso();
    let Some(mac) = crate::talk::auth::seal("mission-grant", &text(mission, session_dir, &what, &at)) else { return };
    let line = match &what {
        Allowed::Commands => "commands in this project run without asking while the user is away".to_string(),
        Allowed::Like(grant) => format!("{} run without asking in this mission", grant.describe()),
        Allowed::Sends { place, to } => format!("this mission may {}", goes(place, to)),
    };
    mission.ext.record("approved", "user", &line);
    mission.ext.grants.push(MissionGrant { what, at, mac });
    mission.touch();
}

/// Commands wait for the user again.
pub fn withdraw_commands(mission: &mut Mission) {
    mission.ext.grants.retain(|g| g.what != Allowed::Commands);
    mission.ext.record("control", "user", "commands wait for the user again");
    mission.touch();
}

/// What it sends waits for the user again.
/// The same is not asked beforehand again.
pub fn withdraw_sends(mission: &mut Mission) {
    let taken = std::mem::take(&mut mission.ext.grants).into_iter().filter_map(|grant| match grant.what {
        Allowed::Sends { place, to } => Some((place, to)),
        _ => {
            mission.ext.grants.push(grant);
            None
        }
    });
    let taken: Vec<_> = taken.collect();
    mission.ext.asked_each_time.extend(taken);
    mission.ext.record("control", "user", "sending waits for the user again");
    mission.touch();
}

fn verified<'a>(mission: &'a Mission, session_dir: &'a Path) -> impl Iterator<Item = &'a Allowed> + 'a {
    mission.ext.grants.iter().filter(move |g| crate::talk::auth::sealed("mission-grant", &text(mission, session_dir, &g.what, &g.at), &g.mac)).map(|g| &g.what)
}

pub fn commands_allowed(mission: &Mission, session_dir: &Path) -> bool {
    verified(mission, session_dir).any(|w| *w == Allowed::Commands)
}

pub fn likes(mission: &Mission, session_dir: &Path) -> Vec<SessionGrant> {
    verified(mission, session_dir).filter_map(|w| if let Allowed::Like(grant) = w { Some(grant.clone()) } else { None }).collect()
}

/// What a mission that goes on in another session takes along.
pub fn carried(mission: &Mission, session_dir: &Path) -> Vec<Allowed> {
    verified(mission, session_dir).filter(|w| **w != Allowed::Commands).cloned().collect()
}

/// `/mission sending off` and `/mission commands off`: a yes that is taken
/// back stops counting now, also while a turn runs. `None` for anything else,
/// and where there is no mission.
pub fn take_back(words: &str, state: &crate::tools::AppState, session_dir: Option<&Path>) -> Option<&'static str> {
    let words: Vec<String> = words.split_whitespace().map(str::to_ascii_lowercase).collect();
    let [what, off] = words.as_slice() else { return None };
    if !matches!(off.as_str(), "off" | "no" | "false") {
        return None;
    }
    let said = {
        let mut guard = state.mission.lock().unwrap_or_else(|p| p.into_inner());
        let mission = guard.as_mut()?;
        match what.as_str() {
            "sending" => {
                withdraw_sends(mission);
                "Everything this mission sends waits for you again"
            }
            "commands" => {
                withdraw_commands(mission);
                "Commands wait for you while you are away"
            }
            _ => return None,
        }
    };
    if let Some(dir) = session_dir {
        let _ = state.captured().save(dir);
    }
    Some(said)
}

// ── Sending ─────────────────────────────────────────────────────────────

/// One place where the mission is going to send something, and who gets it
/// there, as the agent names it beforehand (`GoalUpdate`, `sends`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ToSend {
    pub place: String,
    #[serde(rename = "recipient")]
    pub to: String,
    pub what: String,
}

/// The question about them, and what a yes means.
pub const SENDS_QUESTION: &str = "Let this mission send without asking you each time?";
pub const SENDS_NOTE: &str = "yes counts for every message there until this mission ends; other people and places, paying, deleting and sharing are still asked";
pub const SENDS_NO: &str = "No, ask me each time";

pub fn to_send(input: &Value) -> Result<Vec<ToSend>> {
    const HOW: &str = "'sends' is a list like [{\"place\": \"mail.example\", \"recipient\": \"anna@example.com\", \"what\": \"the weekly report\"}]";
    let all = match input.get("sends") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(all)) => all.as_slice(),
        Some(one @ Value::Object(_)) => std::slice::from_ref(one),
        Some(_) => bail!(HOW),
    };
    let text = |v: &Value| v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: Vec<ToSend> = Vec::new();
    for item in all {
        let to = match &item["recipient"] {
            Value::Array(people) => people.iter().map(text).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", "),
            one => text(one),
        };
        let one = ToSend { place: place_of(&text(&item["place"])), to, what: text(&item["what"]) };
        if one.place.is_empty() {
            bail!("{HOW}: each names its place, a site or a program");
        }
        if !out.contains(&one) {
            out.push(one);
        }
    }
    Ok(out)
}

/// An address of a page stands for its site.
fn place_of(said: &str) -> String {
    let address = said.contains("://") || said.contains('/') && said.contains('.') && !said.contains(' ');
    let whole = if said.contains("://") { said.to_string() } else { format!("https://{said}") };
    address.then(|| crate::tools::browser::site_of(&whole)).flatten().unwrap_or_else(|| said.to_string())
}

impl ToSend {
    /// The line the user reads: what goes to whom, and where.
    pub fn sentence(&self) -> String {
        Sending { place: self.place.clone(), to: self.to.clone(), what: self.what.clone(), ..Sending::default() }.sentence()
    }

    pub fn goes(&self) -> String {
        goes(&self.place, &self.to)
    }

    /// The press this will be, to ask the user's rules about it.
    pub fn as_call(&self) -> (&'static str, Value) {
        let site = !self.place.contains(' ') && (self.place.contains(['.', ':']) || self.place == "localhost");
        let (tool, put) = if site { ("Browser", "@page") } else { ("Computer", "@desk") };
        (tool, json!({"action": "click", "index": 0, "program": self.place, put: {"acts": [acts::POSTS], "sites": [self.place], "sends": [{"place": self.place, "to": self.to}], "alone": true}}))
    }
}

/// "send to Anna on mail.example".
fn goes(place: &str, to: &str) -> String {
    let place = crate::tools::browser::site_name(place);
    let at = if place.contains(['.', ':']) { "on" } else { "in" };
    match to {
        "" => format!("send or publish {at} {place}"),
        // A web hook: whose it is stands in its path.
        path if path.starts_with('/') => format!("send to {place}{path}"),
        _ => format!("send to {to} {at} {place}"),
    }
}

fn same_place(a: &str, b: &str) -> bool {
    let plain = |t: &str| {
        let t = t.trim().to_lowercase();
        t.strip_prefix("www.").map(str::to_string).unwrap_or(t)
    };
    plain(a) == plain(b)
}

/// The same people in any order.
fn same_people(a: &str, b: &str) -> bool {
    if a.starts_with('/') || b.starts_with('/') {
        return a == b;
    }
    let each = |t: &str| t.split([',', ';']).map(|one| one.trim().to_lowercase()).filter(|one| !one.is_empty()).collect::<BTreeSet<_>>();
    a.is_empty() == b.is_empty() && each(a) == each(b)
}

/// Where the user said this mission may send, and to whom.
pub fn sends(mission: &Mission, session_dir: &Path) -> Vec<(String, String)> {
    verified(mission, session_dir).filter_map(|w| if let Allowed::Sends { place, to } = w { Some((place.clone(), to.clone())) } else { None }).collect()
}

pub fn may_send(mission: &Mission, session_dir: &Path, one: &ToSend) -> bool {
    sends(mission, session_dir).iter().any(|(place, to)| same_place(place, &one.place) && same_people(to, &one.to))
}

/// The grant for all a placed call sends, when every one goes where the user
/// said it may. Who gets it is what the page or window itself shows: where
/// that cannot be read, or not to its end, or the call does more than send,
/// there is none.
pub fn covered(given: &[(String, String)], tool: &str, placed: &Value) -> Option<SessionGrant> {
    if !acts::may_last(tool, placed) {
        return None;
    }
    all_given(given, acts::sending::of_call(tool, placed)).map(|to| SessionGrant::Sending { tool: tool.to_string(), to })
}

/// The places and people of `sends`, when there are some and every one is
/// among those given.
pub fn all_given(given: &[(String, String)], sends: Vec<Sending>) -> Option<Vec<(String, String)>> {
    let mut to: Vec<(String, String)> = Vec::new();
    for one in sends {
        let whom = one.whom();
        let known = !one.place.is_empty() && whom != "?" && !whom.contains('…');
        if !known || !given.iter().any(|(place, to)| same_place(place, &one.place) && same_people(to, &whom)) {
            return None;
        }
        if !to.contains(&(one.place.clone(), whom.clone())) {
            to.push((one.place, whom));
        }
    }
    (!to.is_empty()).then_some(to)
}

/// The same as facts for the program that leads the session: the place as a
/// person reads it, and nobody in particular as "".
pub fn sends_facts(mission: &Mission, session_dir: &Path) -> Vec<Value> {
    if mission.status == "done" {
        return Vec::new();
    }
    sends(mission, session_dir).iter().map(|(place, to)| json!({"place": crate::tools::browser::site_name(place), "recipient": to})).collect()
}

/// The line about it in the mission's text for the agent.
pub(super) fn sends_line(mission: &Mission) -> Option<String> {
    let all: Vec<String> = mission.ext.grants.iter().filter_map(|g| if let Allowed::Sends { place, to } = &g.what { Some(goes(place, to)) } else { None }).collect();
    (!all.is_empty()).then(|| format!("The person allows this mission, without asking them: {}. Whatever else sends is asked or held.\n", all.join("; ")))
}

/// The question at the start of a mission, in the user's words, and what its
/// two answers mean.
pub const QUESTION: &str = "Run commands in this project without asking while you are away?";
pub const QUESTION_NOTE: &str = "Tests, builds and scripts. Pushes, deploys, messages and anything outside this folder still wait for you.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sealed_answer_for_this_mission_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = Mission::new("Make the tests pass");
        assert!(!commands_allowed(&m, dir.path()));
        // Written into the ledger by anyone else.
        m.ext.grants.push(MissionGrant { what: Allowed::Commands, at: now_iso(), mac: "00".into() });
        assert!(!commands_allowed(&m, dir.path()));
        m.ext.grants.clear();
        allow(&mut m, dir.path(), Allowed::Commands);
        allow(&mut m, dir.path(), Allowed::Like(SessionGrant::BashPrefix("git push".into())));
        assert!(commands_allowed(&m, dir.path()) && likes(&m, dir.path()).len() == 1);
        // It survives the ledger's file, and means nothing elsewhere.
        let saved: Mission = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert!(commands_allowed(&saved, dir.path()));
        let other = tempfile::tempdir().unwrap();
        assert!(!commands_allowed(&saved, other.path()));
        // One answer never becomes another.
        let mut turned = saved.clone();
        turned.ext.grants.remove(0);
        turned.ext.grants[0].what = Allowed::Commands;
        assert!(!commands_allowed(&turned, dir.path()));
        // An agent's GoalUpdate has no way to set one.
        apply_goal_fields(&mut m, &json!({"charter": {"grants": [{"what": "commands"}], "unattended": true}, "grants": [{"what": "commands"}]}), false).unwrap();
        assert_eq!(m.ext.grants.len(), 2);
        withdraw_commands(&mut m);
        assert!(!commands_allowed(&m, dir.path()) && likes(&m, dir.path()).len() == 1);
    }

    #[test]
    fn a_yes_to_sending_is_for_this_place_and_these_people() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = Mission::new("Send Anna the report every Friday");
        let named = to_send(&json!({"sends": [{"place": "https://mail.example/compose?x=1", "recipient": ["Anna", "ben@example.com"], "what": "the\nreport"}, {"place": "Mail", "recipient": "Anna"}, {"place": "blog.example"}]})).unwrap();
        assert_eq!(named.iter().map(ToSend::goes).collect::<Vec<_>>(), ["send to Anna, ben@example.com on mail.example", "send to Anna in Mail", "send or publish on blog.example"]);
        assert_eq!(named[0].sentence(), "Sends to Anna, ben@example.com on mail.example: “the report”");
        assert_eq!((named[0].as_call().0, named[1].as_call().0), ("Browser", "Computer"));
        assert!(to_send(&json!({"sends": [{"recipient": "Anna"}]})).is_err() && to_send(&json!({"sends": "Anna"})).is_err());

        for one in &named {
            assert!(!may_send(&m, dir.path(), one));
            allow(&mut m, dir.path(), Allowed::Sends { place: one.place.clone(), to: one.to.clone() });
            assert!(may_send(&m, dir.path(), one));
        }
        let press = |tool: &str, acts: &[&str], sends: Value| {
            let sites: Vec<Value> = sends.as_array().unwrap().iter().map(|s| s["place"].clone()).collect();
            json!({"action": "click", "index": 3, (if tool == "Browser" { "@page" } else { "@desk" }): {"acts": acts, "sites": sites, "sends": sends, "alone": true}})
        };
        let sends_of = |m: &Mission| super::sends(m, dir.path());
        let given = |m: &Mission, tool: &str, acts: &[&str], sends: Value| covered(&sends_of(m), tool, &press(tool, acts, sends)).is_some();
        let posts = [acts::POSTS];
        // As the page shows them, in any order.
        assert!(given(&m, "Browser", &posts, json!([{"place": "mail.example", "to": "Ben@example.com, Anna"}])));
        assert!(given(&m, "Computer", &posts, json!([{"place": "Mail", "to": "Anna"}])));
        assert!(given(&m, "Browser", &posts, json!([{"place": "blog.example"}])));
        for (tool, acts, sends) in [
            // Somebody else, one more, somewhere else, or not to be read.
            ("Browser", &posts[..], json!([{"place": "mail.example", "to": "Anna"}])),
            ("Browser", &posts, json!([{"place": "mail.example", "to": "Anna, ben@example.com, eve@example.com"}])),
            ("Browser", &posts, json!([{"place": "mail.example.evil.example", "to": "Anna, ben@example.com"}])),
            ("Browser", &posts, json!([{"place": "blog.example", "to": "Anna"}])),
            ("Browser", &posts, json!([{"place": "blog.example", "unsure": true}])),
            ("Computer", &posts, json!([{"place": "Mail", "unsure": true, "title": "Anna"}])),
            ("Computer", &posts, json!([{"place": "Mail", "to": "Anna"}, {"place": "Mail", "to": "Eve"}])),
            // More than sending.
            ("Computer", &[acts::POSTS, acts::SPENDS], json!([{"place": "Mail", "to": "Anna"}])),
            ("Computer", &[acts::SPENDS], json!([{"place": "Mail", "to": "Anna"}])),
        ] {
            assert!(!given(&m, tool, acts, sends.clone()), "{tool} {acts:?} {sends}");
        }
        // It goes along to the mission's next session, and nowhere else.
        assert_eq!(carried(&m, dir.path()).len(), 3);
        assert!(carried(&m, tempfile::tempdir().unwrap().path()).is_empty());
        let mut own = m.clone();
        own.ext.grants.iter_mut().for_each(|g| g.what = Allowed::Sends { place: "Mail".into(), to: "Eve".into() });
        assert!(sends(&own, dir.path()).is_empty(), "nobody writes one into the ledger");
        assert!(sends_line(&m).unwrap().contains("send to Anna in Mail"));
        assert_eq!(sends_facts(&m, dir.path())[1..], [json!({"place": "Mail", "recipient": "Anna"}), json!({"place": "blog.example", "recipient": ""})]);
        allow(&mut m, dir.path(), Allowed::Commands);
        withdraw_sends(&mut m);
        assert!(sends(&m, dir.path()).is_empty() && sends_line(&m).is_none() && sends_facts(&m, dir.path()).is_empty());
        assert!(commands_allowed(&m, dir.path()) && m.ext.asked_each_time.len() == 3);
    }
}
