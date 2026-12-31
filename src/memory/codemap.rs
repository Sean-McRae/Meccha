//! On-demand code map: a deterministic, budgeted list of the files and
//! top-level definitions most related to a focus, built as a
//! repository map (definitions and references per file, a reference graph,
//! personalized PageRank), with pure-Rust regex tags instead of
//! tree-sitter so a default build needs no C toolchain.
//!
//! It is a seed, never an always-loaded overview: the `CodeMap` tool,
//! a shift's ground truth, the block re-attached after compaction and
//! subagent briefs use it. Tags are cached per file by size and mtime in
//! `.meccha/cache/codemap.json` and changed files are re-read on every
//! call, so the map is never stale.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_FILES: usize = 6_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_IDENTS_PER_FILE: usize = 3_000;
pub const DEFAULT_TOKENS: usize = 1_024;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Def {
    pub name: String,
    pub line: u32,
    /// The definition's source line, trimmed.
    pub text: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileTags {
    pub len: u64,
    pub mtime: u64,
    pub defs: Vec<Def>,
    /// Identifier → occurrences in the file.
    pub refs: BTreeMap<String, u32>,
}

#[derive(Default, Serialize, Deserialize)]
struct Cache {
    files: BTreeMap<String, FileTags>,
}

struct Lang {
    exts: &'static [&'static str],
    patterns: Vec<Regex>,
}

fn langs() -> &'static [Lang] {
    static LANGS: OnceLock<Vec<Lang>> = OnceLock::new();
    LANGS.get_or_init(|| {
        let re = |p: &str| Regex::new(p).expect("code map pattern");
        vec![
            Lang {
                exts: &["rs"],
                patterns: vec![
                    re(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe|extern\s+\S+)\s+)*(?:fn|struct|enum|trait|type|mod|union|static|const)\s+([A-Za-z_][A-Za-z0-9_]*)"),
                    re(r"^\s*macro_rules!\s*([A-Za-z_][A-Za-z0-9_]*)"),
                ],
            },
            Lang {
                exts: &["py", "pyi"],
                patterns: vec![re(r"^\s*(?:async\s+)?(?:def|class)\s+([A-Za-z_]\w*)")],
            },
            Lang {
                exts: &["js", "jsx", "ts", "tsx", "mjs", "cjs"],
                patterns: vec![
                    re(r"^\s*(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?(?:async\s+)?(?:function\*?|class|interface|type|enum|namespace)\s+([A-Za-z_$][\w$]*)"),
                    re(r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::[^=]+)?=\s*(?:async\s*)?(?:\([^)]*\)\s*(?::[^=]+)?=>|function|[A-Za-z_$][\w$]*\s*=>)"),
                ],
            },
            Lang {
                exts: &["go"],
                patterns: vec![re(r"^func\s+(?:\([^)]*\)\s*)?([A-Za-z_]\w*)"), re(r"^type\s+([A-Za-z_]\w*)")],
            },
            Lang {
                exts: &["java", "kt", "kts", "scala", "cs", "swift", "dart"],
                patterns: vec![re(
                    r"^\s*(?:@\w+\s+)*(?:(?:public|private|protected|internal|static|final|abstract|sealed|open|data|override|partial|async|virtual|inline|suspend)\s+)*(?:class|interface|enum|record|object|fun|func|struct|protocol|extension|trait|def)\s+([A-Za-z_]\w*)",
                )],
            },
            Lang {
                exts: &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "m", "mm"],
                patterns: vec![
                    re(r"^\s*(?:typedef\s+)?(?:struct|class|enum|union|namespace)\s+([A-Za-z_]\w*)"),
                    re(r"^(?:[A-Za-z_][\w:<>,\*&\s]*?[\s\*&])([A-Za-z_]\w*)\s*\([^;]*$"),
                    re(r"^#define\s+([A-Za-z_]\w*)"),
                ],
            },
            Lang {
                exts: &["rb"],
                patterns: vec![re(r"^\s*(?:def|class|module)\s+(?:self\.)?([A-Za-z_][\w?!]*)")],
            },
            Lang {
                exts: &["php"],
                patterns: vec![re(r"^\s*(?:(?:abstract|final|public|private|protected|static)\s+)*(?:function|class|interface|trait|enum)\s+([A-Za-z_]\w*)")],
            },
            Lang {
                exts: &["sh", "bash", "zsh"],
                patterns: vec![re(r"^\s*(?:function\s+)?([A-Za-z_][\w-]*)\s*\(\)\s*\{?")],
            },
            Lang {
                exts: &["lua"],
                patterns: vec![re(r"^\s*(?:local\s+)?function\s+([A-Za-z_][\w.:]*)")],
            },
            Lang {
                exts: &["ex", "exs"],
                patterns: vec![re(r"^\s*(?:def|defp|defmodule|defmacro)\s+([A-Za-z_][\w.?!]*)")],
            },
            Lang {
                exts: &["hs"],
                patterns: vec![re(r"^(?:data|newtype|type|class)\s+([A-Z]\w*)"), re(r"^([a-z_]\w*)\s*::")],
            },
            Lang {
                exts: &["zig"],
                patterns: vec![re(r"^\s*(?:pub\s+)?(?:fn|const|var)\s+([A-Za-z_]\w*)")],
            },
        ]
    })
}

const NOT_NAMES: &[&str] = &["if", "for", "while", "switch", "return", "else", "sizeof", "catch", "do", "case"];

fn lang_for(path: &Path) -> Option<&'static Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    langs().iter().find(|l| l.exts.contains(&ext.as_str()))
}

fn ident_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").unwrap())
}

/// Definitions and identifier counts of one source file.
pub fn tags(path: &Path, text: &str) -> (Vec<Def>, BTreeMap<String, u32>) {
    let mut defs = Vec::new();
    let mut refs: BTreeMap<String, u32> = BTreeMap::new();
    let Some(lang) = lang_for(path) else { return (defs, refs) };
    for (i, line) in text.lines().enumerate() {
        if line.len() > 400 {
            continue;
        }
        for pattern in &lang.patterns {
            if let Some(name) = pattern.captures(line).and_then(|c| c.get(1)) {
                let name = name.as_str();
                if NOT_NAMES.contains(&name) {
                    continue;
                }
                defs.push(Def { name: name.to_string(), line: i as u32 + 1, text: crate::tools::truncate_text(line.trim(), 120) });
                break;
            }
        }
        for ident in ident_regex().find_iter(line) {
            if refs.len() >= MAX_IDENTS_PER_FILE && !refs.contains_key(ident.as_str()) {
                continue;
            }
            *refs.entry(ident.as_str().to_string()).or_insert(0) += 1;
        }
    }
    (defs, refs)
}

fn cache_path(cwd: &Path) -> PathBuf {
    super::own::dir(cwd).join("cache/codemap.json")
}

static MEMO: Mutex<Option<HashMap<PathBuf, Cache>>> = Mutex::new(None);

fn mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

/// Tags of every source file under `cwd` (respecting .gitignore),
/// re-reading only files whose size or mtime changed. Writes the cache
/// back only when something changed and Meccha keeps notes on `cwd`. This is
/// for what Meccha adds by itself (see [`crate::around`]).
pub fn scan(cwd: &Path) -> BTreeMap<String, FileTags> {
    scanned(cwd, false)
}

/// The same for the agent's own question, wherever it works.
pub fn scan_asked(cwd: &Path) -> BTreeMap<String, FileTags> {
    scanned(cwd, true)
}

fn scanned(cwd: &Path, asked: bool) -> BTreeMap<String, FileTags> {
    let mut guard = MEMO.lock().unwrap();
    let memo = guard.get_or_insert_with(HashMap::new);
    let cache = memo.entry(cwd.to_path_buf()).or_insert_with(|| {
        std::fs::read_to_string(cache_path(cwd)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    });
    let mut seen: HashSet<String> = HashSet::new();
    let mut changed = false;
    let mut walk = ignore::WalkBuilder::new(cwd);
    walk.hidden(true).git_ignore(true).git_global(false).parents(true);
    if !asked {
        crate::around::keep_to_work(cwd, &mut walk);
    }
    for entry in walk.build().flatten().take(MAX_FILES * 4) {
        if seen.len() >= MAX_FILES {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) || lang_for(entry.path()).is_none() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let rel = crate::tools::fs_tools::rel_display(cwd, entry.path());
        seen.insert(rel.clone());
        let (len, mtime) = (meta.len(), mtime_secs(&meta));
        if cache.files.get(&rel).is_some_and(|t| t.len == len && t.mtime == mtime) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        if bytes.iter().take(4096).any(|b| *b == 0) {
            continue;
        }
        let (defs, refs) = tags(entry.path(), &String::from_utf8_lossy(&bytes));
        cache.files.insert(rel, FileTags { len, mtime, defs, refs });
        changed = true;
    }
    let before = cache.files.len();
    cache.files.retain(|rel, _| seen.contains(rel));
    changed |= cache.files.len() != before;
    if changed && super::own::dir(cwd).is_dir() {
        if let Ok(text) = serde_json::to_string(&*cache) {
            let _ = crate::memory::write_atomic(&cache_path(cwd), &text);
        }
    }
    cache.files.clone()
}

/// What to centre the map on.
#[derive(Clone, Debug, Default)]
pub struct Focus {
    /// Files (relative to cwd or absolute) the work is about.
    pub files: Vec<String>,
    /// Identifiers mentioned in the request or brief.
    pub idents: Vec<String>,
}

impl Focus {
    /// Paths and identifiers named in free text (a brief, a request).
    pub fn from_text(text: &str, known: &BTreeMap<String, FileTags>) -> Focus {
        let defined: HashSet<&str> = known.values().flat_map(|t| t.defs.iter().map(|d| d.name.as_str())).collect();
        let mut focus = Focus::default();
        for word in text.split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | ',' | ';' | '[' | ']')) {
            let word = word.trim_end_matches(['.', ':', '!', '?']);
            let path = word.split(':').next().unwrap_or(word).trim_start_matches("./");
            if !path.is_empty() && known.contains_key(path) && !focus.files.iter().any(|f| f == path) {
                focus.files.push(path.to_string());
            }
        }
        for ident in ident_regex().find_iter(text) {
            let ident = ident.as_str();
            if ident.len() >= 3 && defined.contains(ident) && !focus.idents.iter().any(|i| i == ident) {
                focus.idents.push(ident.to_string());
            }
        }
        focus
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.idents.is_empty()
    }
}

fn is_compound(name: &str) -> bool {
    name.len() >= 8 && (name.contains('_') || name.contains('-') || name.chars().skip(1).any(|c| c.is_uppercase()) && name.chars().any(|c| c.is_lowercase()))
}

/// Definitions with their file and score, best first.
pub type RankedDefs = Vec<(String, Def, f64)>;

/// Ranked definitions: `(file, def, score)`, best first, plus files ranked
/// with no definitions.
pub fn rank(files: &BTreeMap<String, FileTags>, focus: &Focus) -> (RankedDefs, Vec<(String, f64)>) {
    let names: Vec<&String> = files.keys().collect();
    let index: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut definers: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, name) in names.iter().enumerate() {
        let mut seen = HashSet::new();
        for def in &files[*name].defs {
            if seen.insert(def.name.as_str()) {
                definers.entry(def.name.as_str()).or_default().push(i);
            }
        }
    }
    let focus_files: HashSet<usize> = focus.files.iter().filter_map(|f| index.get(f.trim_start_matches("./")).copied()).collect();
    let mentioned: HashSet<&str> = focus.idents.iter().map(String::as_str).collect();
    // Edges referencer → definer, by identifier.
    let n = names.len();
    let mut edges: Vec<Vec<(usize, f64, &str)>> = vec![Vec::new(); n];
    for (src, name) in names.iter().enumerate() {
        for (ident, count) in &files[*name].refs {
            let Some(defs) = definers.get(ident.as_str()) else { continue };
            let mut mul = 1.0;
            if mentioned.contains(ident.as_str()) {
                mul *= 10.0;
            }
            if is_compound(ident) {
                mul *= 10.0;
            }
            if ident.starts_with('_') {
                mul *= 0.1;
            }
            if defs.len() > 5 {
                mul *= 0.1;
            }
            if focus_files.contains(&src) {
                mul *= 50.0;
            }
            for &dst in defs {
                if dst == src {
                    continue;
                }
                edges[src].push((dst, mul * (*count as f64).sqrt(), ident.as_str()));
            }
        }
    }
    // Personalized PageRank (power iteration).
    let mut personal = vec![0.0; n];
    let mut seeds: HashSet<usize> = focus_files.clone();
    for ident in &mentioned {
        if let Some(defs) = definers.get(ident) {
            seeds.extend(defs.iter().copied());
        }
    }
    if seeds.is_empty() || n == 0 {
        personal.iter_mut().for_each(|p| *p = 1.0 / n.max(1) as f64);
    } else {
        for &s in &seeds {
            personal[s] = 1.0 / seeds.len() as f64;
        }
    }
    let totals: Vec<f64> = edges.iter().map(|e| e.iter().map(|(_, w, _)| w).sum()).collect();
    let mut rank = personal.clone();
    for _ in 0..30 {
        let mut next: Vec<f64> = personal.iter().map(|p| 0.15 * p).collect();
        let mut dangling = 0.0;
        for src in 0..n {
            if totals[src] <= 0.0 {
                dangling += rank[src];
                continue;
            }
            for (dst, w, _) in &edges[src] {
                next[*dst] += 0.85 * rank[src] * w / totals[src];
            }
        }
        for (i, value) in next.iter_mut().enumerate() {
            *value += 0.85 * dangling * personal[i];
        }
        rank = next;
    }
    // Spread each file's rank over the definitions it points at.
    let mut def_rank: HashMap<(usize, &str), f64> = HashMap::new();
    for src in 0..n {
        for (dst, w, ident) in &edges[src] {
            if totals[src] > 0.0 {
                *def_rank.entry((*dst, ident)).or_insert(0.0) += rank[src] * w / totals[src];
            }
        }
    }
    // Focus files' own definitions count too (they are what the work is on).
    for &f in &focus_files {
        for def in &files[names[f]].defs {
            *def_rank.entry((f, def.name.as_str())).or_insert(0.0) += rank[f] / files[names[f]].defs.len().max(1) as f64;
        }
    }
    // Definitions of the identifiers the focus names, even unreferenced.
    for ident in &mentioned {
        for &d in definers.get(ident).map(Vec::as_slice).unwrap_or(&[]) {
            *def_rank.entry((d, ident)).or_insert(0.0) += rank[d];
        }
    }
    let mut ranked: Vec<(String, Def, f64)> = Vec::new();
    for ((file, ident), score) in &def_rank {
        if let Some(def) = files[names[*file]].defs.iter().find(|d| d.name == *ident) {
            ranked.push((names[*file].clone(), def.clone(), *score));
        }
    }
    ranked.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)).then_with(|| a.1.line.cmp(&b.1.line)));
    let with_defs: HashSet<&str> = ranked.iter().map(|(f, _, _)| f.as_str()).collect();
    let mut others: Vec<(String, f64)> = (0..n).filter(|i| !with_defs.contains(names[*i].as_str())).map(|i| (names[i].clone(), rank[i])).collect();
    others.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
    (ranked, others)
}

fn render(defs: &[(String, Def, f64)]) -> String {
    let mut by_file: BTreeMap<&str, Vec<&Def>> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    for (file, def, _) in defs {
        if !by_file.contains_key(file.as_str()) {
            order.push(file);
        }
        by_file.entry(file).or_default().push(def);
    }
    let mut out = String::new();
    for file in order {
        out.push_str(file);
        out.push_str(":\n");
        let mut list = by_file[file].clone();
        list.sort_by_key(|d| d.line);
        for def in list {
            out.push_str(&format!("  {:>5}: {}\n", def.line, def.text));
        }
    }
    out
}

/// The map for `focus` within about `tokens` tokens (4 characters each),
/// binary-searched over how many ranked definitions to include (15%
/// tolerance). Empty when the project has no recognised source.
pub fn map(cwd: &Path, focus: &Focus, tokens: usize) -> String {
    let files = scan(cwd);
    map_of(&files, focus, tokens)
}

pub fn map_of(files: &BTreeMap<String, FileTags>, focus: &Focus, tokens: usize) -> String {
    if files.is_empty() {
        return String::new();
    }
    let (ranked, _) = rank(files, focus);
    if ranked.is_empty() {
        return String::new();
    }
    let budget = tokens.max(64) * 4;
    let (mut lo, mut hi) = (1usize, ranked.len());
    let mut best = String::new();
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let text = render(&ranked[..mid]);
        if text.len() <= budget {
            best = text;
            if (budget - best.len()) as f64 / budget as f64 <= 0.15 {
                break;
            }
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    best.trim_end().to_string()
}

pub fn tool_def() -> crate::provider::ToolDef {
    crate::provider::ToolDef::new(
        "CodeMap",
        "Ranked map of the definitions related to a focus (files, identifiers), with line numbers, within a token budget.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "focus": {"type": "array", "items": {"type": "string"}, "description": "empty: whole project"},
                "tokens": {"type": "integer"}
            }
        }),
    )
}

pub fn codemap_tool(ctx: &crate::tools::ToolContext, input: &serde_json::Value) -> crate::tools::ToolOutcome {
    let tokens = input.get("tokens").and_then(|v| v.as_u64()).map(|v| v as usize).unwrap_or(DEFAULT_TOKENS).clamp(128, 8192);
    let mut files = scan_asked(&ctx.cwd);
    let unread = ctx.permissions.unread();
    files.retain(|rel, _| !unread.leaves_out(&ctx.cwd.join(rel)));
    let mut focus = Focus::default();
    let items = crate::memory::registers::list_of(input, "focus");
    for item in items {
        let rel = crate::tools::fs_tools::rel_display(&ctx.cwd, &crate::config::resolve_user_path(&item, &ctx.cwd));
        if files.contains_key(&rel) {
            focus.files.push(rel);
        } else {
            focus.idents.push(item);
        }
    }
    let text = map_of(&files, &focus, tokens);
    if text.is_empty() {
        return crate::tools::ToolOutcome::ok(format!(
            "No source definitions found under {} ({} source files recognised). Use Glob and Grep instead.",
            meccha_sys::path::shown(&ctx.cwd),
            files.len()
        ));
    }
    crate::tools::ToolOutcome::ok(format!("Code map ({} source files; most related first):\n{text}", files.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regex_tags_find_definitions_across_languages() {
        let (defs, refs) = tags(Path::new("a.rs"), "pub fn parse_header(x: u8) {}\nstruct Config;\nimpl Config {}\npub(crate) async fn run() {}\n");
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["parse_header", "Config", "run"]);
        assert_eq!(refs["Config"], 2);
        let (py, _) = tags(Path::new("m.py"), "class Model:\n    def forward(self):\n        pass\n");
        assert_eq!(py.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["Model", "forward"]);
        let (ts, _) = tags(Path::new("x.ts"), "export const loadUser = async (id: string) => {}\nexport interface User {}\n");
        assert_eq!(ts.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["loadUser", "User"]);
        let (go, _) = tags(Path::new("x.go"), "func (s *Server) Serve() error {\n}\ntype Server struct{}\n");
        assert_eq!(go.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["Serve", "Server"]);
        assert!(tags(Path::new("notes.txt"), "fn x() {}").0.is_empty());
    }

    #[test]
    fn the_map_ranks_what_the_focus_uses_and_fits_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("config.rs"), "pub struct ConfigLoader;\npub fn load_config_file() {}\n").unwrap();
        std::fs::write(src.join("main.rs"), "fn main() { load_config_file(); let c = ConfigLoader; }\n").unwrap();
        std::fs::write(src.join("unrelated.rs"), "pub fn helper_unrelated_thing() {}\n").unwrap();
        let focus = Focus { files: vec!["src/main.rs".into()], idents: vec![] };
        let text = map(dir.path(), &focus, 1024);
        let config_at = text.find("src/config.rs:").expect(&text);
        assert!(text.contains("load_config_file"), "{text}");
        assert!(text.find("src/unrelated.rs").map(|at| at > config_at).unwrap_or(true), "{text}");
        // A tiny budget keeps only the best definitions.
        let small = map(dir.path(), &focus, 64);
        assert!(small.len() <= 64 * 4 && !small.is_empty(), "{small}");
        // Edits are seen at once.
        std::fs::write(src.join("config.rs"), "pub struct ConfigLoader;\npub fn load_config_file() {}\npub fn reload_config_now() {}\n").unwrap();
        let files = scan(dir.path());
        assert!(files["src/config.rs"].defs.iter().any(|d| d.name == "reload_config_now"));
        let found = Focus::from_text("look at src/config.rs and ConfigLoader", &files);
        assert_eq!(found.files, vec!["src/config.rs".to_string()]);
        assert_eq!(found.idents, vec!["ConfigLoader".to_string()]);
    }
}
