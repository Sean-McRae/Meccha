//! Side calls (compaction summaries) routed so they cost the least: to a
//! configured small model on its own prefix and slot, or, with only the
//! main model, on the main prefix and slot (`Agent::summarize_prefix`), so
//! the server re-reads none of the history it holds.

use super::{CallOptions, Effort, Lane};

/// The model that takes summaries on its own prefix: a configured small
/// model that is not the main one.
pub fn small_model<'a>(main: &str, small: Option<&'a str>) -> Option<&'a str> {
    small.map(str::trim).filter(|s| !s.is_empty() && *s != main)
}

/// Options for a summary on the main prefix: the main slot and effort.
pub fn shared_options() -> CallOptions {
    CallOptions::lane(Lane::SideShared)
}

/// Options for a summary on its own prefix: its own slot and the side-call
/// effort (off where the profile maps it).
pub fn separate_options(side_effort: Option<Effort>) -> CallOptions {
    CallOptions { lane: Lane::Side, effort: side_effort, ..CallOptions::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_model_takes_summaries_only_when_it_is_another_model() {
        assert_eq!(small_model("big", Some("small")), Some("small"));
        assert_eq!(small_model("big", Some(" big ")), None);
        assert_eq!(small_model("big", Some("")), None);
        assert_eq!(small_model("big", None), None);
        assert_eq!(shared_options().lane, Lane::SideShared);
        assert_eq!(separate_options(None).lane, Lane::Side);
    }
}
