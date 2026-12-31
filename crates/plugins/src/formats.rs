//! The folders and variables of the public plugin format. Meccha's own
//! names come first; the others are read so that a plugin, a marketplace or
//! a project made for another agent works here as it is. They stand in this
//! file and nowhere else.

/// Where a manifest may be; the first one found is read.
pub const MANIFESTS: &[&str] = &[".meccha-plugin/plugin.json", ".claude-plugin/plugin.json", ".codex-plugin/plugin.json", "plugin.json"];

/// Where the list of a marketplace is; the first one found is read.
pub const MARKETS: &[&str] = &[".meccha-plugin/marketplace.json", ".claude-plugin/marketplace.json", ".agents/plugins/marketplace.json"];

/// Where a project keeps the skills, commands and agents it works with.
pub const HOMES: &[&str] = &[".meccha", ".claude", ".agents", ".codex"];

/// Folders of other coding agents whose settings name commands they run.
pub const OTHER_SETTINGS: &[&str] = &[".claude", ".codex", ".cursor", ".gemini", ".opencode"];

/// Such settings by file, for what has to be known by its whole name.
pub const OTHER_SETTING_FILES: &[&str] = &[".claude/settings.json", ".claude/settings.local.json"];

/// What a variable may begin with: `MECCHA_PLUGIN_ROOT`.
const BEGINNINGS: &[&str] = &["MECCHA", "CLAUDE", "CODEX"];

/// Every name the variable `PLUGIN_ROOT` goes by, Meccha's own first.
pub fn names(variable: &str) -> impl Iterator<Item = String> + '_ {
    BEGINNINGS.iter().map(move |start| format!("{start}_{variable}"))
}

/// `text` with `value` wherever the variable stands as `${…}`, by any name.
pub fn fill(text: &str, variable: &str, value: &str) -> String {
    names(variable).fold(text.to_string(), |text, name| text.replace(&format!("${{{name}}}"), value))
}
