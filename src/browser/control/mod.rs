//! WP7 Control plane (spec Part A; Part C §8c-§8d, §11; Part G Part 5). Composes `dispatch::Router` from every package's handlers.
//!
//! Stub module: declared by the WP0 core so parallel branches only edit
//! their own files.

pub mod start;
pub mod act;
pub mod lock;
pub mod bounded;
pub mod memory;
pub mod history;
pub mod signals;
pub mod stop;
pub mod docs;
pub mod http;
