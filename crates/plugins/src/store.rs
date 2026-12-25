//! What is installed, and the marketplaces it came from. Everything is in
//! one folder:
//!
//! ```text
//! plugins/marketplaces.json   the marketplaces the person added
//! plugins/installed.json      what is installed, each at one exact commit
//! plugins/markets/NAME.json   each marketplace's list, as last fetched
//! plugins/cache/…             the plugins themselves
//! plugins/data/…              what a plugin stores; kept across updates
//! ```

use crate::git::{self, Place};
use crate::market::{self, Entry, Market, Source, MARKETS};
use crate::plugin::{self, Plugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Meccha's own marketplace: a file in its repository, and a copy in the
/// program, so the list is there offline and grows without a release.
pub const OWN: &str = "meccha";
const OWN_PLACE: &str = "https://github.com/Sean-McRae/Meccha.git";
const OWN_LIST: &str = include_str!("../../../.claude-plugin/marketplace.json");
/// The market of a plugin installed straight from its own address.
const DIRECT: &str = "direct";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub name: String,
    pub market: String,
    pub place: Place,
    /// The commit that was fetched; empty for a folder used where it is.
    #[serde(default)]
    pub commit: String,
    pub root: PathBuf,
    /// What the marketplace says about it.
    #[serde(default)]
    pub entry: Value,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Unix seconds.
    #[serde(default)]
    pub at: u64,
}

fn yes() -> bool {
    true
}

impl Installed {
    pub fn id(&self) -> String {
        format!("{}@{}", self.name, self.market)
    }
}

/// A marketplace that is known here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub place: Place,
    #[serde(default)]
    pub commit: String,
}

/// One result of a search.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub market: String,
    pub entry: Entry,
    pub installed: bool,
}

/// What is to be installed, worked out from what a person said.
#[derive(Clone, Debug, PartialEq)]
pub enum Wanted {
    Plugin { name: String, market: String, place: Place, entry: Value },
    /// A card for a model or program, which `Generate` fetches.
    Instrument(String),
}

pub struct Store {
    dir: PathBuf,
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    let work = || {
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        let new = path.with_extension(format!("new{}", std::process::id()));
        std::fs::write(&new, text)?;
        std::fs::rename(&new, path)
    };
    work().map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} cannot be read: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn join(a: &str, b: &str) -> String {
    [a, b].iter().map(|p| p.trim_start_matches("./").trim_matches('/')).filter(|p| !p.is_empty() && *p != ".").collect::<Vec<_>>().join("/")
}

impl Store {
    /// `dir` is the `plugins` folder of the person's own settings.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    // ---- marketplaces ----

    /// The marketplaces, Meccha's own first.
    pub fn known(&self) -> Result<Vec<(String, Known)>, String> {
        let mut added: BTreeMap<String, Known> = read(&self.dir.join("marketplaces.json"))?;
        let own = added.remove(OWN).unwrap_or(Known { place: Place { url: OWN_PLACE.into(), ..Default::default() }, commit: String::new() });
        Ok(std::iter::once((OWN.to_string(), own)).chain(added).collect())
    }

    fn know(&self, name: &str, known: Option<Known>) -> Result<(), String> {
        let mut all: BTreeMap<String, Known> = read(&self.dir.join("marketplaces.json"))?;
        match known {
            Some(k) => all.insert(name.into(), k),
            None => all.remove(name),
        };
        write(&self.dir.join("marketplaces.json"), &serde_json::to_string_pretty(&all).unwrap_or_default())
    }

    fn list_file(&self, name: &str) -> PathBuf {
        self.dir.join("markets").join(format!("{name}.json"))
    }

    pub fn market(&self, name: &str) -> Result<Market, String> {
        let kept = std::fs::read_to_string(self.list_file(name)).ok();
        if name == OWN {
            // A list fetched before this version was made may be the older one.
            let own = market::parse(OWN_LIST).map(|(m, _)| m)?;
            let kept = kept.and_then(|t| market::parse(&t).ok()).map(|(m, _)| m);
            return Ok(match kept {
                Some(mut kept) => {
                    let more: Vec<Entry> = own.entries.into_iter().filter(|e| !kept.entries.iter().any(|k| k.name == e.name)).collect();
                    kept.entries.extend(more);
                    kept
                }
                None => own,
            });
        }
        let text = kept.ok_or_else(|| format!("There is no marketplace {name} here"))?;
        market::parse(&text).map(|(m, _)| m)
    }

    /// The list in the repository at `place`, if it has one.
    fn fetch_list(&self, place: &Place) -> Result<Option<(String, String)>, String> {
        let read = |root: &Path| MARKETS.iter().find_map(|m| std::fs::read_to_string(root.join(m)).ok());
        if place.is_folder() {
            return Ok(read(Path::new(&place.url)).map(|t| (t, String::new())));
        }
        let into = git::scratch(&self.dir);
        let commit = git::fetch(place, MARKETS, &into);
        let text = read(&into);
        let _ = std::fs::remove_dir_all(&into);
        // Nothing to check out is git's error for a repository without one.
        match commit {
            Ok(commit) => Ok(text.map(|t| (t, commit))),
            Err(why) => Err(why),
        }
    }

    /// Add the marketplace at `place`, or fetch its list again.
    pub fn add_market(&self, place: &Place) -> Result<(Market, Vec<String>), String> {
        let (text, commit) = self.fetch_list(place)?.ok_or_else(|| format!("{} has no marketplace.json", place.shown()))?;
        let (found, bad) = market::parse(&text)?;
        if found.name == DIRECT {
            return Err(format!("\"{DIRECT}\" cannot be a marketplace's name"));
        }
        // A name stands for one place: another cannot take it over.
        if let Some((_, known)) = self.known()?.into_iter().find(|(n, _)| *n == found.name) {
            if known.place.url.trim_end_matches(".git") != place.url.trim_end_matches(".git") {
                return Err(format!("{} is already the name of the marketplace at {}", found.name, known.place.shown()));
            }
        }
        write(&self.list_file(&found.name), &text)?;
        self.know(&found.name, Some(Known { place: place.clone(), commit }))?;
        Ok((found, bad))
    }

    /// Fetch every list again; what failed is told, and its old list stays.
    pub fn refresh(&self) -> Result<Vec<(String, Result<usize, String>)>, String> {
        Ok(self.known()?.into_iter().map(|(name, k)| (name, self.add_market(&k.place).map(|(m, _)| m.entries.len()))).collect())
    }

    /// Forget a marketplace. What was installed from it stays.
    pub fn remove_market(&self, name: &str) -> Result<(), String> {
        if name == OWN {
            return Err("Meccha's own marketplace stays; it installs nothing by itself".into());
        }
        if !self.known()?.iter().any(|(n, _)| n == name) {
            return Err(format!("There is no marketplace {name} here"));
        }
        let _ = std::fs::remove_file(self.list_file(name));
        self.know(name, None)
    }

    /// Entries that have to do with `words`, best first; all without words.
    pub fn search(&self, words: &str) -> Result<Vec<Found>, String> {
        let installed = self.installed()?;
        let words: Vec<String> = words.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(str::to_string).collect();
        let mut out: Vec<(usize, Found)> = Vec::new();
        for (market, _) in self.known()? {
            let Ok(list) = self.market(&market) else { continue };
            for entry in list.entries {
                let (name, about) = (entry.name.to_lowercase(), format!("{} {}", entry.description, entry.category).to_lowercase());
                // `animations` finds `animation`: the beginning decides.
                let stem = |w: &str| w.chars().take(w.chars().count().saturating_sub(2).max(4)).collect::<String>();
                let score: usize = words.iter().map(|w| {
                    let stem = stem(w);
                    let starts = |text: &str| text.split(|c: char| !c.is_alphanumeric()).any(|t| t.starts_with(&stem));
                    3 * usize::from(starts(&name)) + 2 * usize::from(entry.words.iter().any(|k| starts(k))) + usize::from(starts(&about))
                }).sum();
                if score > 0 || words.is_empty() {
                    let here = installed.iter().any(|i| i.name == entry.name && i.market == market);
                    out.push((score, Found { market: market.clone(), entry, installed: here }));
                }
            }
        }
        out.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(out.into_iter().map(|(_, f)| f).collect())
    }

    // ---- plugins ----

    pub fn installed(&self) -> Result<Vec<Installed>, String> {
        read(&self.dir.join("installed.json"))
    }

    fn save(&self, all: &[Installed]) -> Result<(), String> {
        write(&self.dir.join("installed.json"), &serde_json::to_string_pretty(all).unwrap_or_default())
    }

    fn data(&self, id: &str) -> PathBuf {
        self.dir.join("data").join(id.chars().map(|c| if c.is_ascii_alphanumeric() || "_-".contains(c) { c } else { '-' }).collect::<String>())
    }

    pub fn read(&self, one: &Installed) -> Plugin {
        let mut plugin = plugin::read(&one.root, Some(&one.entry).filter(|e| e.is_object()), &self.data(&one.id()));
        plugin.name = one.name.clone();
        plugin
    }

    /// The plugins in use.
    pub fn plugins(&self) -> Result<Vec<Plugin>, String> {
        Ok(self.installed()?.iter().filter(|i| i.enabled && i.root.is_dir()).map(|i| self.read(i)).collect())
    }

    fn from_market(&self, market: &str, entry: &Entry) -> Result<Wanted, String> {
        let place = match &entry.source {
            Source::Instrument(card) => return Ok(Wanted::Instrument(card.clone())),
            Source::Other(kind) => return Err(format!("{} comes as \"{kind}\", which Meccha cannot fetch yet", entry.name)),
            Source::Git(place) => place.clone(),
            Source::Here(path) => {
                let known = self.known()?.into_iter().find(|(n, _)| n == market).map(|(_, k)| k).ok_or("Its marketplace is not known here")?;
                // The plugin as it was when the list was fetched.
                Place { path: join(&known.place.path, path), sha: known.commit, ..known.place }
            }
        };
        Ok(Wanted::Plugin { name: entry.name.clone(), market: market.into(), place, entry: entry.raw.clone() })
    }

    /// Work out what `said` means: a name from a marketplace, `name@market`,
    /// a repository, an address or a folder.
    pub fn wanted(&self, said: &str, home: Option<&Path>, cwd: &Path) -> Result<Wanted, String> {
        let said = said.trim();
        let (name, from) = said.split_once('@').map_or((said, None), |(n, m)| (n, Some(m)));
        if market::plain(name) && from.is_none_or(market::plain) {
            let mut hits: Vec<Found> = Vec::new();
            for (market, _) in self.known()?.into_iter().filter(|(m, _)| from.is_none_or(|f| f == m)) {
                let list = self.market(&market)?;
                hits.extend(list.entries.into_iter().filter(|e| e.name.eq_ignore_ascii_case(name)).map(|entry| Found { market: market.clone(), entry, installed: false }));
            }
            return match &hits[..] {
                [] => Err(format!("No marketplace here has {said}. Give its repository (owner/name) or address instead, or look with search")),
                [one, ..] if hits.len() == 1 || one.market == OWN => self.from_market(&one.market, &one.entry),
                many => Err(format!("{name} is in several marketplaces: {}", many.iter().map(|h| format!("{name}@{}", h.market)).collect::<Vec<_>>().join(", "))),
            };
        }
        let place = Place::parse(said, home, cwd)?;
        if place.path.is_empty() {
            if let Some((text, _)) = self.fetch_list(&place)? {
                let (list, _) = market::parse(&text)?;
                self.add_market(&place)?;
                let short = place.shown().rsplit('/').next().unwrap_or("").to_lowercase();
                return match &list.entries[..] {
                    [] => Err(format!("{} lists no plugin", place.shown())),
                    [one] => self.from_market(&list.name, one),
                    many => match many.iter().find(|e| e.name.to_lowercase() == short) {
                        Some(one) => self.from_market(&list.name, one),
                        None => Err(format!("{} has {} plugins; say which: {}", list.name, many.len(), many.iter().map(|e| format!("{}@{}", e.name, list.name)).collect::<Vec<_>>().join(", "))),
                    },
                };
            }
        }
        let name: String = place.shown().rsplit('/').next().unwrap_or("").to_string();
        if !market::plain(&name) {
            return Err(format!("{name} cannot be a plugin's name"));
        }
        Ok(Wanted::Plugin { name, market: DIRECT.into(), place, entry: Value::Null })
    }

    /// Fetch it, so it can be looked at. Nothing is in use until `keep`.
    pub fn fetch(&self, name: &str, market: &str, place: &Place, entry: &Value) -> Result<(Installed, Plugin), String> {
        let (root, commit) = if place.is_folder() {
            let root = plugin::inside(Path::new(&place.url), if place.path.is_empty() { "." } else { &place.path }).filter(|p| p.is_dir());
            (root.ok_or_else(|| format!("There is no folder {}", place.shown()))?, String::new())
        } else {
            let into = git::scratch(&self.dir);
            let only: Vec<&str> = [place.path.as_str()].into_iter().filter(|p| !p.trim_start_matches("./").is_empty() && *p != ".").collect();
            let commit = git::fetch(place, &only, &into)?;
            let home = self.dir.join("cache").join(market).join(name).join(&commit[..commit.len().min(12)]);
            let put = (|| {
                let _ = std::fs::remove_dir_all(&home);
                std::fs::create_dir_all(home.parent().unwrap_or(&self.dir))?;
                std::fs::rename(&into, &home)
            })();
            let _ = std::fs::remove_dir_all(&into);
            put.map_err(|e| format!("Cannot keep it in {}: {e}", home.display()))?;
            let root = plugin::inside(&home, only.first().unwrap_or(&".")).filter(|p| p.is_dir()).ok_or_else(|| format!("{} is not there", place.shown()))?;
            (root, commit)
        };
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let one = Installed { name: name.into(), market: market.into(), place: place.clone(), commit, root, entry: entry.clone(), enabled: true, at };
        let plugin = self.read(&one);
        if plugin.is_empty() {
            self.discard(&one);
            return Err(format!("{} brings nothing Meccha can use: no skills, commands, agents, hooks or tool servers", place.shown()));
        }
        Ok((one, plugin))
    }

    /// Where its files are, when they are ours to delete.
    fn own_folder(&self, one: &Installed) -> Option<PathBuf> {
        let home = self.dir.join("cache").join(&one.market).join(&one.name).join(one.commit.get(..12)?);
        one.root.starts_with(&home).then_some(home)
    }

    /// Fetched, and not wanted after all. An installed one is not touched.
    pub fn discard(&self, one: &Installed) {
        let used = self.installed().is_ok_and(|all| all.iter().any(|i| i.root == one.root));
        if let Some(home) = self.own_folder(one).filter(|_| !used) {
            let _ = std::fs::remove_dir_all(home);
        }
    }

    /// Use it from now on, instead of an earlier version.
    pub fn keep(&self, mut one: Installed) -> Result<(), String> {
        let mut all = self.installed()?;
        let old = all.iter().position(|i| i.id() == one.id()).map(|at| all.remove(at));
        one.enabled = old.as_ref().is_none_or(|o| o.enabled);
        all.push(one.clone());
        all.sort_by_key(|i| i.id());
        self.save(&all)?;
        if let Some(old) = old.filter(|o| o.root != one.root) {
            self.discard(&old);
        }
        Ok(())
    }

    /// The installed one a person means: `name` or `name@market`.
    pub fn find(&self, said: &str) -> Result<Installed, String> {
        let hits: Vec<Installed> = self.installed()?.into_iter().filter(|i| i.id() == said || i.name.eq_ignore_ascii_case(said)).collect();
        match &hits[..] {
            [] => Err(format!("{said} is not installed")),
            [one] => Ok(one.clone()),
            many => Err(format!("Say which: {}", many.iter().map(Installed::id).collect::<Vec<_>>().join(", "))),
        }
    }

    pub fn enable(&self, id: &str, on: bool) -> Result<(), String> {
        let mut all = self.installed()?;
        all.iter_mut().filter(|i| i.id() == id).for_each(|i| i.enabled = on);
        self.save(&all)
    }

    /// Take it out, its own stored data included. A folder used where it is
    /// stays as it is.
    pub fn remove(&self, one: &Installed) -> Result<(), String> {
        let mut all = self.installed()?;
        all.retain(|i| i.id() != one.id());
        self.save(&all)?;
        if one.own().is_some() {
            let _ = std::fs::remove_dir_all(self.dir.join("cache").join(&one.market).join(&one.name));
        }
        let _ = std::fs::remove_dir_all(self.data(&one.id()));
        Ok(())
    }

    /// Where a newer version of it is, or none.
    pub fn newer(&self, one: &Installed) -> Result<Option<(Place, Value)>, String> {
        if one.commit.is_empty() {
            return Ok(None);
        }
        let (mut place, mut entry) = (one.place.clone(), one.entry.clone());
        if one.market == DIRECT {
            place.sha.clear();
        } else if let Some(now) = self.market(&one.market)?.entries.iter().find(|e| e.name == one.name) {
            if let Wanted::Plugin { place: p, entry: e, .. } = self.from_market(&one.market, now)? {
                (place, entry) = (p, e);
            }
        }
        let commit = if place.sha.is_empty() { git::newest(&place)? } else { place.sha.clone() };
        if commit == one.commit {
            return Ok(None);
        }
        place.sha = commit;
        Ok(Some((place, entry)))
    }
}

impl Installed {
    /// Its commit, when it was fetched rather than used where it is.
    fn own(&self) -> Option<&str> {
        (!self.commit.is_empty()).then_some(&self.commit)
    }
}
