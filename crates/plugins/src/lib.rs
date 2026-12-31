//! Plugins: capability Meccha does not ship, added by the person when they
//! want it. This crate reads them (`plugin`), finds them in marketplaces
//! (`market`) and keeps what is installed (`store`). It never runs anything
//! a plugin brings; it calls only `git`, to fetch.

mod bundled;
pub mod formats;
mod git;
mod market;
mod plugin;
mod search;
mod store;
#[cfg(test)]
mod tests;

pub use git::Place;
pub use formats::{MANIFESTS, MARKETS};
pub use market::{parse as parse_market, Entry, Market, Source};
pub use plugin::{engines, inside, read, Plugin, Setting, EVENTS};
pub use store::{Found, Installed, Known, Store, Wanted, OWN};
