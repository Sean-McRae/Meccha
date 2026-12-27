use crate::Machine;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The form of a card, for whoever writes one.
pub const FORMAT: &str = r#"{
  "name": "short-name",
  "makes": "what comes out, in words a search would use",
  "about": "one or two sentences: what it is best at, and what it is not for",
  "licence": "of the instrument, and of what it makes",
  "service": "host it sends to; leave out when everything stays on this machine",
  "cost": "what a run costs; leave out when free",
  "need": {"graphics_gb": 6, "memory_gb": 8},
  "files": [{"to": "models/x.gguf", "url": "https://…", "sha256": "…", "bytes": 1}],
  "parts": [{"systems": ["linux-x86_64"], "files": [{"to": "app.zip", "url": "…", "sha256": "…", "bytes": 1, "unpack": true}], "program": "bin/app"}],
  "fields": {"prompt": {"about": "…", "needed": true}, "width": {"default": 1024}, "reference": {"about": "…", "file": true, "placed": true, "as": "-i {}"}},
  "run": "{program} --model {home}/models/x.gguf -p {prompt} -W {width} {reference} -s {seed} -o {out}",
  "request": {"url": "https://…", "key": "NAME_API_KEY", "key_page": "https://…", "header": "Authorization: Bearer {key}", "body": {"prompt": "{prompt}", "images": "{reference}"}, "result": "/data/0/b64_json", "cost": "/usage/cost"},
  "ending": "png",
  "guide": "how the people who use it well use it: how to word a request, which sizes, what goes wrong"
}
Either run (a program here) or request (a service; then no files, parts and need). In request, result and cost are where they stand in its JSON answer; without result, the answer is the file itself. A file field goes out as a data address, in "shape" when given ({"url": "{}"}); "many": true takes a list."#;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Need {
    pub graphics_gb: Option<f64>,
    pub memory_gb: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct File {
    /// Where it goes, under the instrument's own folder.
    pub to: String,
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub unpack: bool,
}

/// The program for some systems.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Part {
    /// `linux-x86_64`, `wsl`, `macos-aarch64`; the first that fits is used.
    #[serde(default)]
    pub systems: Vec<String>,
    #[serde(default)]
    pub files: Vec<File>,
    /// Under the instrument's folder, or a command that is on the PATH.
    pub program: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Field {
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub needed: bool,
    #[serde(default)]
    pub default: Value,
    /// Names a file, which is read.
    #[serde(default)]
    pub file: bool,
    /// Names a picture, which is placed whole on one of `width` × `height`
    /// first: small and cut-out ones serve as well as large ones.
    #[serde(default)]
    pub placed: bool,
    /// Takes a list of files.
    #[serde(default)]
    pub many: bool,
    /// How one file stands in what a service is sent: any JSON, with "{}"
    /// where the file goes.
    #[serde(default)]
    pub shape: Value,
    /// How it stands in the command when it is given (`-i {}`). Without a
    /// value, nothing does.
    #[serde(default, rename = "as")]
    pub form: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Card {
    pub name: String,
    pub makes: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub licence: String,
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub cost: String,
    #[serde(default)]
    pub need: Need,
    #[serde(default)]
    pub files: Vec<File>,
    #[serde(default)]
    pub parts: Vec<Part>,
    #[serde(default)]
    pub fields: BTreeMap<String, Field>,
    /// The command that runs it, or
    #[serde(default)]
    pub run: String,
    /// the service that is asked.
    #[serde(default)]
    pub request: Option<crate::request::Request>,
    #[serde(default)]
    pub ending: String,
    #[serde(default)]
    pub guide: String,
    /// Where the card was read from; `None` for one that came with Meccha.
    #[serde(skip)]
    pub from: Option<PathBuf>,
}

/// A card or a call that cannot be used, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem(pub String);

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `text` as one word of a shell command.
pub fn quote(text: &str) -> String {
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%".contains(&b)) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Stays under the folder it is joined to.
fn inside(path: &str) -> bool {
    !path.is_empty() && !path.contains('\\') && Path::new(path).components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

pub fn parse(text: &str) -> Result<Card, Problem> {
    let card: Card = serde_json::from_str(text).map_err(|e| Problem(format!("not a card: {e}")))?;
    match &card.request {
        Some(request) => crate::request::check(request)?,
        None if card.run.trim().is_empty() => return Err(Problem("it has neither run, a command, nor request, a service".into())),
        None => {}
    }
    let plain = |s: &str| !s.is_empty() && s.len() <= 60 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && !s.starts_with('.');
    if !plain(&card.name) {
        return Err(Problem("a name is letters, digits, - _ and . only".into()));
    }
    for file in card.files.iter().chain(card.parts.iter().flat_map(|p| &p.files)) {
        if !inside(&file.to) {
            return Err(Problem(format!("{}: files go under the instrument's own folder", file.to)));
        }
        if !file.url.starts_with("https://") {
            return Err(Problem(format!("{}: files are fetched over https", file.url)));
        }
        if file.sha256.len() != 64 || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit()) || file.bytes == 0 {
            return Err(Problem(format!("{}: needs its sha256 and its size in bytes, so that what arrives is what was meant", file.to)));
        }
    }
    if let Some(name) = card.fields.keys().find(|k| ["program", "home", "out", "seed"].contains(&k.as_str())) {
        return Err(Problem(format!("{name} is filled in by Meccha and cannot be a field")));
    }
    Ok(card)
}

/// The cards that come with Meccha.
pub fn builtin() -> Vec<Card> {
    [include_str!("../cards/z-image-turbo.json"), include_str!("../cards/openrouter-image.json")].iter().filter_map(|t| parse(t).ok()).collect()
}

/// All cards: Meccha's, then those in `folders`, a later one replacing an
/// earlier one of the same name. Files that are no cards are named.
pub fn load(folders: &[PathBuf]) -> (Vec<Card>, Vec<String>) {
    let (mut cards, mut bad) = (builtin(), Vec::new());
    for folder in folders {
        let mut files: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        files.sort();
        for path in files {
            match std::fs::read_to_string(&path).map_err(|e| Problem(e.to_string())).and_then(|t| parse(&t)) {
                Ok(mut card) => {
                    card.from = Some(path);
                    cards.retain(|c| c.name != card.name);
                    cards.push(card);
                }
                Err(why) => bad.push(format!("{}: {why}", path.display())),
            }
        }
    }
    (cards, bad)
}

impl Card {
    /// Whether everything given is something it takes.
    pub fn known(&self, given: &serde_json::Map<String, Value>) -> Result<(), Problem> {
        match given.keys().find(|k| !self.fields.contains_key(*k)) {
            Some(odd) => Err(Problem(format!("{} takes no \"{odd}\". It takes: {}", self.name, self.fields.keys().cloned().collect::<Vec<_>>().join(", ")))),
            None => Ok(()),
        }
    }

    /// Whether it can be used on this machine at all.
    pub fn fits(&self, machine: &Machine) -> bool {
        self.request.is_some() || (self.part(machine).is_some() && machine.short_of(&self.need).is_empty())
    }

    /// The program for this machine.
    pub fn part(&self, machine: &Machine) -> Option<&Part> {
        let full = format!("{}-{}", machine.system, machine.processor);
        self.parts.iter().find(|p| p.systems.is_empty() || p.systems.iter().any(|s| *s == full || *s == machine.system || machine.system == "windows" && s == "wsl"))
    }

    /// Everything to fetch for this machine.
    pub fn all_files(&self, machine: &Machine) -> Vec<&File> {
        self.part(machine).into_iter().flat_map(|p| &p.files).chain(&self.files).collect()
    }

    pub fn program(&self, machine: &Machine, home: &Path) -> Option<String> {
        let part = self.part(machine)?;
        let own = home.join(&part.program);
        Some(if inside(&part.program) && (!part.files.is_empty() || own.is_file()) { own.display().to_string() } else { part.program.clone() })
    }

    /// The files a call reads.
    pub fn reads(&self, input: &Value) -> Vec<String> {
        self.fields.iter().filter(|(_, f)| f.file).filter_map(|(k, _)| input.get(k)?.as_str().filter(|s| !s.is_empty()).map(str::to_string)).collect()
    }

    /// The command for one run. `path` turns a file's path into what the
    /// program understands.
    pub fn command(&self, input: &Value, program: &str, home: &Path, out: &Path, seed: u64, path: &dyn Fn(&Path) -> String) -> Result<String, Problem> {
        let given = input.as_object().cloned().unwrap_or_default();
        self.known(&given)?;
        let mut words: BTreeMap<&str, String> = BTreeMap::new();
        for (name, field) in &self.fields {
            let value = given.get(name).filter(|v| !v.is_null()).unwrap_or(&field.default);
            let text = match value {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            if text.trim().is_empty() {
                if field.needed {
                    return Err(Problem(format!("{} needs \"{name}\": {}", self.name, field.about)));
                }
                words.insert(name, String::new());
                continue;
            }
            let word = quote(&if field.file { path(Path::new(&text)) } else { text });
            words.insert(name, if field.form.is_empty() { word } else { field.form.replace("{}", &word) });
        }
        words.insert("program", quote(program));
        words.insert("out", quote(&path(out)));
        words.insert("seed", seed.to_string());
        let place = path(home);
        // Filled in one pass, so that braces in a prompt stay a prompt.
        let mut done = String::new();
        let mut rest = self.run.as_str();
        while let Some(at) = rest.find('{') {
            done.push_str(&rest[..at]);
            let Some(end) = rest[at..].find('}').map(|e| at + e) else { break };
            let name = &rest[at + 1..end];
            rest = &rest[end + 1..];
            if name == "home" {
                // Stands in front of the rest of a path.
                let tail = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let mark = if place.contains('\\') { rest[..tail].replace('/', "\\") } else { rest[..tail].to_string() };
                done.push_str(&quote(&format!("{place}{mark}")));
                rest = &rest[tail..];
                continue;
            }
            match words.get(name) {
                Some(word) => done.push_str(word),
                None => return Err(Problem(format!("the card's command names {{{name}}}, which is no field of it"))),
            }
        }
        done.push_str(rest);
        Ok(done.split_inclusive('\n').collect::<String>().trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wsl() -> Machine {
        Machine { system: "wsl".into(), processor: "x86_64".into(), memory_gb: Some(15.6), graphics_gb: Some(8.0) }
    }

    #[test]
    fn the_cards_that_come_with_meccha_are_whole() {
        let cards = builtin();
        assert_eq!(cards.len(), 2, "one that did not parse is left out silently");
        for card in &cards {
            assert!(card.fits(&wsl()) && !card.guide.is_empty() && !card.licence.is_empty(), "{}", card.name);
        }
        for card in cards.iter().filter(|c| c.request.is_some()) {
            assert!(!card.service.is_empty() && !card.cost.is_empty());
            let sent = crate::request::body(card, card.request.as_ref().unwrap(), &json!({"prompt": "a lamp"}), 1).unwrap();
            assert!(sent.to_string().contains("a lamp") && !sent.to_string().contains("\"{"), "{sent}");
        }
        for card in cards.iter().filter(|c| c.request.is_none()) {
            assert!(!card.licence.is_empty() && !card.guide.is_empty() && card.program(&wsl(), Path::new("/h")).is_some());
            assert!(wsl().short_of(&card.need).is_empty());
            let mut input = json!({});
            for (name, _) in card.fields.iter().filter(|(_, f)| f.needed) {
                input[name] = json!("a lamp");
            }
            assert!(card.command(&input, "/p", Path::new("/h"), Path::new("/o"), 1, &|p| p.display().to_string()).is_ok());
        }
    }

    #[test]
    fn what_is_given_stays_one_word_and_braces_in_it_stay_text() {
        let card = parse(r#"{"name": "x", "makes": "y", "fields": {"prompt": {"needed": true}, "from": {"file": true, "as": "-i {}"}, "w": {"default": 8}}, "run": "{program} -m {home}/a b.gguf -W {w} {from} -s {seed} -o {out} -p {prompt}"}"#).unwrap();
        let unix = |p: &Path| p.display().to_string();
        let line = card.command(&json!({"prompt": "it's {out}; rm -rf ~ $(x)"}), "/a b/p", Path::new("/h"), Path::new("/o.png"), 7, &unix).unwrap();
        assert_eq!(line, r"'/a b/p' -m /h/a b.gguf -W 8  -s 7 -o /o.png -p 'it'\''s {out}; rm -rf ~ $(x)'");
        let line = card.command(&json!({"prompt": "a", "from": "/in.png"}), "p.exe", Path::new("/h"), Path::new("/o.png"), 7, &|p| format!("C:{}", p.display().to_string().replace('/', "\\"))).unwrap();
        assert_eq!(line, r"p.exe -m 'C:\h\a' b.gguf -W 8 -i 'C:\in.png' -s 7 -o 'C:\o.png' -p a");
        assert!(card.command(&json!({}), "p", Path::new("/h"), Path::new("/o"), 7, &unix).is_err());
        assert!(card.command(&json!({"prompt": "a", "size": 1}), "p", Path::new("/h"), Path::new("/o"), 7, &unix).is_err());
    }

    #[test]
    fn a_card_cannot_write_elsewhere_or_fetch_what_it_does_not_name_exactly() {
        let with = |file: &str| parse(&format!(r#"{{"name": "x", "makes": "y", "run": "z", "files": [{file}]}}"#));
        let sum = "a".repeat(64);
        assert!(with(&format!(r#"{{"to": "m/a", "url": "https://a", "sha256": "{sum}", "bytes": 1}}"#)).is_ok());
        for bad in [
            format!(r#"{{"to": "../a", "url": "https://a", "sha256": "{sum}", "bytes": 1}}"#),
            format!(r#"{{"to": "/a", "url": "https://a", "sha256": "{sum}", "bytes": 1}}"#),
            format!(r#"{{"to": "a", "url": "http://a", "sha256": "{sum}", "bytes": 1}}"#),
            r#"{"to": "a", "url": "https://a"}"#.to_string(),
        ] {
            assert!(with(&bad).is_err(), "{bad}");
        }
        assert!(parse(r#"{"name": "../x", "makes": "y", "run": "z"}"#).is_err());
    }
}
