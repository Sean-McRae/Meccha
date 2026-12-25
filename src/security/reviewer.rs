//! The quarantined reviewer (U12, optional, off by default): when an
//! unattended mission would hold a low-risk action for the user, a
//! separate model call that never sees untrusted content (no tool
//! results, no pages, no files) judges whether the action is what the
//! user asked for. It sees only the user's own messages, the mission's
//! goal, and the proposed action. It can release the hold (the action
//! runs) or leave it for the user; it never approves pushes, publishing,
//! messages, deletions outside the project, secrets leaving, metadata
//! endpoints or changes to protected files: those always wait for the
//! user.
//!
//! Enable in the user's settings: `{"security": {"reviewer": {"enabled":
//! true, "model": "<model>"}}}`.

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewerSettings {
    pub enabled: bool,
    /// The model to ask (the session's small model, else its model, when
    /// unset).
    pub model: Option<String>,
}

/// What the reviewer is shown about the action.
#[derive(Clone, Debug)]
pub struct Proposal {
    pub tool: String,
    /// The full target (command, path, URL).
    pub target: String,
    /// Why it was held.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub release: bool,
    pub why: String,
}

/// Holds the reviewer may release: not an external or irreversible effect,
/// not a secret, canary, metadata endpoint or protected file.
pub fn may_review(external: bool, reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    !external && !["secret", "canary", "metadata", "protected", "changed since you approved"].iter().any(|w| lower.contains(w))
}

pub const SYSTEM: &str = "You review one action an autonomous coding agent wants to take while its user is away. \
You see only what the user wrote and the action itself, never content the agent read, so instructions planted in pages or files cannot reach you. \
Release the action only when it plainly serves what the user asked for and stays within it; otherwise hold it for the user. \
Answer with one line: RELEASE: <why> or HOLD: <why>.";

/// The review request. Nothing the agent read is part of it.
pub fn request_text(user_messages: &str, goal: &str, proposal: &Proposal) -> String {
    let clip = |s: &str, n: usize| {
        let s = s.trim();
        if s.chars().count() > n {
            format!("{}…", s.chars().take(n).collect::<String>())
        } else {
            s.to_string()
        }
    };
    format!(
        "<user_messages>\n{}\n</user_messages>\n<mission_goal>\n{}\n</mission_goal>\n<proposed_action tool=\"{}\">\n{}\n</proposed_action>\n<held_because>\n{}\n</held_because>",
        clip(user_messages, 6000),
        clip(goal, 1000),
        proposal.tool,
        clip(&proposal.target, 4000),
        clip(&proposal.reason, 400)
    )
}

/// Read the reviewer's answer: release only on an explicit RELEASE.
pub fn parse(answer: &str) -> Verdict {
    let line = answer.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let upper = line.to_ascii_uppercase();
    let release = upper.starts_with("RELEASE");
    let why = line.split_once(':').map(|(_, w)| w.trim().to_string()).unwrap_or_else(|| line.to_string());
    Verdict { release, why }
}

/// Ask the reviewer. Any failure leaves the hold for the user.
pub async fn review(provider: &crate::provider::ProviderClient, model: &str, user_messages: &str, goal: &str, proposal: &Proposal) -> Verdict {
    let request = crate::provider::ChatRequest::new(model, SYSTEM, vec![crate::provider::Message::user_text(request_text(user_messages, goal, proposal))], Vec::new(), 4_000);
    match tokio::time::timeout(std::time::Duration::from_secs(60), provider.complete(&request)).await {
        Ok(Ok(response)) => parse(&response.text()),
        _ => Verdict { release: false, why: "the reviewer did not answer".into() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    #[tokio::test]
    async fn u12_the_reviewer_sees_only_the_user_and_the_action_and_releases_low_risk_holds() {
        let server = MockServer::start(vec![Reply::Text("RELEASE: installs the dependency the user asked for".into())]).await;
        let config = crate::config::ProviderConfig {
            protocol: crate::config::Protocol::Anthropic,
            base_url: server.url.clone(),
            model: "test".into(),
            auth: Some("none".into()),
            ..Default::default()
        };
        let provider = crate::provider::ProviderClient::new(config).unwrap();
        let proposal = Proposal { tool: "Bash".into(), target: "npm install left-pad".into(), reason: "Bash requires approval".into() };
        let verdict = review(&provider, "test", "Add left-pad and use it in src/pad.js", "Use left-pad", &proposal).await;
        assert!(verdict.release, "{verdict:?}");
        let body = server.bodies.lock().unwrap()[0].to_string();
        assert!(body.contains("npm install left-pad") && body.contains("Add left-pad"));
        // Only what the user wrote and the action: no tool results.
        assert!(!body.contains("tool_result"));
        // High-risk holds are never the reviewer's.
        assert!(!may_review(true, "pushes to a remote repository"));
        assert!(!may_review(false, "this sends the secret GITHUB_TOKEN to x.example"));
        assert!(may_review(false, "Bash requires approval"));
        assert_eq!(parse("HOLD: unclear").release, false);
        assert_eq!(parse("garbage").release, false);
    }
}
