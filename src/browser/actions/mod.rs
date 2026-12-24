//! WP2 Engine actions: browser-use 0.13.11's built-in actions and registry (spec Part F §0-§2, §4.6-§4.9, Appendices A-B). Each action is a struct implementing `traits::Action`.
//!
//! Stub module: declared by the WP0 core so parallel branches only edit
//! their own files.

pub mod builtin;
pub mod registry;
pub mod security;
