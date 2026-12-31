//! Learned skills, kept honest by evidence.
//!
//! Turning a session into a skill (`meccha evolve`, `/evolve`) writes a
//! proposal, not a skill: `.meccha/memory/inbox/skills/<name>/SKILL.md`,
//! with `derived_from:` naming the verified outcomes it rests on (a failing
//! command that later passed in that session, or a mission criterion the
//! harness verified). With no such outcome nothing is proposed. Adopting a
//! proposal (`/memory adopt <name>`, or Memory action=adopt_skill for the
//! main agent when the proposal is trusted) moves it to `.meccha/skills/`,
//! where it is in use at once (`abilities::take_up`).
//!
//! Each use of a skill is an episode (`skill`). A learned skill nobody has
//! used for `memory.skillDormantSessions` (10) sessions is only named with a
//! few words in the system prompt; what becomes of one an agent wrote itself
//! is in `skill_record`.

use super::episodes::{self, Event};
use super::{notes, project_root, Trust};
use anyhow::{anyhow, Result};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

pub fn proposals_dir(cwd: &Path) -> PathBuf {
    project_root(cwd).join("inbox/skills")
}

/// Verified outcomes of a session: `ep:` ids of its fail→pass transitions.
pub fn session_evidence(cwd: &Path, session_id: &str) -> Vec<String> {
    episodes::read_all(&project_root(cwd))
        .into_iter()
        .filter(|e| e.session == session_id && e.kind == "fail_to_pass")
        .map(|e| format!("ep:{}", e.id))
        .collect()
}

/// Untrusted when any event of the session was (web or third-party
/// content had entered it).
pub fn session_trust(cwd: &Path, session_id: &str) -> Trust {
    let tainted = episodes::read_all(&project_root(cwd)).iter().any(|e| e.session == session_id && e.trust == Trust::Untrusted);
    if tainted { Trust::Untrusted } else { Trust::Trusted }
}

/// Insert or replace frontmatter fields of a SKILL.md, keeping the rest.
fn with_fields(markdown: &str, set: &[(&str, String)]) -> String {
    let normalized = markdown.replace("\r\n", "\n");
    let (fields, body) = notes::parse_frontmatter(&normalized);
    let mut out = String::from("---\n");
    for (k, v) in &fields {
        if !set.iter().any(|(key, _)| key == k) {
            out.push_str(&format!("{k}: {v}\n"));
        }
    }
    for (k, v) in set {
        out.push_str(&format!("{k}: {v}\n"));
    }
    out.push_str("---\n");
    out.push_str(body.trim_start_matches('\n'));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Write a skill proposal resting on `evidence`. Refused without evidence.
pub fn propose(cwd: &Path, name: &str, markdown: &str, evidence: &[String], trust: Trust) -> Result<PathBuf> {
    let name = crate::evolve::sanitize_skill_name(name);
    if name.is_empty() {
        return Err(anyhow!("skill name is empty after sanitizing"));
    }
    if evidence.is_empty() {
        return Err(anyhow!(
            "no verified outcome to learn from: a skill needs a failing command that later passed in the session, or a mission criterion the harness verified"
        ));
    }
    let dir = proposals_dir(cwd).join(&name);
    super::clear::barred(&dir)?;
    std::fs::create_dir_all(&dir)?;
    let text = with_fields(
        markdown,
        &[
            ("derived_from", format!("[{}]", evidence.join(", "))),
            ("learned", chrono::Utc::now().format("%Y-%m-%d").to_string()),
            ("trust", trust.as_str().to_string()),
        ],
    );
    let path = dir.join("SKILL.md");
    std::fs::write(&path, text)?;
    crate::context::exclude_private_dir_from_git(cwd);
    Ok(path)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub name: String,
    pub description: String,
    pub evidence: Vec<String>,
    pub trust: Trust,
    pub path: PathBuf,
}

fn field(fields: &[(String, String)], key: &str) -> Option<String> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.trim().trim_matches('"').to_string())
}

/// Skill proposals waiting to be adopted.
pub fn pending(cwd: &Path) -> Vec<Pending> {
    let Ok(entries) = std::fs::read_dir(proposals_dir(cwd)) else { return Vec::new() };
    let mut out: Vec<Pending> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path().join("SKILL.md");
            let text = std::fs::read_to_string(&path).ok()?;
            let (fields, _) = notes::parse_frontmatter(&text);
            Some(Pending {
                name: e.file_name().to_string_lossy().to_string(),
                description: field(&fields, "description").unwrap_or_default(),
                evidence: field(&fields, "derived_from").map(|v| notes::parse_list(&v)).unwrap_or_default(),
                trust: field(&fields, "trust").and_then(|t| Trust::parse(&t)).unwrap_or_default(),
                path,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Adopt a proposal: it moves to `.meccha/skills/<name>/`. `by_user` may adopt an untrusted proposal; an agent may
/// not.
pub fn adopt(cwd: &Path, name: &str, by_user: bool) -> Result<PathBuf> {
    let name = crate::evolve::sanitize_skill_name(name);
    let Some(found) = pending(cwd).into_iter().find(|p| p.name == name) else {
        let names: Vec<String> = pending(cwd).into_iter().map(|p| p.name).collect();
        return Err(anyhow!("no skill proposal named {name} (pending: {})", if names.is_empty() { "none".to_string() } else { names.join(", ") }));
    };
    if found.trust == Trust::Untrusted && !by_user {
        return Err(anyhow!("{name} was learned from a session that took in web or third-party content; only the user can adopt it (/memory adopt {name})"));
    }
    let target = crate::evolve::skills_root(cwd).join(&name);
    if target.join("SKILL.md").exists() {
        return Err(anyhow!("a skill named {name} already exists in {}", target.display()));
    }
    std::fs::create_dir_all(&target)?;
    let text = std::fs::read_to_string(&found.path)?;
    let text = with_fields(&text, &[("adopted", chrono::Utc::now().format("%Y-%m-%d").to_string())]);
    std::fs::write(target.join("SKILL.md"), text)?;
    let _ = std::fs::remove_dir_all(found.path.parent().unwrap_or(&found.path));
    let root = project_root(cwd);
    let mut event = Event::new("skill_adopted", format!("adopted learned skill {name}"));
    event.data = serde_json::json!({"skill": name, "by_user": by_user});
    event.derived_from = found.evidence.clone();
    episodes::append_at(&root, "memory-skills", &super::SessionMemory::default(), event);
    Ok(target.join("SKILL.md"))
}

/// Lines for the inbox listing.
pub fn pending_lines(cwd: &Path) -> Vec<String> {
    pending(cwd)
        .iter()
        .map(|p| {
            let trust = if p.trust == Trust::Untrusted { " · untrusted, only the user can adopt it" } else { "" };
            format!("- skill {}: {} · evidence {}{trust}", p.name, crate::tools::truncate_text(&p.description, 160), p.evidence.join(", "))
        })
        .collect()
}

/// How a skill has been used: uses, the last one, and fixes that followed
/// a use in the same session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub uses: usize,
    pub last_used: Option<String>,
    pub fixes_after: usize,
}

pub fn usage(root: &Path) -> BTreeMap<String, Usage> {
    let mut out: BTreeMap<String, Usage> = BTreeMap::new();
    let mut active: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for event in episodes::read_all(root) {
        match event.kind.as_str() {
            "skill" => {
                let Some(name) = event.data.get("skill").and_then(|v| v.as_str()) else { continue };
                let entry = out.entry(name.to_string()).or_default();
                entry.uses += 1;
                entry.last_used = Some(event.ts.clone());
                active.entry(event.session.clone()).or_default().insert(name.to_string());
            }
            "fail_to_pass" => {
                for name in active.get(&event.session).cloned().unwrap_or_default() {
                    out.entry(name).or_default().fixes_after += 1;
                }
            }
            _ => {}
        }
    }
    out
}

/// Learned skills (with `derived_from:`) and those an agent made (`made`:
/// their names, and since when) not used in the last `sessions` sessions of
/// this project, for the prompt list.
pub fn dormant(cwd: &Path, skills: &[(String, PathBuf)], made: &BTreeMap<String, String>, sessions: usize) -> HashSet<String> {
    let mut out = HashSet::new();
    let learned: Vec<(String, String)> = skills
        .iter()
        .filter_map(|(name, path)| {
            if let Some(since) = made.get(name) {
                return Some((name.clone(), since.clone()));
            }
            let text = std::fs::read_to_string(path).ok()?;
            let (fields, _) = notes::parse_frontmatter(&text);
            field(&fields, "derived_from")?;
            Some((name.clone(), field(&fields, "adopted").or_else(|| field(&fields, "learned")).unwrap_or_default()))
        })
        .collect();
    if learned.is_empty() || sessions == 0 {
        return out;
    }
    let root = project_root(cwd);
    let events = episodes::read_all(&root);
    let used = usage(&root);
    // First event time of each working session (harness sessions excluded).
    let mut starts: BTreeMap<String, String> = BTreeMap::new();
    for e in events.iter().filter(|e| !e.session.starts_with("memory-")) {
        starts.entry(e.session.clone()).or_insert_with(|| e.ts.clone());
    }
    for (name, adopted) in learned {
        let since = used.get(&name).and_then(|u| u.last_used.clone()).unwrap_or_default().max(adopted);
        let later = starts.values().filter(|ts| ts.as_str() > since.as_str()).count();
        if later >= sessions {
            out.insert(name);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKILL: &str = "---\nname: fix-linker\ndescription: Fix a missing system linker\n---\n# Steps\n1. Install cc.\n";

    #[test]
    fn skills_need_evidence_and_are_adopted_from_the_inbox() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        assert!(propose(cwd, "fix-linker", SKILL, &[], Trust::Trusted).unwrap_err().to_string().contains("no verified outcome"));
        let ctx = crate::tools::tests::test_context(cwd);
        crate::memory::observe_tool(&ctx, "Bash", &serde_json::json!({"command": "cargo build"}), &crate::tools::ToolOutcome::err("error: linker `cc` not found\n\nExit code: 1"));
        crate::memory::observe_tool(&ctx, "Bash", &serde_json::json!({"command": "cargo build"}), &crate::tools::ToolOutcome::ok("Finished\n\nExit code: 0"));
        let evidence = session_evidence(cwd, &ctx.session_id);
        assert_eq!(evidence.len(), 1);
        let path = propose(cwd, "fix-linker", SKILL, &evidence, Trust::Trusted).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!("derived_from: [{}]", evidence[0])) && text.contains("name: fix-linker"), "{text}");
        assert!(!crate::evolve::skills_root(cwd).join("fix-linker").exists(), "a proposal, not a skill");
        assert_eq!(pending_lines(cwd).len(), 1);
        // An untrusted proposal: only the user adopts it.
        propose(cwd, "from-the-web", SKILL, &evidence, Trust::Untrusted).unwrap();
        assert!(adopt(cwd, "from-the-web", false).is_err());
        let adopted = adopt(cwd, "fix-linker", false).unwrap();
        assert!(std::fs::read_to_string(&adopted).unwrap().contains("adopted: "));
        assert_eq!(pending(cwd).len(), 1);
        adopt(cwd, "from-the-web", true).unwrap();
        assert!(pending(cwd).is_empty());
    }

    #[test]
    fn unused_learned_skills_go_dormant_and_uses_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let root = project_root(cwd);
        let skill_dir = crate::evolve::skills_root(cwd).join("fix-linker");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "---\nname: fix-linker\ndescription: d\nderived_from: [ep:x-1]\nadopted: 2026-01-01\n---\nbody").unwrap();
        let hand = crate::evolve::skills_root(cwd).join("handwritten");
        std::fs::create_dir_all(&hand).unwrap();
        std::fs::write(hand.join("SKILL.md"), "---\nname: handwritten\ndescription: d\n---\nbody").unwrap();
        let skills = vec![("fix-linker".to_string(), skill_dir.join("SKILL.md")), ("handwritten".to_string(), hand.join("SKILL.md"))];
        let event = |session: &str, ts: &str, kind: &str| {
            let mut e = Event::new(kind, "x");
            e.ts = ts.into();
            if kind == "skill" {
                e.data = serde_json::json!({"skill": "fix-linker"});
            }
            episodes::append_at(&root, session, &super::super::SessionMemory::default(), e).unwrap();
        };
        event("s0", "2026-02-01T00:00:00Z", "skill");
        event("s0", "2026-02-01T00:01:00Z", "fail_to_pass");
        for i in 1..=3 {
            event(&format!("s{i}"), &format!("2026-02-0{}T00:00:00Z", i + 1), "command");
        }
        assert_eq!(usage(&root)["fix-linker"], Usage { uses: 1, last_used: Some("2026-02-01T00:00:00Z".into()), fixes_after: 1 });
        assert!(dormant(cwd, &skills, &BTreeMap::new(), 4).is_empty());
        assert_eq!(dormant(cwd, &skills, &BTreeMap::new(), 3), HashSet::from(["fix-linker".to_string()]), "hand-written skills never go dormant");
    }
}
