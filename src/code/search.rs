//! `CodeSearch`: ranked search of the workspace's code by meaning-bearing
//! words ("where are retries handled", "config file loading"), for when the
//! exact identifier is unknown. Files are split into symbol-sized chunks
//! (functions, methods, classes; windows of lines elsewhere), indexed in
//! memory incrementally (only changed files are re-read), and ranked with
//! BM25 over code-aware tokens (`parseConfig` and `parse_config` both match
//! "parse config"), weighting symbol names and paths over bodies and files
//! edited this session a little higher.
//!
//! With the `embeddings` cargo feature and `code.embeddings` configured (a
//! local OpenAI-compatible `/embeddings` endpoint), dense similarity is
//! fused with BM25 by reciprocal rank; without either, BM25 alone.

use super::outline;
use super::{int_arg, language_of, rel, str_arg};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// A local embeddings endpoint (used only with the `embeddings` feature).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingsConfig {
    /// OpenAI-compatible base URL, e.g. `http://127.0.0.1:8080/v1`.
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    /// Name of the environment variable holding a key, if one is needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
}

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "CodeSearch",
        "Ranked search over the workspace's code by words, for when you do not know the exact identifier or file: \"where are HTTP retries handled\", \"parse config file\", \"websocket reconnect\". Returns the best-matching functions, classes and sections with file:line ranges and the matching lines. Matches identifiers split into words (parseConfig, parse_config) and weights symbol names and paths. Use Grep for an exact string or regex, Lsp for definitions and references of a known symbol.",
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "What you are looking for, in words or identifiers."},
                "path": {"type": "string", "description": "Only search under this file or directory."},
                "max_results": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Results to return (default 10)."},
                "include_code": {"type": "boolean", "description": "Show each result's full code (up to 60 lines) instead of the matching lines."}
            },
            "required": ["query"]
        }),
    )
}

/// Code-aware tokens: whole identifiers and their camelCase/snake_case
/// parts, lowercased, with a plural `s` dropped.
pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |t: String| {
        let t = stem(t);
        if t.len() > 1 && !STOP.contains(&t.as_str()) {
            out.push(t);
        }
    };
    for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        if word.is_empty() {
            continue;
        }
        let parts = crate::memory::search::tokenize(word);
        let whole = word.trim_matches('_').to_lowercase();
        let split = parts.len() > 1 || word.contains('_');
        for part in parts {
            push(part);
        }
        if split && !whole.is_empty() {
            push(whole);
        }
    }
    out
}

/// Plural to singular, roughly: retries → retry, classes → class,
/// handlers → handler.
fn stem(t: String) -> String {
    if t.len() <= 3 || !t.is_ascii() {
        return t;
    }
    if t.len() > 4 && t.ends_with("ies") {
        return format!("{}y", &t[..t.len() - 3]);
    }
    if ["sses", "xes", "ches", "shes", "zes"].iter().any(|e| t.ends_with(e)) {
        return t[..t.len() - 2].to_string();
    }
    if t.ends_with('s') && !["ss", "us", "is"].iter().any(|e| t.ends_with(e)) {
        return t[..t.len() - 1].to_string();
    }
    t
}

/// Words too common in code or questions to rank by.
const STOP: &[&str] = &[
    "the", "and", "for", "is", "in", "of", "to", "an", "it", "be", "on", "or", "as", "at", "by", "if", "do", "we", "this", "that", "with", "where", "what", "how", "which", "are", "from", "let", "var", "fn", "def", "self", "pub", "return", "mut", "const", "new", "use", "import", "function", "else", "then", "end", "true", "false", "none", "null", "nil",
];

#[derive(Clone)]
struct Chunk {
    /// 0-based line range.
    start: usize,
    end: usize,
    /// `kind name` of the symbol, or empty for a window.
    label: String,
    /// Term frequencies: name and path terms count extra.
    tf: HashMap<String, u32>,
    len: u32,
}

struct FileEntry {
    stamp: (Option<SystemTime>, u64),
    chunks: Arc<Vec<Chunk>>,
}

#[derive(Default)]
struct Index {
    files: HashMap<PathBuf, FileEntry>,
}

fn indexes() -> &'static Mutex<HashMap<PathBuf, Index>> {
    static INDEXES: OnceLock<Mutex<HashMap<PathBuf, Index>>> = OnceLock::new();
    INDEXES.get_or_init(Default::default)
}

const WINDOW: usize = 40;
const MAX_CHUNK_LINES: usize = 150;

/// Whether a file is worth indexing: source, docs, config.
fn indexable(path: &Path) -> bool {
    language_of(path).is_some() || path.extension().is_some_and(|e| matches!(e.to_str().unwrap_or(""), "txt" | "rst" | "cfg" | "ini" | "proto" | "graphql" | "sql" | "gradle" | "cmake" | "mk")) || path.file_name().is_some_and(|n| matches!(n.to_str().unwrap_or(""), "Makefile" | "Dockerfile" | "Justfile" | "Rakefile"))
}

fn chunk_file(rel_path: &str, path: &Path, text: &str) -> Vec<Chunk> {
    let lines: Vec<&str> = text.lines().collect();
    let path_terms = tokens(rel_path);
    let mut spans: Vec<(usize, usize, String, Vec<String>)> = Vec::new();
    let mut covered = vec![false; lines.len()];
    if let Some(o) = outline::outline(path, text) {
        // Leaf symbols (those containing no other symbol) are the chunks;
        // a container's own lines are covered by its leaves and windows.
        for s in &o.symbols {
            let has_child = o.symbols.iter().any(|c| c.line != s.line && c.start >= s.start && c.end <= s.end && c.line > s.line);
            let end = s.end.min(lines.len().saturating_sub(1));
            if has_child && end > s.line + 1 {
                // The container's header still says what lives in it.
                spans.push((s.start, s.line, format!("{} {}", s.kind, s.qualified()), tokens(&s.qualified())));
                for flag in covered.iter_mut().take(s.line + 1).skip(s.start) {
                    *flag = true;
                }
                continue;
            }
            let mut from = s.start;
            while from <= end {
                let to = (from + MAX_CHUNK_LINES - 1).min(end);
                spans.push((from, to, format!("{} {}", s.kind, s.qualified()), tokens(&s.qualified())));
                from = to + 1;
            }
            for flag in covered.iter_mut().take(end + 1).skip(s.start) {
                *flag = true;
            }
        }
    }
    // Windows over everything else.
    let mut i = 0;
    while i < lines.len() {
        if covered[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < lines.len() && !covered[i] && i - start < WINDOW {
            i += 1;
        }
        if lines[start..i].iter().any(|l| !l.trim().is_empty()) {
            spans.push((start, i - 1, String::new(), Vec::new()));
        }
    }
    spans
        .into_iter()
        .map(|(start, end, label, name_terms)| {
            let mut tf: HashMap<String, u32> = HashMap::new();
            let body = lines[start..=end.min(lines.len().saturating_sub(1))].join("\n");
            for t in tokens(&body) {
                *tf.entry(t).or_default() += 1;
            }
            for t in name_terms {
                *tf.entry(t).or_default() += 3;
            }
            for t in &path_terms {
                *tf.entry(t.clone()).or_default() += 2;
            }
            let len = tf.values().sum();
            Chunk { start, end, label, tf, len }
        })
        .collect()
}

/// Bring the index for `root` up to date with the files under `scope`;
/// returns (path, chunks) for each.
fn refresh(root: &Path, scope: &Path, unread: &crate::permissions::Unread) -> Vec<(PathBuf, Arc<Vec<Chunk>>)> {
    let files = super::walk_files(scope, 30_000, |p| indexable(p) && !unread.leaves_out(p));
    let mut all = indexes().lock().unwrap();
    let index = all.entry(root.to_path_buf()).or_default();
    let mut out = Vec::with_capacity(files.len());
    let seen: HashSet<&PathBuf> = files.iter().collect();
    if scope == root {
        index.files.retain(|p, _| seen.contains(p));
    }
    for path in &files {
        let Ok(meta) = std::fs::metadata(path) else { continue };
        let stamp = (meta.modified().ok(), meta.len());
        if let Some(entry) = index.files.get(path) {
            if entry.stamp == stamp {
                out.push((path.clone(), entry.chunks.clone()));
                continue;
            }
        }
        let Ok(text) = crate::code::read_to_string(path) else { continue };
        let rel_path = path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
        let chunks = Arc::new(chunk_file(&rel_path, path, &text));
        index.files.insert(path.clone(), FileEntry { stamp, chunks: chunks.clone() });
        out.push((path.clone(), chunks));
    }
    out
}

/// A ranked chunk.
#[derive(Clone)]
struct Hit {
    path: PathBuf,
    chunk: Chunk,
    score: f64,
}

fn rank(files: &[(PathBuf, Arc<Vec<Chunk>>)], query: &str, edited: &HashSet<PathBuf>) -> Vec<Hit> {
    let mut terms = tokens(query);
    terms.sort();
    terms.dedup();
    if terms.is_empty() {
        return Vec::new();
    }
    let total: usize = files.iter().map(|(_, c)| c.len()).sum();
    if total == 0 {
        return Vec::new();
    }
    let avg = files.iter().flat_map(|(_, c)| c.iter().map(|c| c.len as f64)).sum::<f64>() / total as f64;
    let df: Vec<f64> = terms.iter().map(|t| files.iter().flat_map(|(_, c)| c.iter()).filter(|c| c.tf.contains_key(t)).count() as f64).collect();
    let n = total as f64;
    let idf: Vec<f64> = df.iter().map(|df| ((n - df + 0.5) / (df + 0.5) + 1.0).ln()).collect();
    let (k1, b) = (1.2, 0.75);
    let mut hits = Vec::new();
    for (path, chunks) in files {
        let boost = if edited.contains(path) { 1.15 } else { 1.0 };
        for chunk in chunks.iter() {
            let mut score = 0.0;
            let mut matched = 0;
            for (term, idf) in terms.iter().zip(&idf) {
                let Some(&tf) = chunk.tf.get(term) else { continue };
                matched += 1;
                let tf = tf as f64;
                score += idf * tf * (k1 + 1.0) / (tf + k1 * (1.0 - b + b * chunk.len as f64 / avg.max(1.0)));
            }
            if matched == 0 {
                continue;
            }
            // Chunks matching more of the query's terms rank above ones
            // repeating a single term.
            let coverage = matched as f64 / terms.len() as f64;
            hits.push(Hit { path: path.clone(), chunk: chunk.clone(), score: score * (0.5 + coverage) * boost });
        }
    }
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.path.cmp(&b.path)).then(a.chunk.start.cmp(&b.chunk.start)));
    hits
}

/// The lines of a chunk that match the most query terms (up to 4), in order.
fn matching_lines(lines: &[&str], chunk: &Chunk, terms: &HashSet<String>) -> Vec<usize> {
    let end = chunk.end.min(lines.len().saturating_sub(1));
    let mut scored: Vec<(usize, usize)> = (chunk.start..=end)
        .map(|i| (tokens(lines[i]).into_iter().filter(|t| terms.contains(t)).collect::<HashSet<_>>().len(), i))
        .filter(|(n, _)| *n > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut picked: Vec<usize> = scored.into_iter().take(4).map(|(_, i)| i).collect();
    picked.sort();
    picked
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(query) = str_arg(input, "query") else { return ToolOutcome::err("CodeSearch requires 'query'.") };
    let max = int_arg(input, "max_results", 10, 1, 50) as usize;
    let include_code = input.get("include_code").and_then(Value::as_bool).unwrap_or(false);
    let root = ctx.cwd.clone();
    let scope = str_arg(input, "path").map(|p| crate::config::resolve_user_path(p, &ctx.cwd)).unwrap_or_else(|| root.clone());
    if !scope.exists() {
        return ToolOutcome::err(format!("{} does not exist.", rel(ctx, &scope)));
    }
    if tokens(query).is_empty() {
        return ToolOutcome::err("The query has no searchable words; describe what the code does, or use Grep for symbols and punctuation.");
    }
    let edited: HashSet<PathBuf> = ctx.state.edited_files.lock().unwrap().clone();
    let query_owned = query.to_string();
    let unread = ctx.permissions.unread();
    let (files, hits) = match tokio::task::spawn_blocking(move || {
        let files = refresh(&root, &scope, &unread);
        let hits = rank(&files, &query_owned, &edited);
        (files.len(), hits)
    })
    .await
    {
        Ok(result) => result,
        Err(err) => return ToolOutcome::err(format!("CodeSearch failed: {err}")),
    };
    #[cfg(feature = "embeddings")]
    let (hits, engine) = match &super::settings(ctx).embeddings {
        Some(config) if !config.base_url.is_empty() => match dense::rerank(config, query, hits.clone(), max).await {
            Ok(fused) => (fused, format!("BM25 + embeddings ({})", config.model)),
            Err(err) => (hits, format!("BM25 (embeddings unavailable: {err})")),
        },
        _ => (hits, "BM25".to_string()),
    };
    #[cfg(not(feature = "embeddings"))]
    let engine = "BM25".to_string();
    if hits.is_empty() {
        return ToolOutcome::ok(format!("No code matches `{query}` in {files} files. Try other words (what the code does, not how it is named), or Grep for a literal."));
    }
    let terms: HashSet<String> = tokens(query).into_iter().collect();
    let mut out = format!("Top {} of {} matching sections for `{query}` ({files} files, {engine}):", hits.len().min(max), hits.len());
    let mut texts: HashMap<PathBuf, String> = HashMap::new();
    for hit in hits.iter().take(max) {
        let text = texts.entry(hit.path.clone()).or_insert_with(|| crate::code::read_to_string(&hit.path).unwrap_or_default());
        let lines: Vec<&str> = text.lines().collect();
        let label = if hit.chunk.label.is_empty() { String::new() } else { format!("  {}", hit.chunk.label) };
        out.push_str(&format!("\n\n{}:{}-{}{label}", rel(ctx, &hit.path), hit.chunk.start + 1, hit.chunk.end + 1));
        let end = hit.chunk.end.min(lines.len().saturating_sub(1));
        if include_code {
            for (i, line) in lines.iter().enumerate().take(end.min(hit.chunk.start + 59) + 1).skip(hit.chunk.start) {
                out.push_str(&format!("\n{:>6}\t{line}", i + 1));
            }
        } else {
            for i in matching_lines(&lines, &hit.chunk, &terms) {
                out.push_str(&format!("\n{:>6}\t{}", i + 1, crate::tools::truncate_text(lines[i].trim_end(), 200)));
            }
        }
    }
    ToolOutcome::ok(out)
}

#[cfg(feature = "embeddings")]
mod dense {
    //! Dense reranking through a local embeddings endpoint, fused with
    //! BM25 by reciprocal rank. Embeddings are cached by chunk text.

    use super::{EmbeddingsConfig, Hit};
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    /// BM25 candidates reranked (more than are shown, so dense similarity
    /// can lift one from below the cut).
    const CANDIDATES: usize = 60;

    fn cache() -> &'static Mutex<HashMap<u64, Vec<f32>>> {
        static CACHE: OnceLock<Mutex<HashMap<u64, Vec<f32>>>> = OnceLock::new();
        CACHE.get_or_init(Default::default)
    }

    fn key(text: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        h.finish()
    }

    async fn embed(config: &EmbeddingsConfig, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let url = format!("{}/embeddings", config.base_url.trim_end_matches('/'));
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
        let mut request = client.post(&url).json(&serde_json::json!({"model": config.model, "input": texts}));
        if let Some(var) = &config.api_key_env {
            if let Ok(key) = std::env::var(var) {
                request = request.bearer_auth(key);
            }
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status()));
        }
        let body: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
        let data = body.get("data").and_then(|d| d.as_array()).ok_or("no data in the response")?;
        data.iter()
            .map(|item| item.get("embedding").and_then(|e| e.as_array()).map(|v| v.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect()).ok_or_else(|| "no embedding".to_string()))
            .collect()
    }

    fn cosine(a: &[f32], b: &[f32]) -> f32 {
        let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
        let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
        if na == 0.0 || nb == 0.0 {
            0.0
        } else {
            dot / (na * nb)
        }
    }

    /// Reciprocal-rank fusion of two orderings of the same items.
    pub fn rrf(first: &[usize], second: &[usize]) -> Vec<usize> {
        let mut score: HashMap<usize, f64> = HashMap::new();
        for list in [first, second] {
            for (rank, item) in list.iter().enumerate() {
                *score.entry(*item).or_default() += 1.0 / (60.0 + rank as f64 + 1.0);
            }
        }
        let mut items: Vec<usize> = score.keys().copied().collect();
        items.sort_by(|a, b| score[b].partial_cmp(&score[a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(b)));
        items
    }

    pub async fn rerank(config: &EmbeddingsConfig, query: &str, hits: Vec<Hit>, max: usize) -> Result<Vec<Hit>, String> {
        let candidates: Vec<Hit> = hits.into_iter().take(CANDIDATES.max(max)).collect();
        let texts: Vec<String> = candidates
            .iter()
            .map(|h| {
                let text = crate::code::read_to_string(&h.path).unwrap_or_default();
                let body: Vec<&str> = text.lines().skip(h.chunk.start).take(h.chunk.end + 1 - h.chunk.start).collect();
                format!("{}\n{}\n{}", h.path.display(), h.chunk.label, body.join("\n"))
            })
            .collect();
        let missing: Vec<String> = {
            let cache = cache().lock().unwrap();
            texts.iter().filter(|t| !cache.contains_key(&key(t))).cloned().collect()
        };
        if !missing.is_empty() {
            let vectors = embed(config, &missing).await?;
            let mut cache = cache().lock().unwrap();
            for (text, vector) in missing.iter().zip(vectors) {
                cache.insert(key(text), vector);
            }
        }
        let query_vector = embed(config, &[query.to_string()]).await?.pop().ok_or("no query embedding")?;
        let cache = cache().lock().unwrap();
        let mut dense: Vec<(usize, f32)> = texts.iter().enumerate().map(|(i, t)| (i, cache.get(&key(t)).map(|v| cosine(v, &query_vector)).unwrap_or(0.0))).collect();
        dense.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let lexical: Vec<usize> = (0..candidates.len()).collect();
        let dense: Vec<usize> = dense.into_iter().map(|(i, _)| i).collect();
        Ok(rrf(&lexical, &dense).into_iter().map(|i| candidates[i].clone()).collect())
    }

    #[cfg(test)]
    #[test]
    fn rrf_rewards_agreement() {
        // Second in both beats first in one and last in the other.
        assert_eq!(rrf(&[0, 1, 2, 3], &[3, 1, 2, 0])[0], 1);
        assert_eq!(rrf(&[0, 1, 2], &[0, 2, 1])[0], 0);
        assert_eq!(rrf(&[0, 1], &[0, 1]), vec![0, 1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::test_context;

    #[test]
    fn tokens_split_identifiers() {
        let t = tokens("fn parseConfigFile(retry_count: u32) -> HTTPClient");
        for want in ["parse", "config", "file", "parseconfigfile", "retry", "count", "retry_count", "httpclient"] {
            assert!(t.contains(&want.to_string()), "{want} in {t:?}");
        }
        assert!(!t.contains(&"fn".to_string()));
        assert_eq!(tokens("retries handlers classes status"), vec!["retry", "handler", "class", "status"]);
    }

    #[tokio::test]
    async fn ranks_the_symbol_that_does_the_thing() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::create_dir_all(dir.path().join("src/net")).unwrap();
        std::fs::write(
            dir.path().join("src/net/client.rs"),
            "pub struct Client;\n\nimpl Client {\n    /// Send with exponential backoff.\n    pub fn send_with_retry(&self, max_retries: u32) {\n        for attempt in 0..max_retries {\n            backoff(attempt);\n        }\n    }\n\n    pub fn close(&self) {}\n}\n\nfn backoff(attempt: u32) {}\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("src/config.rs"), "pub fn load_config_file(path: &str) -> Config {\n    parse_toml(path)\n}\n\nfn parse_toml(p: &str) -> Config { todo!() }\n").unwrap();
        std::fs::write(dir.path().join("README.md"), "# Demo\n\nA client that retries requests.\n").unwrap();
        let out = run(&ctx, &json!({"query": "retry with backoff"})).await;
        assert!(!out.is_error, "{}", out.output);
        let first = out.output.split("\n\n").nth(1).unwrap();
        assert!(first.starts_with("src/net/client.rs:4-9  method Client::send_with_retry"), "{}", out.output);
        assert!(out.output.contains("     5\t    pub fn send_with_retry"), "{}", out.output);
        let out = run(&ctx, &json!({"query": "load config", "max_results": 1, "include_code": true})).await;
        assert!(out.output.contains("src/config.rs:1-3  function load_config_file") && out.output.contains("     2\t    parse_toml(path)"), "{}", out.output);
        assert!(!out.output.contains("client.rs"), "{}", out.output);
        // Changes are picked up; scoping works.
        std::fs::write(dir.path().join("src/config.rs"), "pub fn read_settings() {}\n").unwrap();
        let out = run(&ctx, &json!({"query": "settings", "path": "src"})).await;
        assert!(out.output.contains("src/config.rs:1-1  function read_settings"), "{}", out.output);
        let none = run(&ctx, &json!({"query": "kubernetes"})).await;
        assert!(none.output.starts_with("No code matches"), "{}", none.output);
    }
}
