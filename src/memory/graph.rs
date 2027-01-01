//! What is remembered, as nodes and the links between them, for a program
//! that draws it. Nothing is asked of a model and nothing is made up: every
//! link says why it is there. Entries that are only alike in words are linked
//! as `similar`, never as anything else.

use super::entries::{self, Entry, Names};
use crate::brain::{self, look, Brain};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock};

/// Which part is to be seen.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// One folder, with what holds everywhere.
    Folder,
    /// Every folder.
    All,
}

/// The commands that act on a node: `{id}`, `{to}` and `{words}` are filled
/// in by whoever sends them. A node's `can` names those it allows.
fn commands() -> Value {
    json!({
        "read": "/memory read {id}",
        "change": "/memory change {id} {words}",
        "forget": "/memory forget {id}",
        "everywhere": "/memory reach {id} everywhere",
        "folder": "/memory reach {id} folder",
        "link": "/memory link {id} {to}",
        "unlink": "/memory unlink {id} {to}",
        "join": "/memory join {id} {to} {words}",
        "apart": "/memory apart {id}",
        "tidy": "/memory tidy",
        "keep": "/memory keep {id}",
        "add": "/memory add {words}",
        "undo": "/memory undo",
    })
}

fn brain_commands(id: &str) -> Value {
    let of = |rest: &str| format!("/memory brain {id} {rest}");
    json!({
        "read": of("read {id}"),
        "change": of("change {id} {words}"),
        "state": of("state {id} {words}"),
        "forget": of("strike {id}"),
        "restore": of("restore {id}"),
        "link": of("link {id} {to} {words}"),
        "unlink": of("unlink {id} {to} {words}"),
        "same": of("same {id} {to}"),
        "apart": of("apart {id}"),
        "tidy": "/memory tidy",
        "add": of("add {words}"),
        "rename": of("rename {words}"),
        "close": of("close"),
        "here": of("here"),
        "everywhere": of("everywhere"),
        "open": of("open"),
        "undo": "/memory undo",
    })
}

/// A field, unless there is nothing to say.
fn put(node: &mut Map<String, Value>, key: &str, value: impl Into<Value>) {
    let value = value.into();
    let empty = match &value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Number(n) => n.as_u64() == Some(0),
        _ => false,
    };
    if !empty {
        node.insert(key.into(), value);
    }
}

fn node(entry: &Entry) -> Value {
    let mut out = Map::new();
    put(&mut out, "id", entry.id.clone());
    put(&mut out, "kind", entry.kind);
    put(&mut out, "text", entry.text.clone());
    put(&mut out, "more", entry.whole != entry.text);
    put(&mut out, "about", entry.about.clone());
    put(&mut out, "reach", if entry.everywhere { "everywhere" } else { "folder" });
    put(&mut out, "folder", entry.folder.clone());
    put(&mut out, "trust", entry.trust);
    put(&mut out, "created", entry.created.clone());
    put(&mut out, "updated", entry.updated.clone());
    put(&mut out, "used", entry.used);
    put(&mut out, "used_at", entry.used_at.clone());
    put(&mut out, "doubtful", entry.doubtful.clone());
    if let Some(learned) = &entry.learned {
        put(&mut out, "learned", json!({"session": learned.session, "at": learned.at, "event": learned.event}));
    }
    put(&mut out, "before", entry.before.iter().map(|(text, at)| json!({"text": entries::short(text, 200), "at": at})).collect::<Vec<_>>());
    put(&mut out, "drawn", entry.drawn.iter().map(|row| json!({"text": entries::short(&row.text, 320), "at": row.created, "how": row.how, "on": row.at, "seen_in": row.sources})).collect::<Vec<_>>());
    let mut can = Vec::new();
    if !entry.drawn.is_empty() {
        can.push("apart");
    }
    if entry.changes() && !entry.carried {
        can.push("change");
    }
    if entry.moves() {
        can.push("move");
    }
    if entry.goes() && !entry.carried {
        can.push("forget");
    }
    if !entry.carried && entry.kind != "skill" {
        can.push("link");
    }
    put(&mut out, "can", can);
    Value::Object(out)
}

fn link(from: &str, to: &str, kind: &str, why: &str) -> Value {
    json!({"from": from, "to": to, "kind": kind, "why": why})
}

/// Several entries that point at the same chat or file hang together there.
/// One alone needs no knot: its card says where it is from.
fn knots<'a>(nodes: &mut Vec<Value>, links: &mut Vec<Value>, kind: &str, why: &str, at: impl Iterator<Item = (String, &'a str)>) {
    let mut of: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (place, id) in at {
        let ids = of.entry(place).or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    for (place, ids) in of.into_iter().filter(|(_, ids)| ids.len() > 1) {
        let id = format!("{kind}:{}", &super::content_hash(place.as_bytes())[..10]);
        nodes.push(json!({"id": id, "kind": kind, "text": place, "can": []}));
        links.extend(ids.iter().map(|entry| link(entry, &id, kind, why)));
    }
}

/// `note:auth`, `adr:0004` … as they stand in a text.
fn named_in(text: &str) -> impl Iterator<Item = &str> {
    static NAMED: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\b(?:note|adr|claim|fieldnote|method|lesson|learning):[\w][\w./-]*").expect("a pattern"));
    NAMED.find_iter(text).map(|m| m.as_str().trim_end_matches(['.', '-', '/']))
}

/// Long-term memory as nodes and links.
pub fn long_term(config_dir: &Path, cwd: &Path, part: Part, session: &str) -> Value {
    let start = std::time::Instant::now();
    let folders = entries::folders(config_dir, cwd, part == Part::All);
    let all = entries::collect(config_dir, &folders);
    let names = Names::of(&all);
    let mut nodes: Vec<Value> = all.iter().map(node).collect();
    let mut links = Vec::new();
    let mut joined: HashSet<(usize, usize)> = HashSet::new();
    let mut join = |a: usize, b: usize| a != b && joined.insert((a.min(b), a.max(b)));
    for (i, entry) in all.iter().enumerate() {
        for (kind, name) in &entry.refs {
            let Some(to) = names.find(entry, name).filter(|to| join(i, *to)) else { continue };
            let why = match *kind {
                "linked" => "you linked them",
                "replaces" => "says the same thing anew",
                "contradicts" => "says something else about it",
                _ => "was derived from it",
            };
            links.push(link(&entry.id, &all[to].id, kind, why));
        }
        for name in named_in(&entry.whole) {
            if let Some(to) = names.find(entry, name).filter(|to| join(i, *to)) {
                links.push(link(&entry.id, &all[to].id, "mentions", "names it in its text"));
            }
        }
    }
    knots(&mut nodes, &mut links, "source", "rests on this file or page", all.iter().flat_map(|e| e.sources.iter().map(move |s| (s.clone(), e.id.as_str()))));
    knots(&mut nodes, &mut links, "chat", "was learned in this chat", all.iter().filter_map(|e| Some((e.learned.as_ref()?.session.clone(), e.id.as_str()))).filter(|(session, _)| !session.is_empty()));
    // What a claim is about says something; the path of a note does not.
    let texts: Vec<String> = all.iter().map(|e| if matches!(e.kind, "told" | "fact") { format!("{} {}", e.about, e.text) } else { e.text.clone() }).collect();
    for (a, b, words) in alike(&texts) {
        if join(a, b) {
            links.push(link(&all[a].id, &all[b].id, "similar", &format!("only similar in words: {words}")));
        }
    }
    let count = |key: &str| all.iter().filter(|e| e.folder == key).count();
    if part == Part::All {
        for folder in &folders {
            let id = format!("folder:{}", folder.key);
            if count(&folder.key) > 0 {
                nodes.push(json!({"id": id, "kind": "folder", "text": folder.name(), "about": folder.path, "folder": folder.key, "can": []}));
                links.extend(all.iter().filter(|e| e.folder == folder.key).map(|e| link(&e.id, &id, "folder", "holds in this folder")));
            }
        }
    }
    let of: Vec<Value> = folders.iter().map(|f| json!({"key": f.key, "name": f.name(), "path": f.path, "count": count(&f.key)})).collect();
    let root = super::project_root(cwd);
    json!({
        "scope": if part == Part::All { "all" } else { "folder" },
        "session": session,
        "folder": folders[0].key,
        "folders": of,
        "everywhere": count(""),
        "nodes": nodes,
        "links": links,
        "waiting": super::registers::pending(&root).len() + super::skills::pending(cwd).len(),
        "do": commands(),
        "ms": start.elapsed().as_millis() as u64,
    })
}

/// Pairs that share rare words: at most three for each, with the words.
fn alike(texts: &[String]) -> Vec<(usize, usize, String)> {
    let words: Vec<Vec<String>> = texts.iter().map(|t| { let mut w: Vec<String> = crate::in_view::terms(t).into_iter().collect(); w.sort(); w }).collect();
    let mut at: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, words) in words.iter().enumerate() {
        for word in words {
            at.entry(word).or_default().push(i);
        }
    }
    let rare = |word: &str| (1.0 + texts.len() as f64 / at[word].len() as f64).ln();
    let weight: Vec<f64> = words.iter().map(|w| w.iter().map(|w| rare(w)).sum::<f64>()).collect();
    let mut best: Vec<Vec<(f64, usize)>> = vec![Vec::new(); texts.len()];
    let mut score = vec![0.0f64; texts.len()];
    for (i, words) in words.iter().enumerate() {
        // A word that very many have says nothing about two of them.
        let mut own: Vec<&str> = words.iter().map(String::as_str).filter(|w| (2..=200).contains(&at[*w].len())).collect();
        own.sort_by_key(|w| at[*w].len());
        let mut seen = Vec::new();
        for word in own.into_iter().take(12) {
            for j in at[word].iter().copied().filter(|j| *j != i) {
                if score[j] == 0.0 {
                    seen.push(j);
                }
                score[j] += rare(word);
            }
        }
        let mut close: Vec<(f64, usize)> = seen.iter().map(|j| (score[*j] / (weight[i] * weight[*j]).sqrt(), *j)).filter(|(s, _)| *s >= 0.35).collect();
        seen.iter().for_each(|j| score[*j] = 0.0);
        close.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        close.truncate(3);
        best[i] = close;
    }
    let mut pairs: Vec<(f64, usize, usize)> = best.iter().enumerate().flat_map(|(i, close)| close.iter().map(move |(s, j)| (*s, i.min(*j), i.max(*j)))).collect();
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut known = HashSet::new();
    pairs.retain(|p| known.insert((p.1, p.2)));
    let mut has = vec![0; texts.len()];
    let mut out = Vec::new();
    for (_, a, b) in pairs {
        if has[a] >= 3 || has[b] >= 3 {
            continue;
        }
        (has[a], has[b]) = (has[a] + 1, has[b] + 1);
        let mut both: Vec<&String> = words[a].iter().filter(|w| words[b].binary_search(w).is_ok()).collect();
        both.sort_by(|x, y| rare(y).total_cmp(&rare(x)).then(x.cmp(y)));
        out.push((a, b, both.iter().take(3).map(|w| w.as_str()).collect::<Vec<_>>().join(", ")));
    }
    out
}

// ── Brains ──────────────────────────────────────────────────────────────

/// The brains there are, for choosing one; the one worked on last first.
/// Those a mission began and that never came to more than a few facts, and
/// are done with, are left out.
pub fn brains(config_dir: &Path, open: Option<&str>) -> Vec<Value> {
    let known = brain::all(&brain::root(config_dir));
    let worth = |b: &&Arc<Brain>| b.about.into.is_empty() && (open == Some(b.about.id.as_str()) || b.live().count() > 3 || !b.links.is_empty());
    known
        .iter()
        .filter(worth)
        .map(|b| {
            let count = |of: &dyn Fn(usize) -> bool| b.live().filter(|i| of(*i)).count();
            json!({
                "id": b.about.id, "name": b.about.name, "goal": b.about.goal, "closed": b.about.closed, "stays": b.about.stays, "home": b.about.home(), "open": open == Some(b.about.id.as_str()),
                "entries": b.live().count(), "ends": count(&|i| b.entries[i].is_open()), "holds": count(&|i| b.entries[i].state == "holds"),
                "doubtful": count(&|i| b.doubt[i].is_some()), "updated": b.updated,
            })
        })
        .collect()
}

/// One brain as nodes and links. What was struck comes along, marked, so that
/// it can be brought back.
pub fn of_brain(brain: &Brain, open: bool) -> Value {
    let start = std::time::Instant::now();
    let mut nodes: Vec<Value> = Vec::new();
    for (i, entry) in brain.entries.iter().enumerate() {
        let mut out = Map::new();
        put(&mut out, "id", entry.id.clone());
        put(&mut out, "kind", if entry.kind.is_empty() { "entry".to_string() } else { entry.kind.clone() });
        put(&mut out, "text", entries::short(&entry.text, 320));
        put(&mut out, "more", entry.text.chars().count() > 320);
        put(&mut out, "state", entry.state.clone());
        put(&mut out, "gone", entry.gone);
        put(&mut out, "into", entry.into.clone());
        put(&mut out, "drawn", brain.holds[i].iter().map(|j| &brain.entries[*j]).map(|e| json!({"id": e.id, "text": entries::short(&e.text, 320), "at": e.created, "by": e.by, "seen_in": e.evidence.iter().map(|e| e.label()).collect::<Vec<_>>()})).collect::<Vec<_>>());
        put(&mut out, "why", entry.why.clone());
        put(&mut out, "reach", "brain");
        put(&mut out, "trust", if entry.trust == super::Trust::Untrusted { "outside" } else if entry.by == "you" { "person" } else { "own" });
        put(&mut out, "outside", brain.outside[i].clone().unwrap_or_default());
        put(&mut out, "created", entry.created.clone());
        put(&mut out, "updated", entry.updated.clone());
        put(&mut out, "by", entry.by.clone());
        put(&mut out, "unchecked", entry.unchecked);
        put(&mut out, "task", entry.task.clone());
        put(&mut out, "doubtful", if entry.gone { String::new() } else { brain.doubt[i].clone().unwrap_or_default() });
        put(&mut out, "seen_in", entry.evidence.iter().map(|e| e.label()).chain(entry.cites.iter().cloned()).collect::<Vec<_>>());
        put(&mut out, "can", if entry.gone { vec!["restore"] } else if brain.holds[i].is_empty() { vec!["change", "state", "forget", "link"] } else { vec!["change", "state", "forget", "link", "apart"] });
        nodes.push(Value::Object(out));
    }
    let live = |i: usize| !brain.entries[i].gone;
    // From where each stands now; `out` has every link once.
    let mut links: Vec<Value> = brain.out.iter().flatten().map(|l| &brain.links[*l]).filter_map(|l| Some((l, brain.ends(l)?))).filter(|(_, (from, to))| live(*from) && live(*to)).map(|(l, (from, to))| json!({"from": brain.entries[from].id, "to": brain.entries[to].id, "kind": l.how, "why": l.why, "by": l.by})).collect();
    let places: Vec<(String, &str)> = brain.live().flat_map(|i| brain::facts::sources(&brain.entries[i]).into_iter().map(move |s| (s, brain.entries[i].id.as_str()))).collect();
    knots(&mut nodes, &mut links, "source", "was seen there", places.into_iter());
    let about = &brain.about;
    json!({
        "scope": "brain",
        "brain": {"id": about.id, "name": about.name, "goal": about.goal, "closed": about.closed, "stays": about.stays, "home": about.home(), "open": open, "begun": about.begun, "updated": brain.updated, "rev": brain.rows},
        "nodes": nodes,
        "links": links,
        "states": brain::STATES,
        "ways": [brain::RESTS, brain::SUPPORTS, brain::AGAINST, brain::REPLACES, "leads to", "part of"],
        "ends": look::ends(brain),
        "do": brain_commands(&about.id),
        "ms": start.elapsed().as_millis() as u64,
    })
}

// ── One chat ────────────────────────────────────────────────────────────

/// What only this chat knows: `(kind, name, text, when)`. It ends with the
/// chat, and any of it can be kept for good.
pub fn of_chat(items: &[(&'static str, String, String, String)], session: &str) -> Value {
    let nodes: Vec<Value> = items
        .iter()
        .map(|(kind, id, text, at)| {
            let mut out = Map::new();
            put(&mut out, "id", id.clone());
            put(&mut out, "kind", *kind);
            put(&mut out, "text", entries::short(text, 320));
            put(&mut out, "more", text.chars().count() > 320);
            put(&mut out, "reach", "chat");
            put(&mut out, "trust", if *kind == "rule" { "person" } else { "own" });
            put(&mut out, "created", at.clone());
            put(&mut out, "updated", at.clone());
            put(&mut out, "can", if *kind == "summary" { Vec::new() } else { vec!["keep"] });
            Value::Object(out)
        })
        .collect();
    let texts: Vec<String> = items.iter().map(|(_, _, text, _)| text.clone()).collect();
    let links: Vec<Value> = alike(&texts).into_iter().map(|(a, b, words)| link(&items[a].1, &items[b].1, "similar", &format!("only similar in words: {words}"))).collect();
    json!({"scope": "chat", "session": session, "nodes": nodes, "links": links, "do": commands()})
}

#[cfg(test)]
mod tests {
    use super::super::{notes, registers, Trust};
    use super::*;

    fn at<'a>(graph: &'a Value, text: &str) -> &'a Value {
        graph["nodes"].as_array().unwrap().iter().find(|n| n["text"].as_str().is_some_and(|t| t.contains(text))).unwrap_or_else(|| panic!("no {text} in {graph}"))
    }

    fn between<'a>(graph: &'a Value, a: &Value, b: &Value) -> Vec<&'a str> {
        let links = graph["links"].as_array().unwrap().iter();
        links.filter(|l| l["from"] == a["id"] && l["to"] == b["id"] || l["from"] == b["id"] && l["to"] == a["id"]).filter_map(|l| l["kind"].as_str()).collect()
    }

    #[test]
    fn links_stand_only_where_there_is_a_reason_and_alike_is_named_so() {
        let dir = tempfile::tempdir().unwrap();
        let (config, cwd) = (dir.path().join("config"), dir.path().join("work"));
        std::fs::create_dir_all(&cwd).unwrap();
        let root = super::super::project_root(&cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(cwd.join("lib.rs"), "one").unwrap();
        let note = |name: &str, text: &str| std::fs::write(root.join(format!("notes/{name}.md")), notes::stamp(text, None, &cwd, Trust::Trusted, chrono::Utc::now())).unwrap();
        note("ground", "---\nsources: [lib.rs]\n---\n# The parser keeps its tokens in a ring");
        note("upon", "---\nsources: [lib.rs]\nderived_from: [note:ground]\n---\n# So it never grows");
        note("names", "# Look at note:upon before changing it");
        note("alike", "# The parser lost its tokens in a ring once");
        let graph = long_term(&config, &cwd, Part::Folder, "s");
        let (ground, upon) = (at(&graph, "keeps its tokens"), at(&graph, "never grows"));
        assert_eq!(between(&graph, ground, upon), ["derived"]);
        assert_eq!(between(&graph, at(&graph, "before changing"), upon), ["mentions"]);
        assert_eq!(between(&graph, at(&graph, "lost its tokens"), ground), ["similar"]);
        assert!(between(&graph, at(&graph, "lost its tokens"), upon).is_empty());
        let file = at(&graph, "lib.rs");
        assert_eq!((file["kind"].as_str(), between(&graph, file, ground)), (Some("source"), vec!["source"]));
        assert!(graph["links"].as_array().unwrap().iter().all(|l| l["why"].as_str().is_some_and(|w| !w.is_empty())));
        assert_eq!(ground["can"], json!(["change", "move", "forget", "link"]));
    }

    #[test]
    fn a_brain_is_drawn_with_states_reasons_and_what_was_struck() {
        let dir = tempfile::tempdir().unwrap();
        let path = brain::begin(&brain::root(dir.path()), "Bridge", "what it carries", "main", dir.path()).unwrap();
        brain::change(&path, "you", |draft| {
            for (text, state) in [("The arch holds", "refuted"), ("So does the deck", "holds"), ("Struck", "")] {
                draft.put(brain::Entry { text: text.into(), state: state.into(), kind: "idea".into(), gone: text == "Struck", ..Default::default() });
            }
            Ok(draft.link("E2", "rests on", "E1", "it hangs on it", false))
        })
        .unwrap();
        let known = brain::load(&path).unwrap();
        let graph = of_brain(&known, true);
        assert_eq!(graph["links"], json!([{"from": "E2", "to": "E1", "kind": "rests on", "why": "it hangs on it", "by": "you"}]));
        assert!(at(&graph, "deck")["doubtful"].as_str().unwrap().contains("E1, refuted"));
        assert_eq!((&at(&graph, "Struck")["gone"], &at(&graph, "Struck")["can"]), (&json!(true), &json!(["restore"])));
        assert_eq!(brains(dir.path(), None)[0]["doubtful"], 1);
    }

    #[test]
    fn five_thousand_entries_are_answered_in_well_under_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let (config, cwd) = (dir.path().join("config"), dir.path().join("work"));
        std::fs::create_dir_all(&cwd).unwrap();
        let root = super::super::project_root(&cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        let mut claims = String::new();
        for n in 0..3_000 {
            let claim = registers::Claim { key: format!("part{}.item{n}", n % 60), value: format!("value {n} of group {} measured at {}", n % 90, n * 7 % 900), ts: "2026-12-01T00:00:00Z".into(), by: "main".into(), ..Default::default() };
            claims.push_str(&format!("{}\n", serde_json::to_string(&claim).unwrap()));
        }
        std::fs::write(root.join(registers::CLAIMS), claims).unwrap();
        for n in 0..2_000 {
            std::fs::write(root.join(format!("notes/n{n}.md")), format!("---\nderived_from: [note:n{}]\n---\n# Note {n} on topic {} and matter {}\n", n / 2, n % 70, n % 110)).unwrap();
        }
        long_term(&config, &cwd, Part::Folder, "s");
        let graph = long_term(&config, &cwd, Part::Folder, "s");
        let (nodes, ms) = (graph["nodes"].as_array().unwrap().len(), graph["ms"].as_u64().unwrap());
        println!("{nodes} nodes, {} links in {ms} ms, {} bytes", graph["links"].as_array().unwrap().len(), graph.to_string().len());
        // Without optimising it takes several times as long.
        assert!(nodes >= 5_000 && ms < if cfg!(debug_assertions) { 6_000 } else { 800 }, "{nodes} in {ms} ms");
    }
}
