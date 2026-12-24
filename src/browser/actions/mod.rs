//! The actions package Engine actions: browser-use 0.13.11's built-in actions and registry
//! (§4.6-§4.9, Appendices A-B). Each action is a struct
//! implementing `traits::Action`.
//!
//! - [`registry`]: `Registry` (registration order, exclude/override,
//!   `execute_action` with browser-use's validation and error wrapping,
//!   `action_docs`, `_coerce_params`).
//! - [`model`]: pydantic-faithful param models and `ValidationError` text.
//! - [`builtin`]: the 24 built-ins (`extract` only as browser-use's
//!   no-LLM failure; the contract excludes it).
//! - [`security`]: SecurityWatchdog URL rules (the net package reuses them).
//! - [`fs`]: browser-use's `FileSystem` (with [`pdfgen`] / [`pdfread`]).
//! - [`hooks`]: engine state shared with other packages.
//! - [`common`], [`js`]: CDP helpers and the verbatim JS bodies.

pub mod builtin;
pub mod common;
pub mod fs;
pub mod hooks;
pub mod js;
pub mod model;
pub mod pdfgen;
pub mod pdfread;
pub mod registry;
pub mod security;

pub use model::{param_f64, Field, ParamModel, Ty, ValidationError};
pub use registry::{Registry, RegisteredAction, BROWSER_ERROR_LTM};
