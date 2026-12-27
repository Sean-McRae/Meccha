//! Instruments: models and programs built for one kind of making, which a
//! language model directs instead of making everything itself.
//!
//! Nothing here knows a medium. An instrument is a card, a small JSON file
//! that says what it makes, what it takes, what it needs, where its files
//! come from and the one command that runs it. A new one is a new card: put
//! in a folder, by a person or by the agent, without a new release.

mod card;
mod fetch;
pub mod picture;
pub mod request;

pub use card::{builtin, load, parse, quote, Card, Field, File, Need, Part, Problem, FORMAT};
pub use fetch::{begun, fetch, missing, size_text, Progress};

/// What the machine offers, as far as a card asks for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Machine {
    /// `linux`, `macos` or `wsl`.
    pub system: String,
    /// `x86_64`, `aarch64`.
    pub processor: String,
    pub memory_gb: Option<f64>,
    /// The memory of the largest graphics card a program can use here.
    pub graphics_gb: Option<f64>,
}

impl Machine {
    /// Why `need` is not met here, in a few words; empty when it is.
    pub fn short_of(&self, need: &Need) -> Vec<String> {
        let mut out = Vec::new();
        let mut check = |what: &str, wanted: Option<f64>, have: Option<f64>| {
            let Some(wanted) = wanted else { return };
            match have {
                // A card sold as 8 GB reports a little less.
                Some(have) if have * 1.07 >= wanted => {}
                Some(have) => out.push(format!("wants {wanted} GB {what}, this machine has {have:.0}")),
                None => out.push(format!("wants {wanted} GB {what}, none was found")),
            }
        };
        check("graphics memory", need.graphics_gb, self.graphics_gb);
        check("memory", need.memory_gb, self.memory_gb);
        out
    }
}
