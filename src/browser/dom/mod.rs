//! WP1 Indexed DOM (spec Part E; Part B §2-§4; Part C §5). Builds the numbered element list of GET /state and implements `traits::IndexSource`.
//!
//! Stub module: declared by the WP0 core so parallel branches only edit
//! their own files.

pub mod collect;
pub mod snapshot;
pub mod tree;
pub mod visibility;
pub mod clickable;
pub mod paint_order;
pub mod filter;
pub mod serialize;
pub mod selector_map;
pub mod pyris_index;
pub mod lite;
pub mod softblock;
