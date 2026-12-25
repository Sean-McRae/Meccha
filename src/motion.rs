//! How much may move: the one switch behind everything that is redrawn on
//! its own. Whatever wants to move asks here.
//!
//! - **full**: everything.
//! - **subtle**: colors may change, nothing travels. The default over ssh,
//!   where every frame crosses the network.
//! - **off**: only the elapsed time is redrawn, once a second.
//!
//! A screen reader reads every redraw aloud, so its mode
//! ([`screen_reader`]) is `off` without the clock, and with plain lines in
//! place of boxes and rules.

use crate::voice::env::var;
use std::sync::RwLock;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Full,
    Subtle,
    Off,
}

impl Motion {
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "full" | "on" => Some(Self::Full),
            "subtle" | "reduced" => Some(Self::Subtle),
            "off" | "none" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Subtle => "subtle",
            Self::Off => "off",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Setting {
    motion: Motion,
    /// The user (or the environment) said so; else it is the default.
    chosen: bool,
    screen_reader: bool,
}

static SETTING: RwLock<Option<Setting>> = RwLock::new(None);

fn truthy(value: &str) -> bool {
    !matches!(value.trim().to_ascii_lowercase().as_str(), "" | "0" | "false" | "no" | "off")
}

/// The environment wins over the settings; over ssh the default is subtle.
fn decide(motion: Option<&str>, reader: Option<bool>, env: &dyn Fn(&str) -> Option<String>) -> Setting {
    let on = |name: &str| env(name).map(|v| truthy(&v));
    let screen_reader = on("MECCHA_SCREEN_READER").or(reader).unwrap_or(false);
    let still = screen_reader || on("MECCHA_NO_ANIMATION") == Some(true);
    let chosen = if still { Some(Motion::Off) } else { env("MECCHA_MOTION").as_deref().and_then(Motion::parse) };
    let chosen = chosen.or_else(|| motion.and_then(Motion::parse));
    let remote = ["SSH_CONNECTION", "SSH_TTY"].iter().any(|name| env(name).is_some());
    let default = if remote { Motion::Subtle } else { Motion::Full };
    Setting { motion: chosen.unwrap_or(default), chosen: chosen.is_some(), screen_reader }
}

fn setting() -> Setting {
    let known = *SETTING.read().unwrap_or_else(|p| p.into_inner());
    known.unwrap_or_else(reload)
}

/// Read the user's settings again. The variables are the ones the program
/// started with: a project's settings cannot change them.
fn reload() -> Setting {
    // Tests never read the developer's own settings.
    let config = if cfg!(test) { Default::default() } else { crate::config::load_app_config().unwrap_or_default() };
    let setting = decide(config.motion.as_deref(), config.screen_reader, &var);
    *SETTING.write().unwrap_or_else(|p| p.into_inner()) = Some(setting);
    setting
}

/// The user's settings have changed.
pub fn settings_changed() {
    reload();
}

/// Use `motion` until the settings are read again: a live preview.
pub fn preview(motion: Motion) {
    let setting = Setting { motion, ..setting() };
    *SETTING.write().unwrap_or_else(|p| p.into_inner()) = Some(setting);
}

/// The setting in force.
pub fn level() -> Motion {
    setting().motion
}

/// Nobody chose it: [`level`] is the default for this terminal.
pub fn is_default() -> bool {
    !setting().chosen
}

/// Whether something may move from place to place, grow or shrink.
pub fn travels() -> bool {
    level() == Motion::Full
}

/// Whether anything may be redrawn on a timer besides the elapsed time.
pub fn animates() -> bool {
    level() != Motion::Off
}

/// Plain lines, no boxes and rules, and no clock: only news is written.
pub fn screen_reader() -> bool {
    setting().screen_reader
}

/// How often a row that says something is working is drawn again.
pub fn tick() -> Duration {
    match level() {
        Motion::Full => Duration::from_millis(120),
        Motion::Subtle => Duration::from_millis(500),
        Motion::Off => Duration::from_secs(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_and_ssh_is_subtle() {
        let read = |motion: Option<&str>, reader: Option<bool>, vars: &[(&str, &str)]| {
            let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            decide(motion, reader, &|name| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()))
        };
        let level = |motion, vars: &[(&str, &str)]| read(motion, None, vars).motion;
        assert_eq!(level(None, &[]), Motion::Full);
        assert_eq!(level(None, &[("SSH_TTY", "/dev/pts/1")]), Motion::Subtle);
        assert_eq!(level(Some("full"), &[("SSH_TTY", "/dev/pts/1")]), Motion::Full);
        assert_eq!(level(Some("full"), &[("MECCHA_MOTION", "subtle")]), Motion::Subtle);
        // The variable of earlier versions; `0` never turned anything off.
        assert_eq!(level(Some("full"), &[("MECCHA_NO_ANIMATION", "1"), ("MECCHA_MOTION", "full")]), Motion::Off);
        assert_eq!(level(None, &[("MECCHA_NO_ANIMATION", "0")]), Motion::Full);
        // A typo is no choice.
        assert!(!read(Some("fast"), None, &[]).chosen);
        let reader = read(Some("full"), Some(true), &[]);
        assert!(reader.screen_reader && reader.motion == Motion::Off);
        assert!(!read(None, Some(true), &[("MECCHA_SCREEN_READER", "0")]).screen_reader);
    }
}
