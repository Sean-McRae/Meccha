//! File outlines: the definitions in a file with their full line ranges
//! (doc comments and attributes included), for SymbolEdit, the Lsp
//! fallback, CodeSearch chunks and TestImpact.
//!
//! The engine is pluggable. Until a parser-backed one is registered with
//! [`set_provider`], a heuristic answers: comments and string literals are
//! blanked first (so braces and keywords inside them never count), then
//! per-language definition patterns find each symbol and brace matching
//! (or indentation, for Python) finds where it ends. It covers Rust, Go,
//! C/C++, Java/Kotlin/C#/Scala/Swift/Dart/PHP, JavaScript/TypeScript,
//! Python, Ruby, Lua, Zig and shell.

use regex::Regex;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};

#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    pub name: String,
    /// function, method, struct, class, enum, trait, impl, interface, type,
    /// module, constant, macro.
    pub kind: &'static str,
    /// The enclosing definition's name (`impl Foo` → `Foo`).
    pub container: Option<String>,
    /// First line (0-based), including doc comments and attributes.
    pub start: usize,
    /// The line the name is on, and its character column.
    pub line: usize,
    pub column: usize,
    /// Last line, inclusive.
    pub end: usize,
    /// The declaration's first line, trimmed.
    pub signature: String,
}

impl Symbol {
    pub fn qualified(&self) -> String {
        match &self.container {
            Some(container) => format!("{container}::{}", self.name),
            None => self.name.clone(),
        }
    }
}

pub struct Outline {
    pub symbols: Vec<Symbol>,
    /// Which engine answered, for "via …" notes.
    pub engine: &'static str,
}

/// A source of outlines.
pub trait OutlineProvider: Send + Sync {
    /// The definitions in `text` (the contents of `path`), or `None` for a
    /// language the provider does not handle.
    fn outline(&self, path: &Path, text: &str) -> Option<Vec<Symbol>>;
    fn engine(&self) -> &'static str;
}

static PROVIDER: RwLock<Option<Arc<dyn OutlineProvider>>> = RwLock::new(None);

/// Register a parser-backed outline engine; the heuristic and the code
/// map stay the fallbacks for languages it does not handle.
pub fn set_provider(provider: Arc<dyn OutlineProvider>) {
    *PROVIDER.write().unwrap() = Some(provider);
}

/// The outline of `text`, the contents of `path`: a registered engine,
/// else the heuristic (ranges from brace or indentation matching), else
/// the code map's definition tags (`memory::codemap`, which knows a few
/// more languages) with each range running to the next definition.
pub fn outline(path: &Path, text: &str) -> Option<Outline> {
    let provider = PROVIDER.read().unwrap().clone();
    if let Some(provider) = provider {
        if let Some(symbols) = provider.outline(path, text) {
            return Some(Outline { symbols, engine: provider.engine() });
        }
    }
    if let Some(symbols) = super::language_of(path).and_then(|lang| heuristic(lang, text)) {
        return Some(Outline { symbols, engine: "heuristic outline" });
    }
    CodeMapOutline.outline(path, text).map(|symbols| Outline { symbols, engine: CodeMapOutline.engine() })
}

/// The code map's tags as an outline: names and lines from
/// `memory::codemap::tags`, each definition ending where the next begins
/// (trailing blank lines left out). No containers: the tags have none.
pub struct CodeMapOutline;

impl OutlineProvider for CodeMapOutline {
    fn outline(&self, path: &Path, text: &str) -> Option<Vec<Symbol>> {
        let (defs, _) = crate::memory::codemap::tags(path, text);
        if defs.is_empty() {
            return None;
        }
        let lines: Vec<&str> = text.lines().collect();
        let starts: Vec<usize> = defs.iter().map(|d| (d.line as usize).saturating_sub(1)).collect();
        let symbols = defs
            .iter()
            .enumerate()
            .map(|(i, def)| {
                let start = starts[i];
                let mut end = starts.get(i + 1).map(|next| next.saturating_sub(1)).unwrap_or(lines.len().saturating_sub(1)).max(start);
                while end > start && lines.get(end).is_some_and(|l| l.trim().is_empty()) {
                    end -= 1;
                }
                let raw = lines.get(start).copied().unwrap_or("");
                let column = raw.find(def.name.as_str()).map(|byte| raw[..byte].chars().count()).unwrap_or(0);
                let first = def.text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').find(|w| !w.is_empty() && !matches!(*w, "pub" | "export" | "public" | "private" | "static" | "local" | "async")).unwrap_or("");
                let kind = match first {
                    "defmodule" | "module" => "module",
                    "class" | "data" | "newtype" => "class",
                    "type" => "type",
                    "defmacro" => "macro",
                    _ => "function",
                };
                Symbol { name: def.name.clone(), kind, container: None, start, line: start, column, end, signature: def.text.clone() }
            })
            .collect();
        Some(symbols)
    }

    fn engine(&self) -> &'static str {
        "code map tags"
    }
}

/// Symbols matching `query`: `name`, `Container::name` or `Container.name`.
pub fn find<'a>(symbols: &'a [Symbol], query: &str) -> Vec<&'a Symbol> {
    let query = query.trim().trim_end_matches("()");
    let (container, name) = match query.rsplit_once("::").or_else(|| query.rsplit_once('.')) {
        Some((c, n)) => (Some(c.rsplit("::").next().unwrap_or(c).rsplit('.').next().unwrap_or(c)), n),
        None => (None, query),
    };
    let exact: Vec<&Symbol> = symbols
        .iter()
        .filter(|s| s.name == name && container.is_none_or(|c| s.container.as_deref() == Some(c)))
        .collect();
    if !exact.is_empty() || container.is_none() {
        return exact;
    }
    // `Type::method` where the outline has no container (free function).
    symbols.iter().filter(|s| s.name == name).collect()
}

/// The innermost symbol whose range holds `line`.
pub fn enclosing(symbols: &[Symbol], line: usize) -> Option<&Symbol> {
    symbols.iter().filter(|s| s.start <= line && line <= s.end).min_by_key(|s| s.end - s.start)
}

#[derive(Clone, Copy, PartialEq)]
enum Family {
    /// `//` and `/* */`, `'x'` is a character, `"…"` a string.
    C,
    /// Rust: as C, plus lifetimes, raw strings and nested block comments.
    Rust,
    /// JavaScript/TypeScript/Dart/PHP: as C, with `'…'` and `` `…` `` strings.
    Js,
    /// Go: as C, with `` `…` `` raw strings.
    Go,
    /// `#` comments, `'…'`/`"…"` strings (Python adds triple quotes).
    Hash,
    Python,
    /// `--` comments.
    Lua,
}

fn family(lang: &str) -> Option<Family> {
    Some(match lang {
        "rust" => Family::Rust,
        "c" | "cpp" | "java" | "kotlin" | "csharp" | "scala" | "swift" | "zig" => Family::C,
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "dart" | "php" => Family::Js,
        "go" => Family::Go,
        "python" => Family::Python,
        "ruby" | "shellscript" => Family::Hash,
        "lua" => Family::Lua,
        _ => return None,
    })
}

/// `text` with comment and string-literal contents replaced by spaces,
/// line structure and character columns kept.
pub fn mask(lang: &str, text: &str) -> String {
    let Some(fam) = family(lang) else { return text.to_string() };
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    let line_comment: &[&str] = match fam {
        Family::Hash | Family::Python => &["#"],
        Family::Lua => &["--"],
        Family::Js if lang == "php" => &["//", "#"],
        _ => &["//"],
    };
    let block = !matches!(fam, Family::Hash | Family::Python | Family::Lua);
    let starts = |i: usize, s: &str| s.chars().enumerate().all(|(k, c)| chars.get(i + k) == Some(&c));
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // Line comments.
        if line_comment.iter().any(|m| starts(i, m)) && !(fam == Family::Hash && lang == "shellscript" && i > 0 && !chars[i - 1].is_whitespace()) {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        // Block comments (nested in Rust).
        if block && starts(i, "/*") {
            let mut depth = 0;
            while i < chars.len() {
                if starts(i, "/*") {
                    depth += 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                if starts(i, "*/") {
                    depth -= 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    if depth == 0 || fam != Family::Rust {
                        break;
                    }
                    continue;
                }
                out.push(blank(chars[i]));
                i += 1;
            }
            continue;
        }
        if fam == Family::Lua && starts(i, "--[[") {
            while i < chars.len() && !starts(i, "]]") {
                out.push(blank(chars[i]));
                i += 1;
            }
            continue;
        }
        // Python triple-quoted strings.
        if fam == Family::Python && (starts(i, "\"\"\"") || starts(i, "'''")) {
            let quote: String = chars[i..i + 3].iter().collect();
            out.extend(chars[i..i + 3].iter());
            i += 3;
            while i < chars.len() && !starts(i, &quote) {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    out.push(' ');
                    out.push(blank(chars[i + 1]));
                    i += 2;
                    continue;
                }
                out.push(blank(chars[i]));
                i += 1;
            }
            if i < chars.len() {
                out.extend(quote.chars());
                i += 3;
            }
            continue;
        }
        // Rust raw strings: r"…", r#"…"#, br#"…"#.
        if fam == Family::Rust && (c == 'r' || (c == 'b' && chars.get(i + 1) == Some(&'r'))) && (i == 0 || !ident(chars[i - 1])) {
            let mut j = i + if c == 'b' { 2 } else { 1 };
            let mut hashes = 0;
            while chars.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if chars.get(j) == Some(&'"') {
                let close: String = std::iter::once('"').chain(std::iter::repeat_n('#', hashes)).collect();
                out.extend(chars[i..=j].iter());
                i = j + 1;
                while i < chars.len() && !starts(i, &close) {
                    out.push(blank(chars[i]));
                    i += 1;
                }
                if i < chars.len() {
                    out.extend(close.chars());
                    i += close.chars().count();
                }
                continue;
            }
        }
        // Rust lifetimes are not character literals.
        if fam == Family::Rust && c == '\'' {
            let is_char = chars.get(i + 1) == Some(&'\\') || chars.get(i + 2) == Some(&'\'');
            if !is_char {
                out.push(c);
                i += 1;
                continue;
            }
        }
        let quote = match fam {
            Family::Rust | Family::C => matches!(c, '"' | '\''),
            Family::Js => matches!(c, '"' | '\'' | '`'),
            Family::Go => matches!(c, '"' | '\'' | '`'),
            Family::Hash | Family::Python | Family::Lua => matches!(c, '"' | '\''),
        };
        if quote {
            // Shell words like don't are rare in code; a quote with no
            // closing one on its line is left alone.
            let raw = c == '`' && fam == Family::Go;
            let multiline = c == '`' || (fam == Family::Rust && c == '"') || (fam == Family::C && c == '"' && lang == "zig");
            let mut j = i + 1;
            let mut closed = false;
            while j < chars.len() {
                if chars[j] == '\\' && !raw {
                    j += 2;
                    continue;
                }
                if chars[j] == c {
                    closed = true;
                    break;
                }
                if chars[j] == '\n' && !multiline {
                    break;
                }
                j += 1;
            }
            if !closed {
                out.push(c);
                i += 1;
                continue;
            }
            out.push(c);
            for &k in &chars[i + 1..j] {
                out.push(blank(k));
            }
            out.push(c);
            i = j + 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.into_iter().collect()
}

struct Pattern {
    re: Regex,
    kind: &'static str,
    /// Capture group of the name.
    name: usize,
    /// Capture group of a container named on the same line (Go receivers,
    /// C++ `Type::method`), if any.
    container: Option<usize>,
    /// Must have a body (`{`) to count (C prototypes do not).
    needs_body: bool,
    /// Only inside a class-like container (JS/Java methods).
    member: bool,
}

fn p(re: &str, kind: &'static str, name: usize) -> Pattern {
    Pattern { re: Regex::new(re).expect("outline pattern"), kind, name, container: None, needs_body: false, member: false }
}

fn patterns(lang: &str) -> &'static [Pattern] {
    static RUST: OnceLock<Vec<Pattern>> = OnceLock::new();
    static GO: OnceLock<Vec<Pattern>> = OnceLock::new();
    static JS: OnceLock<Vec<Pattern>> = OnceLock::new();
    static JAVA: OnceLock<Vec<Pattern>> = OnceLock::new();
    static CPP: OnceLock<Vec<Pattern>> = OnceLock::new();
    static PY: OnceLock<Vec<Pattern>> = OnceLock::new();
    static RUBY: OnceLock<Vec<Pattern>> = OnceLock::new();
    static LUA: OnceLock<Vec<Pattern>> = OnceLock::new();
    static SH: OnceLock<Vec<Pattern>> = OnceLock::new();
    static ZIG: OnceLock<Vec<Pattern>> = OnceLock::new();
    const VIS: &str = r"(?:pub(?:\s*\([^)]*\))?\s+)?";
    match lang {
        "rust" => RUST.get_or_init(|| {
            vec![
                p(&format!(r"^\s*{VIS}(?:default\s+)?(?:(?:const|async|unsafe|extern(?:\s+\x22[^\x22]*\x22)?)\s+)*fn\s+([A-Za-z_][A-Za-z0-9_]*)"), "function", 1),
                p(&format!(r"^\s*{VIS}(struct|enum|union|trait|type|mod)\s+([A-Za-z_][A-Za-z0-9_]*)"), "", 2),
                p(r"^\s*(?:#\[macro_export\]\s*)?macro_rules!\s*([A-Za-z_][A-Za-z0-9_]*)", "macro", 1),
                p(&format!(r"^\s*{VIS}(?:const|static)\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*:"), "constant", 1),
                p(r"^\s*(?:unsafe\s+)?impl\b\s*(?:<.*?>)?\s*(.+?)\s*(?:\{.*|\bwhere\b.*)?$", "impl", 1),
            ]
        }),
        "go" => GO.get_or_init(|| {
            vec![
                Pattern { container: Some(1), ..p(r"^func\s*(?:\(\s*(?:[A-Za-z_]\w*\s+)?\*?\s*([A-Za-z_]\w*)(?:\[[^\]]*\])?\s*\)\s*)?([A-Za-z_]\w*)", "function", 2) },
                p(r"^type\s+([A-Za-z_]\w*)\b", "type", 1),
                p(r"^(?:var|const)\s+([A-Za-z_]\w*)\b", "constant", 1),
            ]
        }),
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => JS.get_or_init(|| {
            const EXP: &str = r"(?:export\s+)?(?:default\s+)?(?:declare\s+)?";
            vec![
                p(&format!(r"^\s*{EXP}(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)"), "function", 1),
                p(&format!(r"^\s*{EXP}(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)"), "class", 1),
                p(&format!(r"^\s*{EXP}(interface|enum|namespace|module)\s+([A-Za-z_$][\w$.]*)"), "", 2),
                p(&format!(r"^\s*{EXP}type\s+([A-Za-z_$][\w$]*)\s*(?:<[^=]*>)?\s*="), "type", 1),
                p(r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::[^=]*)?=\s*(?:async\s+)?(?:function\b|\([^)]*\)?\s*(?::[^=]*)?(?:=>|$)|[A-Za-z_$][\w$]*\s*=>)", "function", 1),
                Pattern { needs_body: true, member: true, ..p(r"^\s*(?:(?:public|private|protected|static|async|readonly|override|abstract|get|set)\s+)*\*?\s*(#?[A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*\(", "method", 1) },
            ]
        }),
        "java" | "kotlin" | "csharp" | "scala" | "swift" | "dart" | "php" => JAVA.get_or_init(|| {
            const MODS: &str = r"(?:(?:public|private|protected|internal|static|final|abstract|sealed|partial|data|open|export|inner|annotation|fileprivate|override|virtual|async|readonly|unsafe|extern|new|synchronized|native|default|suspend|inline|operator|mutating|@\w+(?:\([^)]*\))?)\s+)*";
            vec![
                p(&format!(r"^\s*{MODS}(class|interface|enum|record|struct|object|trait|protocol|extension)\s+([A-Za-z_]\w*)"), "", 2),
                p(&format!(r"^\s*{MODS}(?:fun|func|def)\s+(?:<[^>]*>\s*)?(?:[A-Za-z_]\w*\.)?([A-Za-z_]\w*)"), "function", 1),
                p(&format!(r"^\s*{MODS}function\s+&?\s*([A-Za-z_]\w*)"), "function", 1),
                Pattern { needs_body: true, ..p(&format!(r"^\s*{MODS}(?:<[^>]*>\s*)?[\w<>\[\],.?]+(?:\s*<[^>]*>)?\s+([A-Za-z_]\w*)\s*\("), "method", 1) },
            ]
        }),
        "c" | "cpp" => CPP.get_or_init(|| {
            vec![
                Pattern { needs_body: true, ..p(r"^\s*(?:typedef\s+)?(?:template\s*<[^>]*>\s*)?(class|struct|union|enum(?:\s+class)?|namespace)\s+([A-Za-z_]\w*)", "", 2) },
                Pattern {
                    needs_body: true,
                    container: Some(1),
                    ..p(r"^\s*(?:template\s*<[^>]*>\s*)?(?:[\w*&<>,:\s]+?[\s*&]+)?(?:([A-Za-z_]\w*)::)?(~?[A-Za-z_]\w*)\s*\([^;]*$", "function", 2)
                },
            ]
        }),
        "python" => PY.get_or_init(|| vec![p(r"^\s*(?:async\s+)?(def|class)\s+([A-Za-z_]\w*)", "", 2)]),
        "ruby" => RUBY.get_or_init(|| vec![p(r"^\s*(def|class|module)\s+(?:self\.)?([\w:]+[?!=]?)", "", 2)]),
        "lua" => LUA.get_or_init(|| vec![p(r"^\s*(?:local\s+)?function\s+([\w.:]+)", "function", 1)]),
        "shellscript" => SH.get_or_init(|| vec![p(r"^\s*(?:function\s+)?([A-Za-z_][\w-]*)\s*\(\s*\)", "function", 1), p(r"^\s*function\s+([A-Za-z_][\w-]*)", "function", 1)]),
        "zig" => ZIG.get_or_init(|| vec![p(r"^\s*(?:pub\s+)?(?:export\s+)?(?:inline\s+)?fn\s+([A-Za-z_]\w*)", "function", 1), p(r"^\s*(?:pub\s+)?const\s+([A-Za-z_]\w*)\s*=\s*(?:extern\s+|packed\s+)?(?:struct|enum|union)", "struct", 1)]),
        _ => &[],
    }
}

const KEYWORDS: &[&str] = &[
    "if", "for", "while", "switch", "catch", "return", "else", "do", "case", "sizeof", "new", "throw", "await", "yield", "delete", "typeof", "function", "using", "lock", "foreach", "elif", "try", "with",
];

fn kind_word(word: &str) -> &'static str {
    match word {
        "struct" | "union" | "record" => "struct",
        "enum" | "enum class" => "enum",
        "trait" | "protocol" => "trait",
        "type" => "type",
        "mod" | "module" | "namespace" => "module",
        "interface" => "interface",
        "class" | "object" => "class",
        "extension" => "impl",
        "def" => "function",
        _ if word.starts_with("enum") => "enum",
        _ => "function",
    }
}

fn container_kind(kind: &str) -> bool {
    matches!(kind, "impl" | "trait" | "class" | "struct" | "interface" | "module" | "enum")
}

/// The type an `impl` line is for: `impl<T> fmt::Display for Foo<T>` → `Foo`.
fn impl_target(text: &str) -> String {
    let target = text.rsplit_once(" for ").map(|(_, t)| t).unwrap_or(text);
    let target = target.trim().trim_start_matches('&').trim_start_matches("dyn ").trim();
    let base = target.split('<').next().unwrap_or(target).trim();
    base.rsplit("::").next().unwrap_or(base).trim().to_string()
}

fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// The heuristic outline of `text` in `lang`.
pub fn heuristic(lang: &str, text: &str) -> Option<Vec<Symbol>> {
    let pats = patterns(lang);
    if pats.is_empty() {
        return None;
    }
    let masked = mask(lang, text);
    let lines: Vec<&str> = masked.lines().collect();
    let raw: Vec<&str> = text.lines().collect();
    let mut symbols: Vec<Symbol> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        for pat in pats {
            let Some(caps) = pat.re.captures(line) else { continue };
            let Some(name_match) = caps.get(pat.name) else { continue };
            let mut name = name_match.as_str().to_string();
            let kind = if pat.kind.is_empty() { kind_word(caps.get(1).map(|m| m.as_str()).unwrap_or("")) } else { pat.kind };
            if KEYWORDS.contains(&name.as_str()) {
                continue;
            }
            if kind == "impl" {
                name = impl_target(&name);
                if name.is_empty() {
                    continue;
                }
            }
            let column = line[..name_match.start()].chars().count();
            let container = pat.container.and_then(|g| caps.get(g)).map(|m| m.as_str().to_string());
            let end = match lang {
                "python" => python_end(&lines, index),
                "ruby" | "lua" => keyword_end(&lines, index),
                _ => match brace_end(lang, &lines, index, name_match.end()) {
                    Some(end) => end,
                    None if pat.needs_body => continue,
                    None => index,
                },
            };
            if pat.needs_body && end == index && !line.contains('{') {
                continue;
            }
            symbols.push(Symbol {
                name,
                kind,
                container,
                start: leading_start(&lines, &raw, index, lang),
                line: index,
                column,
                end,
                signature: raw.get(index).map(|l| l.trim().to_string()).unwrap_or_default(),
            });
            break;
        }
    }
    // Members only count inside class-like containers; a call inside a
    // function body that looked like a method is dropped.
    let snapshot = symbols.clone();
    symbols.retain(|s| {
        let member_kind = s.kind == "method" && pats.iter().any(|p| p.member);
        let parent = snapshot.iter().filter(|o| o != &s && o.start <= s.line && s.end <= o.end && (o.line, o.end) != (s.line, s.end)).min_by_key(|o| o.end - o.start);
        match parent {
            Some(parent) if !container_kind(parent.kind) => false,
            None if member_kind => false,
            _ => true,
        }
    });
    let snapshot = symbols.clone();
    for symbol in &mut symbols {
        if symbol.container.is_some() {
            continue;
        }
        let parent = snapshot
            .iter()
            .filter(|o| o.line != symbol.line && o.start <= symbol.line && symbol.end <= o.end)
            .min_by_key(|o| o.end - o.start);
        if let Some(parent) = parent {
            symbol.container = Some(parent.name.clone());
            if symbol.kind == "function" && container_kind(parent.kind) && parent.kind != "module" {
                symbol.kind = "method";
            }
        }
    }
    Some(symbols)
}

/// Extend a definition upward over its doc comments, attributes and
/// decorators (contiguous, no blank line between).
fn leading_start(masked: &[&str], raw: &[&str], index: usize, lang: &str) -> usize {
    let mut start = index;
    while start > 0 {
        let above = raw[start - 1].trim();
        let masked_above = masked[start - 1].trim();
        let comment = masked_above.is_empty() && !above.is_empty();
        let attribute = match lang {
            "rust" => above.starts_with("#[") || above.starts_with("#!["),
            "python" => above.starts_with('@'),
            "c" | "cpp" => above.starts_with("template"),
            _ => above.starts_with('@') || above.starts_with('['),
        };
        // A closing `)]` of a multi-line attribute.
        let attribute_tail = lang == "rust" && (above.ends_with(")]") || above == "]") && !above.contains('{');
        if comment || attribute || attribute_tail {
            start -= 1;
        } else {
            break;
        }
    }
    start
}

/// Where a brace-bodied definition starting on `index` (name ending at
/// byte `from`) ends: the line of its matching `}`, or of the `;` that ends
/// a body-less item. `None` when neither appears where it should.
fn brace_end(lang: &str, lines: &[&str], index: usize, from: usize) -> Option<usize> {
    let optional_semicolons = matches!(lang, "go" | "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "kotlin" | "swift" | "scala" | "shellscript" | "dart");
    let mut paren = 0i32;
    let mut line_no = index;
    let mut col = from;
    let limit = (index + 40).min(lines.len());
    // Find the body's `{` (or the item's `;`).
    let open = loop {
        if line_no >= limit {
            return None;
        }
        let line = lines[line_no];
        let bytes = line.as_bytes();
        let mut found = None;
        while col < bytes.len() {
            match bytes[col] {
                b'(' | b'[' => paren += 1,
                b')' | b']' => paren -= 1,
                b'{' if paren <= 0 => {
                    found = Some(col);
                    break;
                }
                b';' if paren <= 0 => return Some(line_no),
                _ => {}
            }
            col += 1;
        }
        if let Some(col) = found {
            break (line_no, col);
        }
        if optional_semicolons && paren <= 0 {
            let tail = line.trim_end();
            let continues = tail.ends_with([',', '(', '=', '>', ':', '|', '&', '+', '-', '\\']) || tail.is_empty() && line_no == index;
            if !continues && line_no > index {
                return None;
            }
            if !continues && line_no == index && !lines.get(index + 1).is_some_and(|next| next.trim_start().starts_with('{')) {
                return None;
            }
        }
        line_no += 1;
        col = 0;
    };
    // Match braces from it.
    let mut depth = 0i32;
    let (mut line_no, mut col) = open;
    while line_no < lines.len() {
        let bytes = lines[line_no].as_bytes();
        while col < bytes.len() {
            match bytes[col] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(line_no);
                    }
                }
                _ => {}
            }
            col += 1;
        }
        line_no += 1;
        col = 0;
    }
    Some(lines.len().saturating_sub(1))
}

/// Python: the last line indented deeper than the `def`/`class`, after a
/// signature that may span several lines.
fn python_end(lines: &[&str], index: usize) -> usize {
    let indent = indent_of(lines[index]);
    // The signature ends where its brackets close.
    let mut depth = 0i32;
    let mut sig_end = index;
    for (offset, line) in lines[index..].iter().enumerate() {
        for c in line.chars() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        sig_end = index + offset;
        if depth <= 0 {
            break;
        }
    }
    let mut end = sig_end;
    for (offset, line) in lines[sig_end + 1..].iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if indent_of(line) <= indent {
            break;
        }
        end = sig_end + 1 + offset;
    }
    end
}

/// Ruby/Lua: the `end` at the definition's own indentation.
fn keyword_end(lines: &[&str], index: usize) -> usize {
    let indent = indent_of(lines[index]);
    if lines[index].trim_end().ends_with(" end") || lines[index].trim_end().ends_with(";end") {
        return index;
    }
    for (offset, line) in lines[index + 1..].iter().enumerate() {
        let trimmed = line.trim();
        if indent_of(line) == indent && (trimmed == "end" || trimmed.starts_with("end ") || trimmed.starts_with("end)") || trimmed.starts_with("end,")) {
            return index + 1 + offset;
        }
        if !trimmed.is_empty() && indent_of(line) < indent {
            return index + offset;
        }
    }
    lines.len().saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (name, kind, container, start, line, end) per symbol.
    type Row = (String, &'static str, Option<String>, usize, usize, usize);

    fn names(lang: &str, text: &str) -> Vec<Row> {
        heuristic(lang, text).unwrap().into_iter().map(|s| (s.name, s.kind, s.container, s.start, s.line, s.end)).collect()
    }

    #[test]
    fn masking_blanks_comments_and_strings_but_keeps_columns() {
        let text = "let s = \"{ not a brace }\"; // }\nlet c = '{'; let l: &'a str = r#\"}\"#;\n/* { */ x";
        let masked = mask("rust", text);
        assert_eq!(masked.len(), text.len());
        assert!(!masked.contains('}'), "{masked}");
        assert!(masked.contains("&'a str"), "{masked}");
        let py = mask("python", "x = '''\n{\n'''  # {\ny = \"}\"");
        assert!(!py.contains('{') && !py.contains('}'), "{py}");
    }

    #[test]
    fn rust_items_with_docs_attributes_and_impl_containers() {
        let text = "use std::fmt;\n\n/// A thing.\n#[derive(Debug)]\npub struct Thing {\n    a: u8,\n}\n\nimpl fmt::Display for Thing {\n    /// Show it.\n    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {\n        write!(f, \"{{\")\n    }\n}\n\npub(crate) async fn run() {}\n\nmod tests {\n    #[test]\n    fn works() {\n        let s = \"}\";\n    }\n}\n";
        let got = names("rust", text);
        assert_eq!(got[0], ("Thing".into(), "struct", None, 2, 4, 6));
        assert_eq!(got[1], ("Thing".into(), "impl", None, 8, 8, 13));
        assert_eq!(got[2], ("fmt".into(), "method", Some("Thing".into()), 9, 10, 12));
        assert_eq!(got[3], ("run".into(), "function", None, 15, 15, 15));
        assert_eq!(got[4].0, "tests");
        assert_eq!(got[5], ("works".into(), "function", Some("tests".into()), 18, 19, 21));
        let symbols = heuristic("rust", text).unwrap();
        assert_eq!(find(&symbols, "Thing::fmt").len(), 1);
        assert_eq!(find(&symbols, "works").len(), 1);
        assert_eq!(enclosing(&symbols, 11).unwrap().name, "fmt");
    }

    #[test]
    fn python_defs_end_by_indentation_and_include_decorators() {
        let text = "import x\n\n@decorator\ndef top(a,\n        b):\n    if a:\n        return b\n\n    return a\n\nclass Box:\n    def put(self):\n        pass\n\n    async def get(self):\n        '''\n        def not_a_def():\n        '''\n        return 1\nZ = 3\n";
        let got = names("python", text);
        assert_eq!(got[0], ("top".into(), "function", None, 2, 3, 8));
        assert_eq!(got[1], ("Box".into(), "class", None, 10, 10, 18));
        assert_eq!(got[2], ("put".into(), "method", Some("Box".into()), 11, 11, 12));
        assert_eq!(got[3], ("get".into(), "method", Some("Box".into()), 14, 14, 18));
        assert_eq!(got.len(), 4);
    }

    #[test]
    fn go_js_java_and_c_definitions() {
        let go = "package p\n\ntype S struct {\n\tA int\n}\n\nfunc (s *S) Get() int {\n\treturn s.A\n}\n\nfunc Free(x int) {\n\tif x > 0 {\n\t}\n}\n";
        let got = names("go", go);
        assert_eq!(got[0].0, "S");
        assert_eq!(got[1], ("Get".into(), "function", Some("S".into()), 6, 6, 8));
        assert_eq!(got[2], ("Free".into(), "function", None, 10, 10, 13));

        let ts = "export class Store {\n  private items: string[] = [];\n  add(item: string): void {\n    if (item) {\n      this.items.push(item);\n    }\n  }\n}\n\nexport const sum = (a: number, b: number) => {\n  return a + b;\n};\n\nfunction helper() {\n  foo(1);\n}\n";
        let got = names("typescript", ts);
        assert_eq!(got[0], ("Store".into(), "class", None, 0, 0, 7));
        assert_eq!(got[1], ("add".into(), "method", Some("Store".into()), 2, 2, 6));
        assert_eq!(got[2].0, "sum");
        assert_eq!(got[3], ("helper".into(), "function", None, 13, 13, 15));
        assert_eq!(got.len(), 4, "{got:?}");

        let java = "public class App {\n    @Override\n    public String toString() {\n        return \"x\";\n    }\n    private static int count(List<String> xs) {\n        for (String x : xs) { }\n        return 0;\n    }\n}\n";
        let got = names("java", java);
        assert_eq!(got[0].0, "App");
        assert_eq!(got[1], ("toString".into(), "method", Some("App".into()), 1, 2, 4));
        assert_eq!(got[2].0, "count");

        let c = "#include <x.h>\nint add(int a, int b);\n\nint add(int a, int b)\n{\n    return a + b;\n}\n\nstruct point {\n    int x;\n};\n";
        let got = names("c", c);
        assert_eq!(got[0], ("add".into(), "function", None, 3, 3, 6));
        assert_eq!(got[1].0, "point");
        assert_eq!(got.len(), 2, "{got:?}");
    }

    #[test]
    fn languages_only_the_code_map_knows_get_its_definitions_with_ranges() {
        let text = "defmodule Shop do\n  def total(items) do\n    Enum.sum(items)\n  end\n\n  defp tax(x), do: x\nend\n";
        let out = outline(Path::new("lib/shop.ex"), text).unwrap();
        assert_eq!(out.engine, "code map tags");
        let total = out.symbols.iter().find(|s| s.name == "total").unwrap();
        assert_eq!((total.kind, total.start, total.end, total.column), ("function", 1, 3, 6));
        assert_eq!(out.symbols.iter().find(|s| s.name == "Shop").unwrap().kind, "module");
        // The heuristic still answers for the languages it knows.
        assert_eq!(outline(Path::new("a.rs"), "fn a() {}\n").unwrap().engine, "heuristic outline");
        assert!(outline(Path::new("notes.md"), "# Title\n").is_none());
    }
}
