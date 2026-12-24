//! The organization's seam to the shared findings board on Talk.
//!
//! The organization produces findings other agents should see (a merge
//! gate's advisory review findings, refuted predictions) and its workers
//! benefit from findings posted elsewhere. The board itself is the talk
//! layer's (`talk::post_finding` / `talk::findings_for`): a finding is a
//! one-way fact about files, delivered once to every identity whose scope
//! overlaps them, in its acked inbox. These two functions are the only
//! place the organization talks to it.

use crate::tools::ToolContext;

/// A finding the organization would share: who found it, about what, and
/// the evidence Meccha confirmed for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finding {
    pub by: String,
    pub task: String,
    pub text: String,
    pub paths: Vec<String>,
    pub evidence: Vec<String>,
}

/// Share findings on the project's findings board. One without paths
/// reaches no one, so it is not posted; the same finding is posted once.
pub fn publish(ctx: &ToolContext, findings: &[Finding]) {
    let store = crate::talk::store_for(&ctx.cwd);
    for f in findings.iter().filter(|f| !f.paths.is_empty() && !f.text.trim().is_empty()) {
        // An identity on Talk speaks for itself; anything else (the merge
        // gate's reviewer) is Meccha's, labelled with who found it.
        let (author, text) = if store.identity(&f.by).is_some() {
            (f.by.clone(), f.text.clone())
        } else {
            let who = if f.task.is_empty() { f.by.clone() } else { format!("{} on {}", f.by, f.task) };
            (crate::talk::HARNESS.to_string(), format!("{who}: {}", f.text))
        };
        let _ = crate::talk::post_finding(&store, &author, &text, "", &f.paths, &f.evidence, false);
    }
}

/// Findings that bear on a file scope, one line each, for the prompt of
/// an agent that is not on Talk (those get them in their inbox).
pub fn for_scope(ctx: &ToolContext, scope: &[String]) -> Vec<String> {
    let store = crate::talk::store_for(&ctx.cwd);
    if scope.is_empty() || !store.exists() {
        return Vec::new();
    }
    crate::talk::findings_for(&store, scope, 0).iter().map(crate::talk::deliver::finding_line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_organization_shares_findings_on_talk_and_reads_them_back_by_scope() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let review = Finding { by: "reviewer".into(), task: "T3".into(), text: "lex() drops the last byte".into(), paths: vec!["src/parser/**".into()], evidence: Vec::new() };
        let nowhere = Finding { by: "reviewer".into(), text: "no files named".into(), ..Default::default() };
        publish(&ctx, &[review.clone(), nowhere]);
        publish(&ctx, &[review]);
        let lines = for_scope(&ctx, &["src/parser/lex.rs".into()]);
        assert_eq!(lines.len(), 1, "posted once, and one without paths reaches no one: {lines:?}");
        assert!(lines[0].contains("@meccha") && lines[0].contains("reviewer on T3: lex() drops the last byte"), "{}", lines[0]);
        assert!(for_scope(&ctx, &["docs/**".into()]).is_empty());
        assert!(for_scope(&ctx, &[]).is_empty());
        // A worker whose scope overlaps has it in its inbox, and is not
        // started just to read it.
        let store = crate::talk::store_for(dir.path());
        let mut worker = crate::talk::Identity::agent("w-T4", "Fix the lexer", "steward");
        worker.scope = vec!["src/parser/lex.rs".into()];
        store.join(worker).unwrap();
        assert_eq!(store.inbox("w-T4").len(), 1);
        assert!(!store.wants_run("w-T4"));
        // An identity on Talk speaks for itself.
        publish(&ctx, &[Finding { by: "w-T4".into(), task: "T4".into(), text: "the lexer is UTF-8 only".into(), paths: vec!["src/parser/**".into()], evidence: vec!["call_3".into()] }]);
        let lines = for_scope(&ctx, &["src/parser/**".into()]);
        assert!(lines.iter().any(|l| l.contains("@w-T4") && l.contains("evidence call_3") && l.contains(": the lexer is UTF-8 only")), "{lines:?}");
    }
}
