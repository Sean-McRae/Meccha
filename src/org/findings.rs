//! The seam to the shared findings board.
//!
//! The organization produces findings other agents should see (a merge
//! gate's advisory review findings, refuted predictions) and its workers
//! would benefit from findings posted elsewhere. The findings board itself
//! belongs to the talk layer (`talk::post_finding` / `talk::findings_for`);
//! until that lands, these two functions are the only place the
//! organization talks to it: `publish` records nothing and `for_scope`
//! returns nothing, so behaviour is unchanged. Wiring them to the talk
//! layer is a two-line change here.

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

/// Share findings (no-op until the findings board exists).
pub fn publish(_ctx: &ToolContext, _findings: &[Finding]) {}

/// Findings that bear on a file scope, for a worker's prompt (none until
/// the findings board exists).
pub fn for_scope(_ctx: &ToolContext, _scope: &[String]) -> Vec<String> {
    Vec::new()
}
