//! Package questions go to the registries' own keyless APIs (crates.io,
//! PyPI JSON, the npm registry, the Go module proxy) instead of general web
//! search, and documentation sites are probed for `llms.txt`.

use super::chunks::bm25;
use super::host_of;
use regex::Regex;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ecosystem {
    Crates,
    PyPI,
    Npm,
    Go,
}

impl Ecosystem {
    pub fn label(self) -> &'static str {
        match self {
            Ecosystem::Crates => "crates.io",
            Ecosystem::PyPI => "PyPI",
            Ecosystem::Npm => "npm",
            Ecosystem::Go => "Go modules",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackageQuery {
    pub eco: Ecosystem,
    pub name: String,
}

/// A dependency locked in the project.
#[derive(Debug, Clone, PartialEq)]
pub struct LockedDep {
    pub eco: Ecosystem,
    pub name: String,
    pub version: String,
}

const NOT_NAMES: &[&str] = &[
    "the", "a", "an", "install", "add", "package", "packages", "crate", "crates", "module", "latest", "version",
    "versions", "for", "how", "to", "in", "of", "with", "and", "or", "is", "new", "best", "rust", "python", "node",
    "go", "golang", "js", "javascript", "typescript", "library", "lib", "i", "-g", "-d", "--save", "--save-dev",
    "changelog", "release", "releases", "docs", "documentation", "api", "example", "examples", "tutorial", "update",
    "upgrade", "error", "feature", "features", "manager", "registry", "index", "download", "that", "this", "my",
];

fn valid_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.len() >= 2 && lower.len() <= 214 && !NOT_NAMES.contains(&lower.as_str()) && !lower.starts_with('-')
}

/// A package the query explicitly asks about, from its wording.
pub fn detect_explicit(query: &str) -> Option<PackageQuery> {
    let patterns: &[(Ecosystem, &str)] = &[
        (Ecosystem::Crates, r"(?i)\bcargo\s+add\s+([A-Za-z0-9_-]+)"),
        (Ecosystem::Crates, r"(?i)\b(?:docs\.rs|crates\.io/crates|lib\.rs/crates)/([A-Za-z0-9_-]+)"),
        (Ecosystem::Crates, r"(?i)\b(?:rust\s+)?crate\s+([A-Za-z0-9_-]+)"),
        (Ecosystem::Crates, r"(?i)\b([A-Za-z0-9_-]+)\s+(?:rust\s+)?crate\b"),
        (Ecosystem::PyPI, r"(?i)\b(?:pip3?|uv\s+pip|poetry|uv)\s+(?:install|add)\s+(?:-U\s+)?([A-Za-z0-9_.-]+)"),
        (Ecosystem::PyPI, r"(?i)\bpypi\.org/(?:project|pypi)/([A-Za-z0-9_.-]+)"),
        (Ecosystem::PyPI, r"(?i)\b(?:pypi|python)\s+(?:package|library|module)\s+([A-Za-z0-9_.-]+)"),
        (Ecosystem::PyPI, r"(?i)\b([A-Za-z0-9_.-]+)\s+(?:on\s+pypi|pypi\s+package|python\s+package)\b"),
        (Ecosystem::Npm, r"(?i)\b(?:npm|pnpm|yarn|bun)\s+(?:install|i|add)\s+(?:-[DgS]\s+|--save(?:-dev)?\s+)?(@?[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)?)"),
        (Ecosystem::Npm, r"(?i)\bnpmjs\.com/package/(@?[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)?)"),
        (Ecosystem::Npm, r"(?i)\bnpm\s+(?:package|module)\s+(@?[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)?)"),
        (Ecosystem::Npm, r"(?i)\b(@?[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)?)\s+npm\s+(?:package|module)\b"),
        (Ecosystem::Go, r"(?i)\bgo\s+(?:get|install)\s+([A-Za-z0-9_.-]+\.[A-Za-z]+/[A-Za-z0-9_./-]+?)(?:@\S+)?(?:\s|$)"),
        (Ecosystem::Go, r"(?i)\bpkg\.go\.dev/([A-Za-z0-9_.-]+\.[A-Za-z]+/[A-Za-z0-9_./-]+)"),
        (Ecosystem::Go, r"(?i)\bgo\s+module\s+([A-Za-z0-9_.-]+\.[A-Za-z]+/[A-Za-z0-9_./-]+)"),
    ];
    for (eco, pattern) in patterns {
        let Ok(re) = Regex::new(pattern) else { continue };
        for caps in re.captures_iter(query) {
            let name = caps[1].trim_end_matches(['.', ',', '/']).to_string();
            if valid_name(&name) {
                let name = if *eco == Ecosystem::Go { name } else { name.to_ascii_lowercase() };
                return Some(PackageQuery { eco: *eco, name });
            }
        }
    }
    None
}

/// Words that make a query about a package rather than a concept.
fn asks_about_package(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    ["version", "latest", "release", "changelog", "docs", "documentation", "api", "upgrade", "migrat", "breaking", "feature", "deprecat", "crate", "package"]
        .iter()
        .any(|w| lower.contains(w))
}

/// Route a query: an explicit package, or a dependency this project locks
/// that the query names together with a package-ish word.
pub fn detect(query: &str, deps: &[LockedDep]) -> Option<PackageQuery> {
    if let Some(found) = detect_explicit(query) {
        return Some(found);
    }
    if !asks_about_package(query) {
        return None;
    }
    let words: Vec<String> = query
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@')))
        .map(|w| w.to_ascii_lowercase())
        .collect();
    deps.iter()
        .filter(|d| d.name.len() >= 4 && valid_name(&d.name))
        .find(|d| words.iter().any(|w| *w == d.name.to_ascii_lowercase()))
        .map(|d| PackageQuery { eco: d.eco, name: d.name.clone() })
}

/// Dependencies locked in the project (Cargo.lock, poetry.lock / uv.lock,
/// package-lock.json, go.mod, requirements.txt), best effort.
pub fn locked_deps(cwd: &Path) -> Vec<LockedDep> {
    let mut out = Vec::new();
    let read = |name: &str| std::fs::read_to_string(cwd.join(name)).ok();
    let toml_packages = |text: &str, eco: Ecosystem, out: &mut Vec<LockedDep>| {
        let mut name: Option<String> = None;
        for line in text.lines() {
            let line = line.trim();
            if line == "[[package]]" {
                name = None;
            } else if let Some(v) = line.strip_prefix("name = ") {
                name = Some(v.trim_matches('"').to_string());
            } else if let Some(v) = line.strip_prefix("version = ") {
                if let Some(n) = name.take() {
                    out.push(LockedDep { eco, name: n, version: v.trim_matches('"').to_string() });
                }
            }
        }
    };
    if let Some(text) = read("Cargo.lock") {
        toml_packages(&text, Ecosystem::Crates, &mut out);
    }
    for lock in ["poetry.lock", "uv.lock"] {
        if let Some(text) = read(lock) {
            toml_packages(&text, Ecosystem::PyPI, &mut out);
        }
    }
    if let Some(text) = read("package-lock.json") {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(pkgs) = v.get("packages").and_then(|p| p.as_object()) {
                for (path, info) in pkgs {
                    if let (Some(name), Some(ver)) = (path.rsplit("node_modules/").next().filter(|_| path.contains("node_modules/")), info.get("version").and_then(|v| v.as_str())) {
                        out.push(LockedDep { eco: Ecosystem::Npm, name: name.to_string(), version: ver.to_string() });
                    }
                }
            }
        }
    }
    if let Some(text) = read("go.mod") {
        let re = Regex::new(r"(?m)^\s*(?:require\s+)?([A-Za-z0-9_.-]+\.[A-Za-z]+/[^\s]+)\s+(v[0-9][^\s]*)").unwrap();
        for c in re.captures_iter(&text) {
            out.push(LockedDep { eco: Ecosystem::Go, name: c[1].to_string(), version: c[2].to_string() });
        }
    }
    if let Some(text) = read("requirements.txt") {
        let re = Regex::new(r"(?m)^\s*([A-Za-z0-9_.-]+)\s*==\s*([^\s;#]+)").unwrap();
        for c in re.captures_iter(&text) {
            out.push(LockedDep { eco: Ecosystem::PyPI, name: c[1].to_ascii_lowercase(), version: c[2].to_string() });
        }
    }
    out
}

/// `name@version` for each locked dependency the query names: the
/// dependency versions a cached search depends on.
pub fn dep_versions_for(query: &str, deps: &[LockedDep]) -> Vec<String> {
    let words: Vec<String> = query
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@')))
        .map(|w| w.to_ascii_lowercase())
        .collect();
    let mut out: Vec<String> = deps
        .iter()
        .filter(|d| d.name.len() >= 3 && words.iter().any(|w| *w == d.name.to_ascii_lowercase()))
        .map(|d| format!("{}@{}", d.name, d.version))
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn registry_url(q: &PackageQuery) -> String {
    match q.eco {
        Ecosystem::Crates => format!("https://crates.io/api/v1/crates/{}", q.name),
        Ecosystem::PyPI => format!("https://pypi.org/pypi/{}/json", q.name),
        Ecosystem::Npm => format!("https://registry.npmjs.org/{}/latest", q.name),
        Ecosystem::Go => format!("https://proxy.golang.org/{}/@latest", go_escape(&q.name)),
    }
}

/// The Go proxy's case encoding: uppercase letters become `!` + lowercase.
fn go_escape(path: &str) -> String {
    path.chars()
        .flat_map(|c| if c.is_ascii_uppercase() { vec!['!', c.to_ascii_lowercase()] } else { vec![c] })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackageInfo {
    pub eco: Ecosystem,
    pub name: String,
    pub latest: String,
    pub description: String,
    pub docs: Option<String>,
    pub repo: Option<String>,
    pub homepage: Option<String>,
    pub updated: Option<String>,
}

fn s(v: &Value, path: &[&str]) -> Option<String> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    cur.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn clean_repo(url: String) -> String {
    url.trim_start_matches("git+").trim_end_matches(".git").replace("git://", "https://").replace("ssh://git@", "https://")
}

/// Parse a registry's JSON answer.
pub fn parse_registry(q: &PackageQuery, body: &str) -> Option<PackageInfo> {
    let v: Value = serde_json::from_str(body).ok()?;
    let short = |t: Option<String>| t.map(|t| super::shorten(&t, 300)).unwrap_or_default();
    Some(match q.eco {
        Ecosystem::Crates => {
            let c = v.get("crate")?;
            let name = s(c, &["name"])?;
            let latest = s(c, &["max_stable_version"]).or_else(|| s(c, &["newest_version"])).or_else(|| s(c, &["max_version"]))?;
            PackageInfo {
                eco: q.eco,
                docs: s(c, &["documentation"]).or_else(|| Some(format!("https://docs.rs/{name}/{latest}/"))),
                repo: s(c, &["repository"]),
                homepage: s(c, &["homepage"]),
                updated: s(c, &["updated_at"]).map(|d| d.chars().take(10).collect()),
                description: short(s(c, &["description"])),
                name,
                latest,
            }
        }
        Ecosystem::PyPI => {
            let info = v.get("info")?;
            let urls = info.get("project_urls").cloned().unwrap_or(Value::Null);
            let pick = |keys: &[&str]| keys.iter().find_map(|k| s(&urls, &[*k]));
            let latest = s(info, &["version"])?;
            let updated = v
                .get("releases")
                .and_then(|r| r.get(&latest))
                .and_then(|files| files.as_array())
                .and_then(|files| files.first())
                .and_then(|f| s(f, &["upload_time"]))
                .map(|d| d.chars().take(10).collect());
            PackageInfo {
                eco: q.eco,
                name: s(info, &["name"])?,
                latest,
                description: short(s(info, &["summary"])),
                docs: s(info, &["docs_url"]).or_else(|| pick(&["Documentation", "documentation", "Docs", "docs"])),
                repo: pick(&["Source", "Source Code", "source", "Repository", "repository", "GitHub", "Code"]),
                homepage: s(info, &["home_page"]).or_else(|| pick(&["Homepage", "homepage", "Home"])),
                updated,
            }
        }
        Ecosystem::Npm => PackageInfo {
            eco: q.eco,
            name: s(&v, &["name"])?,
            latest: s(&v, &["version"])?,
            description: short(s(&v, &["description"])),
            docs: None,
            repo: s(&v, &["repository", "url"]).or_else(|| s(&v, &["repository"])).map(clean_repo),
            homepage: s(&v, &["homepage"]),
            updated: None,
        },
        Ecosystem::Go => PackageInfo {
            eco: q.eco,
            name: q.name.clone(),
            latest: s(&v, &["Version"])?,
            description: String::new(),
            docs: Some(format!("https://pkg.go.dev/{}", q.name)),
            repo: s(&v, &["Origin", "URL"]),
            homepage: None,
            updated: s(&v, &["Time"]).map(|d| d.chars().take(10).collect()),
        },
    })
}

/// The block WebSearch shows above the web results.
pub fn format_package(info: &PackageInfo, locked: Option<&str>) -> String {
    let mut head = format!("Package ({}): {} {}", info.eco.label(), info.name, info.latest);
    if let Some(updated) = &info.updated {
        head.push_str(&format!(" · released {updated}"));
    }
    if let Some(locked) = locked {
        if locked.trim_start_matches('v') == info.latest.trim_start_matches('v') {
            head.push_str(" · this project locks the same version");
        } else {
            head.push_str(&format!(" · this project locks {locked}"));
        }
    }
    let mut out = vec![head];
    if !info.description.is_empty() {
        out.push(format!("  {}", info.description));
    }
    let mut docs = info.docs.clone();
    if info.eco == Ecosystem::Crates {
        if let Some(locked) = locked {
            docs = Some(format!("https://docs.rs/{}/{}/ (locked version)", info.name, locked));
        }
    }
    if let Some(d) = docs {
        out.push(format!("  docs: {d}"));
    }
    if let Some(r) = &info.repo {
        out.push(format!("  repo: {r}"));
    }
    if let Some(h) = info.homepage.as_ref().filter(|h| Some(*h) != info.repo.as_ref()) {
        out.push(format!("  home: {h}"));
    }
    out.join("\n")
}

/// A crates.io page URL is a JavaScript app; its API holds the facts.
pub fn crates_page_name(url: &str) -> Option<String> {
    let re = Regex::new(r"^https?://(?:www\.)?crates\.io/crates/([A-Za-z0-9_-]+)/?(?:$|[?#])").unwrap();
    re.captures(url).map(|c| c[1].to_ascii_lowercase())
}

// ── llms.txt ────────────────────────────────────────────────────────────

/// The `llms.txt` URLs to probe, in order, for a page that looks like
/// documentation (docs./developer. hosts, /docs paths, readthedocs): the
/// site root, then the first path segment (sites hosting several projects'
/// docs, like `docs.example.com/<project>/llms.txt`).
pub fn llms_txt_candidates(url: &str) -> Vec<String> {
    let Some(root) = llms_txt_candidate(url) else {
        return Vec::new();
    };
    let mut out = vec![root.clone()];
    if let Ok(parsed) = reqwest::Url::parse(url) {
        let segs: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 2 && !segs[0].contains('.') {
            out.push(root.replace("/llms.txt", &format!("/{}/llms.txt", segs[0])));
        }
    }
    out
}

fn llms_txt_candidate(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let path = parsed.path().to_ascii_lowercase();
    if path.ends_with("/llms.txt") || path.ends_with("/llms-full.txt") {
        return None;
    }
    let first = host.split('.').next().unwrap_or("");
    let docs_host = matches!(first, "docs" | "doc" | "developer" | "developers" | "devdocs" | "reference" | "api")
        || host.ends_with("readthedocs.io")
        || host.ends_with("readthedocs.org")
        || host.ends_with(".gitbook.io");
    let docs_path = ["/docs", "/doc/", "/documentation", "/reference", "/guide", "/manual", "/api/"]
        .iter()
        .any(|p| path.starts_with(p));
    if !(docs_host || docs_path) || host_of(url) == "github.com" {
        return None;
    }
    Some(format!("{}://{}/llms.txt", parsed.scheme(), parsed.host_str()?))
}

/// Links listed in an llms.txt: `- [Title](url): description`.
pub fn parse_llms_txt(text: &str) -> Vec<(String, String, String)> {
    let re = Regex::new(r"(?m)^\s*[-*]\s*\[([^\]]+)\]\(([^)\s]+)\)\s*:?\s*(.*)$").unwrap();
    re.captures_iter(text).map(|c| (c[1].trim().to_string(), c[2].trim().to_string(), c[3].trim().to_string())).collect()
}

/// Whether a fetched body really is an llms.txt (not an HTML 200 page).
pub fn looks_like_llms_txt(content_type: &str, body: &str) -> bool {
    let head = body.trim_start();
    !content_type.contains("html") && !head.starts_with('<') && (head.starts_with('#') || !parse_llms_txt(body).is_empty())
}

/// The llms.txt note for a fetched docs page: the index URL and the links
/// that best match the question.
pub fn llms_note(llms_url: &str, body: &str, query: &str) -> String {
    let links = parse_llms_txt(body);
    let mut out = format!("This site publishes an index for LLMs: {llms_url} ({} links).", links.len());
    if !query.trim().is_empty() && !links.is_empty() {
        let docs: Vec<String> = links.iter().map(|(t, u, d)| format!("{t} {t} {d} {u}")).collect();
        let scores = bm25(&docs, query);
        let mut order: Vec<usize> = (0..links.len()).filter(|&i| scores[i] > 0.0).collect();
        order.sort_by(|&a, &b| scores[b].partial_cmp(&scores[a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
        let best: Vec<String> = order.iter().take(5).map(|&i| format!("  - {}: {}", links[i].0, links[i].1)).collect();
        if !best.is_empty() {
            out.push_str(" Best matches for your prompt:\n");
            out.push_str(&best.join("\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_explicit_package_questions() {
        let d = |q: &str| detect_explicit(q).map(|p| (p.eco, p.name));
        assert_eq!(d("latest version of the serde crate"), Some((Ecosystem::Crates, "serde".into())));
        assert_eq!(d("cargo add reqwest features"), Some((Ecosystem::Crates, "reqwest".into())));
        assert_eq!(d("crate tokio-util codec"), Some((Ecosystem::Crates, "tokio-util".into())));
        assert_eq!(d("pip install Requests timeout"), Some((Ecosystem::PyPI, "requests".into())));
        assert_eq!(d("httpx python package changelog"), Some((Ecosystem::PyPI, "httpx".into())));
        assert_eq!(d("npm install -D @types/node"), Some((Ecosystem::Npm, "@types/node".into())));
        assert_eq!(d("express npm package release"), Some((Ecosystem::Npm, "express".into())));
        assert_eq!(d("go get github.com/spf13/cobra@latest"), Some((Ecosystem::Go, "github.com/spf13/cobra".into())));
        assert_eq!(d("how does async work in rust"), None);
        assert_eq!(d("install the crate"), None);
    }

    #[test]
    fn routes_locked_dependencies() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"tokio\"\nversion = \"1.43.0\"\nsource = \"registry\"\n\n[[package]]\nname = \"log\"\nversion = \"0.4.35\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("go.mod"), "module x\n\nrequire (\n\tgithub.com/spf13/cobra v1.8.0\n)\n").unwrap();
        std::fs::write(dir.path().join("requirements.txt"), "Flask==3.0.1\nrequests>=2\n").unwrap();
        std::fs::write(
            dir.path().join("package-lock.json"),
            r#"{"packages":{"":{"name":"app"},"node_modules/express":{"version":"4.19.2"},"node_modules/@types/node":{"version":"20.1.0"}}}"#,
        )
        .unwrap();
        let deps = locked_deps(dir.path());
        assert!(deps.contains(&LockedDep { eco: Ecosystem::Crates, name: "tokio".into(), version: "1.43.0".into() }));
        assert!(deps.contains(&LockedDep { eco: Ecosystem::Go, name: "github.com/spf13/cobra".into(), version: "v1.8.0".into() }));
        assert!(deps.contains(&LockedDep { eco: Ecosystem::PyPI, name: "flask".into(), version: "3.0.1".into() }));
        assert!(deps.contains(&LockedDep { eco: Ecosystem::Npm, name: "@types/node".into(), version: "20.1.0".into() }));
        assert_eq!(detect("tokio select docs", &deps), Some(PackageQuery { eco: Ecosystem::Crates, name: "tokio".into() }));
        assert_eq!(detect("tokio select example", &deps), None, "no package-ish word");
        assert_eq!(detect("log docs", &deps), None, "too-short names stay out");
        assert_eq!(dep_versions_for("Tokio select macro", &deps), vec!["tokio@1.43.0".to_string()]);
        assert!(dep_versions_for("python asyncio", &deps).is_empty());
    }

    #[test]
    fn parses_registry_answers() {
        let crates = r#"{"crate":{"name":"tokio","updated_at":"2026-12-20T19:49:08.560082Z","max_version":"1.55.0","newest_version":"1.55.0","max_stable_version":"1.55.0","description":"An event-driven, non-blocking I/O platform for writing asynchronous I/O\nbacked applications.\n","homepage":"https://tokio.rs","documentation":null,"repository":"https://github.com/tokio-rs/tokio"},"versions":[]}"#;
        let q = PackageQuery { eco: Ecosystem::Crates, name: "tokio".into() };
        let info = parse_registry(&q, crates).unwrap();
        assert_eq!(info.latest, "1.55.0");
        assert_eq!(info.docs.as_deref(), Some("https://docs.rs/tokio/1.55.0/"));
        let block = format_package(&info, Some("1.43.0"));
        assert!(block.starts_with("Package (crates.io): tokio 1.55.0 · released 2026-12-20 · this project locks 1.43.0"), "{block}");
        assert!(block.contains("docs: https://docs.rs/tokio/1.43.0/ (locked version)"));
        assert!(block.contains("repo: https://github.com/tokio-rs/tokio") && block.contains("home: https://tokio.rs"));
        assert_eq!(registry_url(&q), "https://crates.io/api/v1/crates/tokio");

        let pypi = r#"{"info":{"name":"requests","version":"2.34.2","summary":"Python HTTP for Humans.","docs_url":null,"home_page":"","project_urls":{"Documentation":"https://requests.readthedocs.io","Source":"https://github.com/psf/requests"}},"releases":{"2.34.2":[{"upload_time":"2026-11-01T10:00:00"}]}}"#;
        let q = PackageQuery { eco: Ecosystem::PyPI, name: "requests".into() };
        let info = parse_registry(&q, pypi).unwrap();
        assert_eq!(
            (info.latest.as_str(), info.docs.as_deref(), info.repo.as_deref(), info.updated.as_deref()),
            ("2.34.2", Some("https://requests.readthedocs.io"), Some("https://github.com/psf/requests"), Some("2026-11-01"))
        );

        let npm = r#"{"name":"express","version":"5.3.0","description":"Fast, unopinionated, minimalist web framework","homepage":"https://expressjs.com/","repository":{"url":"git+https://github.com/expressjs/express.git","type":"git"}}"#;
        let q = PackageQuery { eco: Ecosystem::Npm, name: "express".into() };
        let info = parse_registry(&q, npm).unwrap();
        assert_eq!(info.repo.as_deref(), Some("https://github.com/expressjs/express"));
        assert_eq!(registry_url(&PackageQuery { eco: Ecosystem::Npm, name: "@types/node".into() }), "https://registry.npmjs.org/@types/node/latest");

        let go = r#"{"Version":"v1.10.2","Time":"2025-12-03T23:51:15Z","Origin":{"VCS":"git","URL":"https://github.com/spf13/cobra"}}"#;
        let q = PackageQuery { eco: Ecosystem::Go, name: "github.com/spf13/cobra".into() };
        let info = parse_registry(&q, go).unwrap();
        assert_eq!((info.latest.as_str(), info.docs.as_deref()), ("v1.10.2", Some("https://pkg.go.dev/github.com/spf13/cobra")));
        assert!(format_package(&info, Some("v1.10.2")).contains("locks the same version"));
        assert_eq!(registry_url(&PackageQuery { eco: Ecosystem::Go, name: "github.com/BurntSushi/toml".into() }), "https://proxy.golang.org/github.com/!burnt!sushi/toml/@latest");
        assert!(parse_registry(&q, "not json").is_none());
        assert_eq!(crates_page_name("https://crates.io/crates/Serde"), Some("serde".into()));
        assert_eq!(crates_page_name("https://crates.io/crates/serde/versions"), None);
    }

    #[test]
    fn llms_txt_probe_and_note() {
        assert_eq!(llms_txt_candidate("https://docs.anthropic.com/en/api"), Some("https://docs.anthropic.com/llms.txt".into()));
        assert_eq!(
            llms_txt_candidates("https://docs.astral.sh/uv/concepts/projects/"),
            vec!["https://docs.astral.sh/llms.txt".to_string(), "https://docs.astral.sh/uv/llms.txt".to_string()]
        );
        assert_eq!(llms_txt_candidates("https://docs.rs/"), vec!["https://docs.rs/llms.txt".to_string()]);
        assert!(llms_txt_candidates("https://example.com/blog/x").is_empty());
        assert_eq!(llms_txt_candidate("https://example.com/docs/intro"), Some("https://example.com/llms.txt".into()));
        assert_eq!(llms_txt_candidate("https://example.com/blog/post"), None);
        assert_eq!(llms_txt_candidate("https://docs.example.com/llms.txt"), None);
        let body = "# Example\n\n> Docs\n\n## Docs\n\n- [Streaming](https://docs.example.com/streaming.md): Server-sent events and partial responses\n- [Auth](https://docs.example.com/auth.md): API keys\n";
        assert!(looks_like_llms_txt("text/plain", body));
        assert!(!looks_like_llms_txt("text/html", "<html>"));
        let note = llms_note("https://docs.example.com/llms.txt", body, "how do I stream responses");
        assert!(note.starts_with("This site publishes an index for LLMs: https://docs.example.com/llms.txt (2 links)."), "{note}");
        assert!(note.contains("- Streaming: https://docs.example.com/streaming.md"));
        assert!(!note.contains("Auth:"));
    }
}
