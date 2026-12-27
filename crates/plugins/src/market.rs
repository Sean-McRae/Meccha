//! Marketplaces: a list of plugins and where each comes from, in the public
//! `marketplace.json` format, so every marketplace made for it can be added.

use crate::git::Place;
use serde_json::Value;

/// Where the list is in a repository; the first one found is read.
pub const MARKETS: &[&str] = &[".meccha-plugin/marketplace.json", ".claude-plugin/marketplace.json", ".agents/plugins/marketplace.json"];

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A folder of the marketplace's own repository.
    Here(String),
    /// One of Meccha's own, which the program carries.
    Bundled(String),
    Git(Place),
    /// One of Meccha's cards for a model or program.
    Instrument(String),
    /// A kind Meccha does not fetch yet, by its name.
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub description: String,
    pub category: String,
    pub words: Vec<String>,
    pub license: String,
    pub source: Source,
    /// All it says, for the plugin's parts named here.
    pub raw: Value,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Market {
    pub name: String,
    pub description: String,
    pub entries: Vec<Entry>,
}

/// Names become folders, so only plain ones.
pub fn plain(name: &str) -> bool {
    name.len() <= 100 && name.starts_with(|c: char| c.is_ascii_alphanumeric()) && !name.contains("..") && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn source(value: &Value, folder: &str) -> Result<Source, String> {
    let text = |k: &str| value[k].as_str().unwrap_or("").trim().to_string();
    let place = |url: String| Place { url, path: text("path"), at: text("ref"), sha: text("sha").to_lowercase() };
    let git = |p: Place| p.check().map(|_| Source::Git(p));
    let hub = |repo: &str| if repo.contains("://") || repo.starts_with("git@") { repo.to_string() } else { format!("https://github.com/{}.git", repo.trim_end_matches(".git")) };
    if let Some(path) = value.as_str() {
        let bare = !path.starts_with('.') && !folder.is_empty();
        let path = if bare { format!("{}/{path}", folder.trim_end_matches('/')) } else { path.to_string() };
        Place { url: "https://here".into(), path: path.clone(), ..Default::default() }.check()?;
        return Ok(Source::Here(path));
    }
    // Some lists say `{"source": "local", "path": "./x"}`.
    match text("source").as_str() {
        "local" => Ok(Source::Here(text("path"))),
        "github" => git(place(hub(&text("repo")))),
        "url" | "git" => git(place(text("url"))),
        "git-subdir" => git(place(hub(&text("url")))),
        "instrument" => Ok(Source::Instrument(text("name"))),
        "" => Err("says no source".into()),
        other => Ok(Source::Other(other.into())),
    }
}

/// Read a list. An entry that cannot be read is left out and named; the
/// others stand.
pub fn parse(text: &str) -> Result<(Market, Vec<String>), String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let name = v["name"].as_str().unwrap_or("").to_string();
    if !plain(&name) {
        return Err(format!("\"{name}\" is not a name for a marketplace"));
    }
    let said = |v: &Value, k: &str| v[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let description = Some(said(&v, "description")).filter(|d| !d.is_empty()).unwrap_or_else(|| said(&v["metadata"], "description"));
    let folder = v["metadata"]["pluginRoot"].as_str().unwrap_or("");
    let (mut entries, mut bad) = (Vec::<Entry>::new(), Vec::new());
    for raw in v["plugins"].as_array().ok_or("it lists no plugins")? {
        let name = said(raw, "name");
        if !plain(&name) || entries.iter().any(|e| e.name == name) {
            bad.push(format!("\"{name}\": not a name, or there twice"));
            continue;
        }
        let words = ["keywords", "tags"].iter().flat_map(|k| raw[*k].as_array().into_iter().flatten()).filter_map(|w| w.as_str().map(str::to_lowercase)).collect();
        match source(&raw["source"], folder) {
            Ok(source) => entries.push(Entry { description: said(raw, "description"), category: said(raw, "category"), license: said(raw, "license"), words, source, raw: raw.clone(), name }),
            Err(why) => bad.push(format!("{name}: {why}")),
        }
    }
    Ok((Market { name, description, entries }, bad))
}
