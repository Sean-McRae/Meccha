//! MemorySearch: in-process BM25 over the episode log, notes, registers,
//! decisions, inbox proposals and the research cache (`.meccha/research/`).
//!
//! The index is lazy and incremental: each file's documents (and their
//! term counts) are cached by path, length and modification time, so a
//! search only re-reads files that changed since the last one.

use super::{episodes, kind_of_rel, notes, registers, Kind, Scope, Trust};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const K1: f64 = 1.2;
const B: f64 = 0.75;
const CHUNK: usize = 1_500;

#[derive(Clone, Debug)]
pub struct Doc {
    /// Citable id: `ep:<event>`, `note:<path>#<n>`, `q3`, `d2`, `adr:0004`,
    /// `claim:<key>`, `c1`, `research:<path>#<n>`, `inbox:<file>`.
    pub id: String,
    /// `episode`, `note`, `question`, `dead_end`, `decision`, `claim`,
    /// `conflict`, `research`, `inbox`.
    pub kind: &'static str,
    pub text: String,
    pub ts: String,
    pub trust: Trust,
    pub flags: String,
    tf: HashMap<String, u32>,
    len: usize,
}

impl Doc {
    pub fn new(id: String, kind: &'static str, text: String, ts: String, trust: Trust) -> Self {
        let tokens = tokenize(&text);
        let len = tokens.len();
        let mut tf = HashMap::new();
        for token in tokens {
            *tf.entry(token).or_insert(0) += 1;
        }
        Self { id, kind, text, ts, trust, flags: String::new(), tf, len }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff)
}

/// Lower-cased alphanumeric words; camelCase and snake_case also yield
/// their parts; CJK text is indexed per character. Language-agnostic.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<String>| {
        if word.is_empty() {
            return;
        }
        let lower = word.to_lowercase();
        // camelCase parts.
        let mut parts: Vec<String> = Vec::new();
        let mut current = String::new();
        let chars: Vec<char> = word.chars().collect();
        for (i, c) in chars.iter().enumerate() {
            let boundary = i > 0 && c.is_uppercase() && chars[i - 1].is_lowercase();
            if boundary && !current.is_empty() {
                parts.push(current.to_lowercase());
                current.clear();
            }
            current.push(*c);
        }
        if !current.is_empty() {
            parts.push(current.to_lowercase());
        }
        if parts.len() > 1 {
            out.extend(parts.into_iter().filter(|p| p.chars().count() > 1));
        }
        if lower.chars().count() > 1 || lower.chars().all(|c| c.is_ascii_digit()) {
            out.push(lower);
        }
        word.clear();
    };
    for c in text.chars() {
        if is_cjk(c) {
            flush(&mut word, &mut out);
            out.push(c.to_string());
        } else if c.is_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Split long text into chunks on paragraph or line boundaries.
fn chunks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let heading = line.starts_with('#') && !current.trim().is_empty();
        if heading || current.len() + line.len() > CHUNK {
            if !current.trim().is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.clear();
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

/// One file's documents, built from its text.
fn docs_for(root: &Path, scope: Scope, rel: &str, path: &Path) -> Vec<Doc> {
    let prefix = if scope == Scope::Global { "global:" } else if scope == Scope::Local { "local:" } else { "" };
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let kind = kind_of_rel(rel);
    let mut out = Vec::new();
    match kind {
        Kind::Episode => {
            for line in text.lines() {
                if let Ok(event) = serde_json::from_str::<episodes::Event>(line) {
                    let body = format!("{} {}", event.kind.replace('_', " "), event.text);
                    out.push(Doc::new(format!("{prefix}ep:{}", event.id), "episode", body, event.ts, event.trust));
                }
            }
        }
        Kind::Note | Kind::Decision => {
            let base = super::store_base(root, scope);
            let info = notes::inspect(&base, rel, &text, None);
            let (_, body) = notes::parse_frontmatter(&text);
            let (id_prefix, doc_kind) = if kind == Kind::Decision {
                let number = rel.trim_start_matches("decisions/").get(..4).unwrap_or("0000").to_string();
                (format!("{prefix}adr:{number}"), "decision")
            } else {
                (format!("{prefix}note:{rel}"), "note")
            };
            let untrusted = info.trust == Trust::Untrusted || body.contains("- Trust: untrusted");
            let trust = if untrusted { Trust::Untrusted } else { Trust::Trusted };
            let ts = info.updated.map(|u| u.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_default();
            let pieces = chunks(&body);
            let many = pieces.len() > 1;
            for (i, piece) in pieces.into_iter().enumerate() {
                let id = if many && kind == Kind::Note { format!("{id_prefix}#{}", i + 1) } else { id_prefix.clone() };
                // The file name is searchable too.
                let mut doc = Doc::new(id, doc_kind, format!("{rel}\n{piece}"), ts.clone(), trust);
                doc.flags = info.flags();
                out.push(doc);
            }
        }
        Kind::Register => match rel {
            registers::QUESTIONS => {
                for q in registers::questions(root) {
                    let text = format!("question {} [{}] {} evidence: {}", q.id, q.state, q.text, q.evidence.join(", "));
                    out.push(Doc::new(format!("{prefix}{}", q.id), "question", text, q.updated, q.trust));
                }
            }
            registers::DEAD_ENDS => {
                for d in registers::dead_ends(root) {
                    let text = format!("dead end {}: tried {} — failed because {} evidence: {}", d.id, d.tried, d.why, d.evidence.join(", "));
                    out.push(Doc::new(format!("{prefix}{}", d.id), "dead_end", text, d.ts, d.trust));
                }
            }
            registers::CLAIMS => {
                for (key, c) in registers::claims(root) {
                    let text = format!("claim {key}: {} (by {}; sources {})", c.value, c.by, c.sources.join(", "));
                    out.push(Doc::new(format!("{prefix}claim:{key}"), "claim", text, c.ts, c.trust));
                }
            }
            registers::CONFLICTS => {
                for c in registers::conflicts(root) {
                    let sides: Vec<String> = c.sides.iter().map(|s| format!("\"{}\" ({})", s.value, s.by)).collect();
                    let text = format!("CONFLICT {} [{}] {}: {} {}", c.id, c.state, c.key, sides.join(" vs "), c.resolution.clone().map(|r| format!("resolved: {r}")).unwrap_or_default());
                    out.push(Doc::new(format!("{prefix}{}", c.id), "conflict", text, c.ts, Trust::Trusted));
                }
            }
            _ => {}
        },
        Kind::Inbox if rel.ends_with(".json") && !rel.starts_with("inbox/merged/") => {
            if let Ok(p) = serde_json::from_str::<registers::Proposal>(&text) {
                let body = format!("proposal from {} ({}): {}", p.by, p.action, p.input);
                out.push(Doc::new(format!("{prefix}inbox:{}", rel.trim_start_matches("inbox/")), "inbox", body, p.ts, p.trust));
            }
        }
        _ => {}
    }
    out
}

fn research_docs(base: &Path, rel: &str, path: &Path) -> Vec<Doc> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    if bytes.len() > 4_000_000 || bytes.iter().take(4096).any(|b| *b == 0) {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let _ = base;
    chunks(&text)
        .into_iter()
        .enumerate()
        .map(|(i, piece)| Doc::new(format!("research:{rel}#{}", i + 1), "research", format!("{rel}\n{piece}"), String::new(), Trust::Untrusted))
        .collect()
}

struct Cached {
    len: u64,
    modified: Option<SystemTime>,
    docs: Vec<Doc>,
}

static CACHE: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);

/// Where to look: memory stores (with scope) and research caches.
#[derive(Clone, Debug, Default)]
pub struct Corpus {
    pub stores: Vec<(PathBuf, Scope)>,
    pub research: Vec<PathBuf>,
}

impl Corpus {
    /// Global, project and local stores plus `<cwd>/.meccha/research`.
    pub fn for_project(cwd: &Path, config_dir: &Path) -> Self {
        Self {
            stores: vec![
                (super::global_root(config_dir), Scope::Global),
                (super::project_root(cwd), Scope::Project),
                (super::local_root(cwd), Scope::Local),
            ],
            research: vec![cwd.join(".meccha/research")],
        }
    }
}

/// Every current document, re-reading only files that changed.
pub fn documents(corpus: &Corpus) -> Vec<Doc> {
    let mut files: Vec<(PathBuf, Box<dyn Fn(&Path) -> Vec<Doc>>)> = Vec::new();
    for (root, scope) in &corpus.stores {
        for entry in walkdir::WalkDir::new(root).max_depth(4).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
            let (root, scope) = (root.clone(), *scope);
            files.push((entry.path().to_path_buf(), Box::new(move |p: &Path| docs_for(&root, scope, &rel, p))));
        }
    }
    for base in &corpus.research {
        for entry in walkdir::WalkDir::new(base).max_depth(6).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(base).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
            let base = base.clone();
            files.push((entry.path().to_path_buf(), Box::new(move |p: &Path| research_docs(&base, &rel, p))));
        }
    }
    let mut guard = CACHE.lock().unwrap();
    let cache = guard.get_or_insert_with(HashMap::new);
    let mut out = Vec::new();
    for (path, build) in files {
        let meta = std::fs::metadata(&path).ok();
        let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta.and_then(|m| m.modified().ok());
        let fresh = cache.get(&path).map(|c| c.len == len && c.modified == modified).unwrap_or(false);
        // Notes' staleness depends on other files: always re-check them.
        let volatile = path.extension().map(|e| e == "md").unwrap_or(false);
        if !fresh || volatile {
            cache.insert(path.clone(), Cached { len, modified, docs: build(&path) });
        }
        out.extend(cache[&path].docs.iter().cloned());
    }
    out
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub doc: Doc,
    pub score: f64,
    pub snippet: String,
}

/// BM25 over `docs`; ties break by newer first, then id.
pub fn rank(docs: &[Doc], query: &str, limit: usize) -> Vec<Hit> {
    let mut terms = tokenize(query);
    terms.sort();
    terms.dedup();
    if terms.is_empty() || docs.is_empty() {
        return Vec::new();
    }
    let n = docs.len() as f64;
    let avg = docs.iter().map(|d| d.len).sum::<usize>() as f64 / n;
    let idf: Vec<f64> = terms
        .iter()
        .map(|t| {
            let df = docs.iter().filter(|d| d.tf.contains_key(t)).count() as f64;
            ((n - df + 0.5) / (df + 0.5) + 1.0).ln()
        })
        .collect();
    let mut hits: Vec<Hit> = docs
        .iter()
        .filter_map(|doc| {
            let mut score = 0.0;
            for (term, idf) in terms.iter().zip(&idf) {
                let tf = *doc.tf.get(term).unwrap_or(&0) as f64;
                if tf > 0.0 {
                    score += idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * doc.len as f64 / avg.max(1.0)));
                }
            }
            (score > 0.0).then(|| Hit { doc: doc.clone(), score, snippet: String::new() })
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.doc.ts.cmp(&a.doc.ts))
            .then_with(|| a.doc.id.cmp(&b.doc.id))
    });
    hits.truncate(limit);
    for hit in &mut hits {
        hit.snippet = snippet(&hit.doc.text, &terms, 320);
    }
    hits
}

/// The window of `text` (about `width` chars) with the most query terms.
fn snippet(text: &str, terms: &[String], width: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() <= width {
        return flat;
    }
    let lower: Vec<char> = flat.to_lowercase().chars().collect();
    let lower = if lower.len() == chars.len() { lower } else { chars.clone() };
    let lower_text: String = lower.iter().collect();
    let mut positions: Vec<usize> = Vec::new();
    for term in terms {
        let mut from = 0;
        while let Some(found) = lower_text[from..].find(term.as_str()) {
            let byte = from + found;
            positions.push(lower_text[..byte].chars().count());
            from = byte + term.len().max(1);
        }
    }
    positions.sort_unstable();
    let mut best = (0usize, 0usize);
    for &start in &positions {
        let begin = start.saturating_sub(width / 4);
        let count = positions.iter().filter(|&&p| p >= begin && p < begin + width).count();
        if count > best.1 {
            best = (begin, count);
        }
    }
    let begin = best.0.min(chars.len().saturating_sub(width));
    let end = (begin + width).min(chars.len());
    let mut out: String = chars[begin..end].iter().collect();
    if begin > 0 {
        out = format!("…{out}");
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// Search a corpus and format the results for the model.
pub fn search(corpus: &Corpus, query: &str, kinds: Option<&[&str]>, limit: usize) -> String {
    let mut docs = documents(corpus);
    if let Some(kinds) = kinds {
        docs.retain(|d| kinds.contains(&d.kind));
    }
    let total = docs.len();
    let hits = rank(&docs, query, limit);
    if hits.is_empty() {
        return format!("No memory matches \"{}\" ({total} entries searched). Try other words, or a broader scope.", query.trim());
    }
    let noun = if hits.len() == 1 { "result" } else { "results" };
    let mut out = format!("{} {noun} for \"{}\" ({total} entries searched; cite ids as evidence)\n", hits.len(), query.trim());
    for (i, hit) in hits.iter().enumerate() {
        let date = hit.doc.ts.get(..10).map(|d| format!(" {d}")).unwrap_or_default();
        let flags = if hit.doc.flags.is_empty() { String::new() } else { format!(" {}", hit.doc.flags) };
        out.push_str(&format!("\n{}. [{}] {}{date}{flags} · score {:.2}\n", i + 1, hit.doc.id, hit.doc.kind.replace('_', " "), hit.score));
        if hit.doc.trust == Trust::Untrusted {
            out.push_str(&super::quote_untrusted(&hit.snippet));
        } else {
            out.push_str("   ");
            out.push_str(&hit.snippet);
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: &str, text: &str) -> Doc {
        Doc::new(id.to_string(), "note", text.to_string(), String::new(), Trust::Trusted)
    }

    #[test]
    fn tokenizer_splits_code_identifiers_and_cjk() {
        let tokens = tokenize("parseHTTPHeader snake_case_name 東京 x 42");
        assert!(tokens.contains(&"parsehttpheader".to_string()));
        assert!(tokens.contains(&"parse".to_string()));
        assert!(tokens.contains(&"snake".to_string()) && tokens.contains(&"name".to_string()));
        assert!(tokens.contains(&"東".to_string()));
        assert!(tokens.contains(&"42".to_string()));
        assert!(!tokens.contains(&"x".to_string()));
    }

    #[test]
    fn bm25_ranks_rare_specific_terms_above_common_ones() {
        let docs = vec![
            doc("a", "the build failed the build failed the build"),
            doc("b", "linker error undefined symbol in the build"),
            doc("c", "the weather is nice"),
            doc("d", "the tests passed after fixing the linker flags"),
        ];
        let hits = rank(&docs, "linker build", 10);
        assert_eq!(hits[0].doc.id, "b", "{hits:?}");
        assert!(hits.iter().all(|h| h.doc.id != "c"));
        assert!(rank(&docs, "", 10).is_empty());
        // Length normalization: a short exact doc beats a long diluted one.
        let mut long = "filler ".repeat(300);
        long.push_str("quantization");
        let docs = vec![doc("long", &long), doc("short", "quantization notes")];
        assert_eq!(rank(&docs, "quantization", 2)[0].doc.id, "short");
    }

    #[test]
    fn snippets_centre_on_matches() {
        let text = format!("{} needle here {}", "a ".repeat(400), "b ".repeat(400));
        let s = snippet(&text, &["needle".to_string()], 80);
        assert!(s.contains("needle") && s.starts_with('…') && s.ends_with('…'), "{s}");
    }

    #[test]
    fn searches_every_store_and_refreshes_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        let cfg = dir.path().join("cfg");
        let root = super::super::project_root(&cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/gpu.md"), "# GPU\nCUDA 12 works with the driver on this box").unwrap();
        let mem = super::super::SessionMemory::default();
        episodes::append_at(&root, "s1", &mem, episodes::Event::new("command", "$ make flamegraph\nexit 0")).unwrap();
        registers::dead_end(&root, "rayon parallel parse", "lock contention made it slower", &[], "main", Trust::Trusted).unwrap();
        std::fs::create_dir_all(super::super::global_root(&cfg)).unwrap();
        std::fs::write(super::super::global_root(&cfg).join("prefs.md"), "User prefers pnpm over npm").unwrap();
        std::fs::create_dir_all(cwd.join(".meccha/research")).unwrap();
        std::fs::write(cwd.join(".meccha/research/tokio.md"), "tokio 1.43 select! cancellation safety").unwrap();
        let corpus = Corpus::for_project(&cwd, &cfg);
        let out = search(&corpus, "flamegraph", None, 5);
        assert!(out.contains("[ep:s1-1]"), "{out}");
        assert!(search(&corpus, "rayon contention", None, 5).contains("[d1] dead end"));
        assert!(search(&corpus, "pnpm", None, 5).contains("[global:note:prefs.md]"));
        let research = search(&corpus, "cancellation", None, 5);
        assert!(research.contains("research:tokio.md#1") && research.contains("untrusted data"), "{research}");
        assert!(search(&corpus, "CUDA", Some(&["episode"]), 5).starts_with("No memory matches"));
        // Edited files are re-read.
        std::fs::write(root.join("notes/gpu.md"), "# GPU\nROCm now").unwrap();
        assert!(search(&corpus, "rocm", None, 5).contains("note:notes/gpu.md"));
    }
}
