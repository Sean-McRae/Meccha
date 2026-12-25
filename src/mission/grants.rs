//! What the user allowed one mission to do without asking them: commands in
//! this project while they are away, or calls like one it held. The answer
//! is kept in the mission's ledger and sealed for this session and mission
//! (see `talk::auth`), so only Meccha acting for the user can write one: a
//! ledger edited by an agent, or copied from elsewhere, allows nothing.

use super::*;
use crate::permissions::SessionGrant;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Allowed {
    /// Commands that work inside the project (`PermissionEngine::project_command`).
    Commands,
    /// Calls like one the user approved "for this mission".
    Like(SessionGrant),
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

fn verified<'a>(mission: &'a Mission, session_dir: &'a Path) -> impl Iterator<Item = &'a Allowed> + 'a {
    mission.ext.grants.iter().filter(move |g| crate::talk::auth::sealed("mission-grant", &text(mission, session_dir, &g.what, &g.at), &g.mac)).map(|g| &g.what)
}

pub fn commands_allowed(mission: &Mission, session_dir: &Path) -> bool {
    verified(mission, session_dir).any(|w| *w == Allowed::Commands)
}

pub fn likes(mission: &Mission, session_dir: &Path) -> Vec<SessionGrant> {
    verified(mission, session_dir).filter_map(|w| if let Allowed::Like(grant) = w { Some(grant.clone()) } else { None }).collect()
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
}
