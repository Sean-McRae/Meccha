//! Self-update from prebuilt release binaries.
//!
//! `meccha update` asks the release endpoint (GitHub's "latest release" API
//! for this crate's repository by default) for the newest version, picks the
//! archive built for this binary's target triple, downloads it, checks its
//! SHA-256, takes the binary out, proves it runs (`--version`) and swaps it in
//! atomically. Building from a source checkout (`meccha update --source`)
//! lives in main.rs and shares only the install step here.

use anyhow::{anyhow, bail, Context as _, Result};
use serde::Deserialize;
use std::cmp::Ordering;
use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The target triple this binary was compiled for (recorded by build.rs).
pub const TARGET: &str = env!("MECCHA_TARGET");

/// Overrides the release endpoint (a mirror, a fork, or a test server). It
/// must answer like GitHub's `GET /repos/{owner}/{repo}/releases/latest`.
pub const RELEASES_URL_ENV: &str = "MECCHA_UPDATE_URL";

/// Archives larger than this are refused rather than held in memory.
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
/// Checksum files are a line of text; anything bigger is not one.
const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;
/// How long a downloaded binary gets to answer `--version`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// The release endpoint: `MECCHA_UPDATE_URL` when set, else the GitHub API
/// for the repository named in Cargo.toml.
pub fn releases_url() -> String {
    match std::env::var(RELEASES_URL_ENV) {
        Ok(url) if !url.trim().is_empty() => url.trim().to_string(),
        _ => default_releases_url(env!("CARGO_PKG_REPOSITORY")),
    }
}

/// `https://github.com/OWNER/REPO[.git]` → the latest-release API URL.
pub fn default_releases_url(repository: &str) -> String {
    let slug = repository
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .rsplit("github.com/")
        .next()
        .filter(|s| s.split('/').filter(|p| !p.is_empty()).count() == 2)
        .unwrap_or("Sean-McRae/Meccha")
        .to_string();
    format!("https://api.github.com/repos/{slug}/releases/latest")
}

/// A token for the GitHub API (`GITHUB_TOKEN`, then `GH_TOKEN`), if set. It
/// lifts the unauthenticated rate limit; it is only ever sent to
/// api.github.com over HTTPS and never printed.
pub fn github_token() -> Option<String> {
    ["GITHUB_TOKEN", "GH_TOKEN"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

/// Whether a token may be attached to a request for this URL.
pub fn token_allowed_for(url: &str) -> bool {
    url::Url::parse(url)
        .map(|u| u.scheme() == "https" && u.host_str() == Some("api.github.com"))
        .unwrap_or(false)
}

// ── Versions ────────────────────────────────────────────────────────────

/// A release version: numeric core plus optional SemVer pre-release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: Vec<u64>,
    pre: Vec<String>,
}

/// Parses `0.9.0`, `v0.9.0`, `1.2`, `1.0.0-rc.1+build.5`.
pub fn parse_version(text: &str) -> Option<Version> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let text = text.split('+').next().unwrap_or("");
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, pre),
        None => (text, ""),
    };
    let core: Vec<u64> = core.split('.').map(|p| p.parse::<u64>().ok()).collect::<Option<_>>()?;
    if core.is_empty() {
        return None;
    }
    let pre = if pre.is_empty() { Vec::new() } else { pre.split('.').map(str::to_string).collect() };
    Some(Version { core, pre })
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let len = self.core.len().max(other.core.len());
        for i in 0..len {
            let a = self.core.get(i).copied().unwrap_or(0);
            let b = other.core.get(i).copied().unwrap_or(0);
            match a.cmp(&b) {
                Ordering::Equal => {}
                unequal => return unequal,
            }
        }
        // A release outranks its pre-releases; pre-releases compare by
        // identifier (numeric ones numerically, and below alphanumeric ones).
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Greater,
            (false, true) => return Ordering::Less,
            _ => {}
        }
        for (a, b) in self.pre.iter().zip(&other.pre) {
            let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => a.cmp(b),
            };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        self.pre.len().cmp(&other.pre.len())
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compares two version strings; `None` when either does not parse.
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    Some(parse_version(a)?.cmp(&parse_version(b)?))
}

// ── Release metadata ────────────────────────────────────────────────────

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    /// GitHub's own digest of the uploaded file (`sha256:<hex>`), when known.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct ReleaseJson {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    /// The tag without its `v` prefix.
    pub version: String,
    pub assets: Vec<Asset>,
}

/// Why the release endpoint could not be read. Each renders as one line.
#[derive(Debug)]
pub enum CheckError {
    /// No connection (offline, DNS, refused, timed out).
    Offline { host: String },
    /// The API rate limit is used up; `reset` is when it refills.
    RateLimited { reset: Option<Duration> },
    /// The endpoint has no published release.
    NoRelease,
    /// Any other HTTP failure.
    Status(u16),
    /// The answer was not release metadata.
    BadResponse(String),
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckError::Offline { host } => write!(f, "Can't reach {host} (offline?)"),
            CheckError::RateLimited { reset } => {
                write!(f, "GitHub API rate limit reached")?;
                if let Some(reset) = reset {
                    write!(f, " (resets in {})", short_wait(*reset))?;
                }
                write!(f, "; set GITHUB_TOKEN to lift it")
            }
            CheckError::NoRelease => write!(f, "No published Meccha release found"),
            CheckError::Status(code) => write!(f, "The release server answered HTTP {code}"),
            CheckError::BadResponse(why) => write!(f, "Unexpected answer from the release server ({why})"),
        }
    }
}

impl std::error::Error for CheckError {}

fn short_wait(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{}s", secs.max(1))
    } else if secs < 3600 {
        format!("{}m", secs.div_ceil(60))
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| match u.port() {
            Some(port) => format!("{h}:{port}"),
            None => h.to_string(),
        }))
        .unwrap_or_else(|| url.to_string())
}

/// The HTTP client for update traffic: identifies itself (GitHub requires a
/// User-Agent), connects within 10 s and gives up on a stalled read.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(format!("meccha/{} ({TARGET})", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn rate_limited(resp: &reqwest::Response) -> Option<CheckError> {
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::trim);
    let status = resp.status().as_u16();
    let exhausted = header("x-ratelimit-remaining") == Some("0");
    let retry_after = header("retry-after").and_then(|v| v.parse::<u64>().ok());
    if !(status == 429 || (status == 403 && (exhausted || retry_after.is_some()))) {
        return None;
    }
    let reset = retry_after.map(Duration::from_secs).or_else(|| {
        let at = header("x-ratelimit-reset")?.parse::<u64>().ok()?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        Some(Duration::from_secs(at.saturating_sub(now)))
    });
    Some(CheckError::RateLimited { reset })
}

/// Reads the latest release from `url`. A token is attached only for
/// api.github.com; if GitHub rejects it (401), the request is retried
/// without it, since the endpoint is public.
pub async fn fetch_latest(client: &reqwest::Client, url: &str, token: Option<&str>) -> Result<Release, CheckError> {
    let token = token.filter(|_| token_allowed_for(url));
    let send = |token: Option<&str>| {
        let mut req = client
            .get(url)
            .timeout(Duration::from_secs(20))
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        req.send()
    };
    let offline = |_| CheckError::Offline { host: host_of(url) };
    let mut resp = send(token).await.map_err(offline)?;
    if resp.status().as_u16() == 401 && token.is_some() {
        resp = send(None).await.map_err(offline)?;
    }
    if let Some(limited) = rate_limited(&resp) {
        return Err(limited);
    }
    match resp.status().as_u16() {
        200 => {}
        404 => return Err(CheckError::NoRelease),
        code => return Err(CheckError::Status(code)),
    }
    let body = resp.bytes().await.map_err(offline)?;
    let release: ReleaseJson =
        serde_json::from_slice(&body).map_err(|e| CheckError::BadResponse(format!("not release JSON: {e}")))?;
    let version = release.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if parse_version(&version).is_none() {
        return Err(CheckError::BadResponse(format!("tag {:?} is not a version", release.tag_name)));
    }
    Ok(Release { tag: release.tag_name, version, assets: release.assets })
}

// ── Asset selection ─────────────────────────────────────────────────────

const ARCHIVE_EXTS: [&str; 4] = [".tar.gz", ".tgz", ".zip", ".tar"];

fn archive_stem(name: &str) -> Option<&str> {
    ARCHIVE_EXTS.iter().find_map(|ext| name.strip_suffix(ext))
}

/// Targets whose binaries run where `target` runs, best first: the exact
/// triple, then (on glibc Linux) the static musl build of the same
/// architecture, which also covers a glibc too old for the gnu build.
pub fn compatible_targets(target: &str) -> Vec<String> {
    let mut out = vec![target.to_string()];
    if let Some((base, abi)) = target.rsplit_once("-linux-") {
        if let Some(rest) = abi.strip_prefix("gnu") {
            out.push(format!("{base}-linux-musl{rest}"));
        }
    }
    out
}

/// The binary's file name inside an archive built for `target`.
pub fn exe_name(target: &str) -> String {
    if target.contains("windows") {
        "meccha.exe".to_string()
    } else {
        "meccha".to_string()
    }
}

/// Release archives that run on `target`, best first. Matches any
/// `meccha…-<triple>.<tar.gz|tgz|zip|tar>` so naming tweaks between releases
/// keep working; the platform's native archive type wins a tie.
pub fn select_assets<'a>(assets: &'a [Asset], target: &str) -> Vec<&'a Asset> {
    let zip_first = target.contains("windows");
    let mut out = Vec::new();
    for candidate in compatible_targets(target) {
        let suffix = format!("-{candidate}");
        let mut found: Vec<&Asset> = assets
            .iter()
            .filter(|a| {
                archive_stem(&a.name)
                    .map(|stem| stem.starts_with("meccha") && stem.ends_with(&suffix))
                    .unwrap_or(false)
            })
            .collect();
        found.sort_by_key(|a| (a.name.ends_with(".zip") != zip_first, a.name.clone()));
        out.extend(found);
    }
    out
}

/// Archive names in a release, for "no build for your platform" messages.
pub fn archive_targets(assets: &[Asset]) -> Vec<String> {
    let mut names: Vec<String> = assets
        .iter()
        .filter_map(|a| archive_stem(&a.name))
        .filter(|stem| stem.starts_with("meccha"))
        .map(|stem| stem.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

// ── Checksums ───────────────────────────────────────────────────────────

/// Lowercase hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The digest for `file_name` in a `sha256sum`-style file (`<hex>  <name>`,
/// `<hex> *<name>`, or a bare `<hex>`).
pub fn parse_sha256_file(text: &str, file_name: &str) -> Option<String> {
    let mut bare = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next().filter(|d| is_sha256_hex(d)) else { continue };
        match parts.next() {
            Some(name) => {
                let name = name.trim_start_matches('*');
                let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
                if base == file_name {
                    return Some(digest.to_ascii_lowercase());
                }
            }
            None => bare = bare.or(Some(digest.to_ascii_lowercase())),
        }
    }
    bare
}

/// GitHub's asset digest (`sha256:<hex>`) as lowercase hex.
pub fn parse_digest_field(digest: &str) -> Option<String> {
    let hex = digest.trim().strip_prefix("sha256:")?;
    is_sha256_hex(hex).then(|| hex.to_ascii_lowercase())
}

/// Checks `data` against every published digest; at least one is required.
pub fn verify_sha256(data: &[u8], expected: &[String], name: &str) -> Result<()> {
    if expected.is_empty() {
        bail!("{name} has no published SHA-256; refusing to install an unverified binary");
    }
    let actual = sha256_hex(data);
    if let Some(bad) = expected.iter().find(|e| !e.eq_ignore_ascii_case(&actual)) {
        bail!("{name} failed its SHA-256 check (expected {bad}, got {actual}); the download was not installed");
    }
    Ok(())
}

// ── Download ────────────────────────────────────────────────────────────

/// Downloads `url` into memory (at most `max` bytes), reporting
/// `(received, total)` after each chunk.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    max: u64,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let mut resp = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .with_context(|| format!("downloading {url} (can't reach {})", host_of(url)))?;
    if !resp.status().is_success() {
        bail!("downloading {url}: HTTP {}", resp.status().as_u16());
    }
    let total = resp.content_length();
    if total.is_some_and(|t| t > max) {
        bail!("{url} is {} — larger than the {} limit", format_bytes(total.unwrap_or(0)), format_bytes(max));
    }
    let mut data = Vec::with_capacity(total.unwrap_or(0).min(max) as usize);
    progress(0, total);
    while let Some(chunk) = resp.chunk().await.with_context(|| format!("downloading {url}"))? {
        data.extend_from_slice(&chunk);
        if data.len() as u64 > max {
            bail!("{url} is larger than the {} limit", format_bytes(max));
        }
        progress(data.len() as u64, total);
    }
    if let Some(total) = total {
        if data.len() as u64 != total {
            bail!("downloading {url}: got {} of {} bytes", data.len(), total);
        }
    }
    Ok(data)
}

/// `812 B`, `4.2 KB`, `8.4 MB`, `1.1 GB` (decimal units, like download UIs).
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

// ── Archives ────────────────────────────────────────────────────────────

fn base_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The bytes of the file called `bin_name` (at any depth) inside a
/// `.tar.gz`/`.tgz`/`.tar`/`.zip` archive.
pub fn extract_binary(archive_name: &str, data: &[u8], bin_name: &str) -> Result<Vec<u8>> {
    let lower = archive_name.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        zip_find(data, bin_name)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let mut tar = Vec::new();
        flate2::read::MultiGzDecoder::new(data)
            .take(MAX_ARCHIVE_BYTES * 4)
            .read_to_end(&mut tar)
            .with_context(|| format!("{archive_name} is not a valid gzip file"))?;
        tar_find(&tar, bin_name).with_context(|| format!("reading {archive_name}"))
    } else if lower.ends_with(".tar") {
        tar_find(data, bin_name).with_context(|| format!("reading {archive_name}"))
    } else {
        bail!("{archive_name}: unknown archive type")
    }
}

fn c_str(field: &[u8]) -> String {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn tar_octal(field: &[u8]) -> Result<usize> {
    let text = c_str(field);
    let text = text.trim_matches(|c: char| c == ' ' || c == '\0');
    if text.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(text, 8).map_err(|_| anyhow!("bad tar size field {text:?}"))
}

/// The `path` record of a pax extended header, if any.
fn pax_path(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let mut rest: &str = &text;
    while !rest.is_empty() {
        let (len, _) = rest.split_once(' ')?;
        let len: usize = len.parse().ok()?;
        let record = rest.get(..len)?;
        rest = &rest[len..];
        let (_, kv) = record.split_once(' ')?;
        if let Some(path) = kv.trim_end_matches('\n').strip_prefix("path=") {
            return Some(path.to_string());
        }
    }
    None
}

/// Finds a regular file named `want` in a ustar/GNU/pax tar stream.
fn tar_find(data: &[u8], want: &str) -> Result<Vec<u8>> {
    let mut pos = 0usize;
    let mut next_name: Option<String> = None;
    while pos + 512 <= data.len() {
        let header = &data[pos..pos + 512];
        if header.iter().all(|b| *b == 0) {
            break;
        }
        // Header checksum: the byte sum with the checksum field as spaces.
        // Some old writers summed signed bytes, so either sum is accepted.
        let stored = tar_octal(&header[148..156])? as i64;
        let field = |i: usize| (148..156).contains(&i);
        let unsigned: i64 = header.iter().enumerate().map(|(i, b)| if field(i) { 32 } else { *b as i64 }).sum();
        let signed: i64 = header.iter().enumerate().map(|(i, b)| if field(i) { 32 } else { *b as i8 as i64 }).sum();
        if stored != unsigned && stored != signed {
            bail!("corrupt tar header at byte {pos}");
        }
        let size = tar_octal(&header[124..136])?;
        let body_start = pos + 512;
        let body_end = body_start.checked_add(size).filter(|end| *end <= data.len());
        let Some(body_end) = body_end else { bail!("tar entry at byte {pos} runs past the end") };
        let body = &data[body_start..body_end];
        let mut name = c_str(&header[0..100]);
        if &header[257..262] == b"ustar" {
            let prefix = c_str(&header[345..500]);
            if !prefix.is_empty() {
                name = format!("{prefix}/{name}");
            }
        }
        match header[156] {
            b'L' => next_name = Some(c_str(body)),
            b'x' => next_name = pax_path(body).or(next_name),
            b'g' => {}
            b'0' | 0 | b'7' => {
                let name = next_name.take().unwrap_or(name);
                if base_name(&name) == want {
                    return Ok(body.to_vec());
                }
            }
            _ => next_name = None,
        }
        pos = body_start + size.div_ceil(512) * 512;
    }
    bail!("the archive has no {want}")
}

fn le16(d: &[u8], at: usize) -> Result<usize> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| anyhow!("truncated zip"))
}

fn le32(d: &[u8], at: usize) -> Result<usize> {
    d.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| anyhow!("truncated zip"))
}

/// Finds a file named `want` in a zip archive (stored or deflated), reading
/// sizes from the central directory so data descriptors don't matter.
fn zip_find(data: &[u8], want: &str) -> Result<Vec<u8>> {
    const EOCD: u32 = 0x0605_4b50;
    const CENTRAL: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    if data.len() < 22 {
        bail!("not a zip archive");
    }
    let floor = data.len().saturating_sub(22 + 65_535);
    let eocd = (floor..=data.len() - 22)
        .rev()
        .find(|&i| le32(data, i).ok() == Some(EOCD as usize))
        .ok_or_else(|| anyhow!("not a zip archive (no end of central directory)"))?;
    let entries = le16(data, eocd + 10)?;
    let mut at = le32(data, eocd + 16)?;
    for _ in 0..entries {
        if le32(data, at)? != CENTRAL as usize {
            bail!("corrupt zip central directory");
        }
        let method = le16(data, at + 10)?;
        let packed = le32(data, at + 20)?;
        let unpacked = le32(data, at + 24)?;
        let name_len = le16(data, at + 28)?;
        let extra_len = le16(data, at + 30)?;
        let comment_len = le16(data, at + 32)?;
        let local = le32(data, at + 42)?;
        let name = data.get(at + 46..at + 46 + name_len).ok_or_else(|| anyhow!("truncated zip"))?;
        let name = String::from_utf8_lossy(name);
        at += 46 + name_len + extra_len + comment_len;
        if name.ends_with('/') || base_name(&name) != want {
            continue;
        }
        if le32(data, local)? != LOCAL as usize {
            bail!("corrupt zip entry {name}");
        }
        let start = local + 30 + le16(data, local + 26)? + le16(data, local + 28)?;
        let packed = data.get(start..start + packed).ok_or_else(|| anyhow!("truncated zip entry {name}"))?;
        let out = match method {
            0 => packed.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(unpacked);
                flate2::read::DeflateDecoder::new(packed)
                    .take(unpacked as u64 + 1)
                    .read_to_end(&mut out)
                    .with_context(|| format!("inflating {name}"))?;
                out
            }
            other => bail!("zip entry {name} uses unsupported compression method {other}"),
        };
        if out.len() != unpacked {
            bail!("zip entry {name} is {} bytes, expected {unpacked}", out.len());
        }
        return Ok(out);
    }
    bail!("the archive has no {want}")
}

// ── Install ─────────────────────────────────────────────────────────────

/// The running binary with symlinks resolved, so `mech → meccha` updates
/// the real file and keeps the link.
pub fn installed_binary() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("locating the running Meccha binary")?;
    Ok(std::fs::canonicalize(&exe).unwrap_or(exe))
}

/// Where a new binary is staged: beside the installed one (same filesystem,
/// so the final rename is atomic), named so a leftover is recognizable.
pub fn staging_path(installed: &Path) -> Result<PathBuf> {
    let dir = installed
        .parent()
        .ok_or_else(|| anyhow!("cannot find the install directory for {}", installed.display()))?;
    Ok(dir.join(format!(".meccha-update-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX)))
}

/// Writes `bytes` to the staging path as an executable file.
pub fn write_staged(installed: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let staged = staging_path(installed)?;
    let dir = staged.parent().unwrap_or(Path::new("."));
    std::fs::write(&staged, bytes).with_context(|| format!("cannot write to {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(err) = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)) {
            let _ = std::fs::remove_file(&staged);
            return Err(err).with_context(|| format!("making {} executable", staged.display()));
        }
    }
    Ok(staged)
}

/// Copies an already built binary to the staging path.
pub fn copy_staged(installed: &Path, built: &Path) -> Result<PathBuf> {
    let staged = staging_path(installed)?;
    std::fs::copy(built, &staged)
        .with_context(|| format!("copying {} to {}", built.display(), staged.display()))?;
    Ok(staged)
}

/// The file a running Windows binary is moved to so a new one can take its
/// name (Windows refuses to replace a running executable, but lets it be
/// renamed). Removed by the next update.
pub fn moved_aside_path(installed: &Path) -> PathBuf {
    let mut name = installed.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".old");
    installed.with_file_name(name)
}

/// Best effort: removes the binary a previous Windows update moved aside.
pub fn remove_moved_aside(installed: &Path) {
    let old = moved_aside_path(installed);
    if old.exists() {
        let _ = std::fs::remove_file(old);
    }
}

/// Atomically replaces `installed` with `staged`. On Unix the running
/// process keeps the old inode, so a rename over it is safe. On Windows the
/// running binary is first renamed aside, and put back if the swap fails.
/// On failure the staged file is removed.
pub fn swap_in(staged: &Path, installed: &Path) -> std::io::Result<()> {
    let result = if cfg!(windows) && installed.exists() {
        let old = moved_aside_path(installed);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(installed, &old).and_then(|()| {
            std::fs::rename(staged, installed).inspect_err(|_| {
                let _ = std::fs::rename(&old, installed);
            })
        })
    } else {
        std::fs::rename(staged, installed)
    };
    if result.is_err() {
        let _ = std::fs::remove_file(staged);
    }
    result
}

/// Runs `path --version` (bounded by a timeout) and returns the version it
/// reports, proving the binary starts on this system.
pub async fn probe_version(path: &Path) -> Result<String> {
    let mut attempt = 0;
    let out = loop {
        let run = tokio::process::Command::new(path)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let result = tokio::time::timeout(PROBE_TIMEOUT, run)
            .await
            .map_err(|_| anyhow!("it did not answer --version within {}s", PROBE_TIMEOUT.as_secs()))?;
        match result {
            Ok(out) => break out,
            // A process forked elsewhere while the file was open for writing
            // briefly holds it busy (ETXTBSY); that clears within moments.
            #[cfg(unix)]
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && attempt < 10 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => bail!("it would not start ({e})"),
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut words = stdout.split_whitespace();
    match (out.status.success(), words.next(), words.next()) {
        (true, Some("meccha"), Some(version)) => Ok(version.to_string()),
        (true, _, _) => bail!("its --version output is not Meccha's: {:?}", stdout.trim()),
        (false, _, _) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let why = stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no output");
            bail!("it exited with {} ({why})", out.status)
        }
    }
}

// ── The download update ─────────────────────────────────────────────────

/// What to update, and from where.
pub struct UpdateRequest {
    pub client: reqwest::Client,
    pub releases_url: String,
    pub token: Option<String>,
    pub current_version: String,
    pub target: String,
    /// The binary to replace.
    pub installed: PathBuf,
}

impl UpdateRequest {
    /// Updates the running binary from the configured release endpoint.
    pub fn for_running_binary() -> Result<Self> {
        Ok(Self {
            client: http_client(),
            releases_url: releases_url(),
            token: github_token(),
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            target: TARGET.to_string(),
            installed: installed_binary()?,
        })
    }
}

/// Progress reported while updating.
#[derive(Debug)]
pub enum UpdateEvent<'a> {
    /// The release was read; downloading `asset` next.
    Downloading { version: &'a str, asset: &'a str, size: Option<u64> },
    /// Bytes received so far.
    Progress { done: u64, total: Option<u64> },
    /// A candidate did not work; trying the next compatible build.
    Fallback { asset: &'a str, reason: &'a str },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The running version is the latest release.
    UpToDate { current: String },
    /// The running version is newer than the latest release.
    Ahead { current: String, latest: String },
    /// The latest release was installed.
    Installed { from: String, to: String, asset: String, installed: PathBuf },
}

/// Why a download update did not happen. `Check` and `NoAsset` mean a
/// source build may still work; `Failed` carries the cause.
#[derive(Debug)]
pub enum UpdateError {
    Check(CheckError),
    NoAsset { version: String, target: String, available: Vec<String> },
    Failed(anyhow::Error),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Check(err) => err.fmt(f),
            UpdateError::NoAsset { version, target, .. } => {
                write!(f, "No prebuilt meccha {version} for {target}")
            }
            UpdateError::Failed(err) => write!(f, "{err:#}"),
        }
    }
}

impl std::error::Error for UpdateError {}

/// Checks for a newer release and installs it. Nothing is downloaded when
/// the running version is current. Every compatible archive is tried in
/// turn until one verifies and runs; the installed binary is only touched
/// by the final atomic swap.
pub async fn update_from_release(
    req: &UpdateRequest,
    on_event: &mut dyn FnMut(UpdateEvent<'_>),
) -> Result<Outcome, UpdateError> {
    let release = fetch_latest(&req.client, &req.releases_url, req.token.as_deref())
        .await
        .map_err(UpdateError::Check)?;
    match compare_versions(&req.current_version, &release.version) {
        Some(Ordering::Equal) => return Ok(Outcome::UpToDate { current: req.current_version.clone() }),
        Some(Ordering::Greater) => {
            return Ok(Outcome::Ahead { current: req.current_version.clone(), latest: release.version.clone() })
        }
        _ => {}
    }
    let candidates = select_assets(&release.assets, &req.target);
    if candidates.is_empty() {
        return Err(UpdateError::NoAsset {
            version: release.version.clone(),
            target: req.target.clone(),
            available: archive_targets(&release.assets),
        });
    }
    let mut last_err = None;
    let count = candidates.len();
    for (i, asset) in candidates.into_iter().enumerate() {
        match install_asset(req, &release, asset, on_event).await {
            Ok(installed_version) => {
                return Ok(Outcome::Installed {
                    from: req.current_version.clone(),
                    to: installed_version,
                    asset: asset.name.clone(),
                    installed: req.installed.clone(),
                })
            }
            Err(err) => {
                if i + 1 < count {
                    let reason = format!("{err:#}");
                    on_event(UpdateEvent::Fallback { asset: &asset.name, reason: &reason });
                }
                last_err = Some(err);
            }
        }
    }
    Err(UpdateError::Failed(last_err.unwrap_or_else(|| anyhow!("no archive could be installed"))))
}

async fn install_asset(
    req: &UpdateRequest,
    release: &Release,
    asset: &Asset,
    on_event: &mut dyn FnMut(UpdateEvent<'_>),
) -> Result<String> {
    // Digests first (small), so a release without any is refused before
    // the archive is fetched.
    let mut expected: Vec<String> = asset.digest.as_deref().and_then(parse_digest_field).into_iter().collect();
    let sidecars = [format!("{}.sha256", asset.name), format!("{}.sha256sum", asset.name)];
    if let Some(sidecar) = release.assets.iter().find(|a| sidecars.contains(&a.name)) {
        let text = download(&req.client, &sidecar.browser_download_url, MAX_CHECKSUM_BYTES, |_, _| {}).await?;
        let digest = parse_sha256_file(&String::from_utf8_lossy(&text), &asset.name)
            .ok_or_else(|| anyhow!("{} does not contain a SHA-256 for {}", sidecar.name, asset.name))?;
        expected.push(digest);
    }
    if expected.is_empty() {
        bail!("{} has no published SHA-256; refusing to install an unverified binary", asset.name);
    }
    on_event(UpdateEvent::Downloading {
        version: &release.version,
        asset: &asset.name,
        size: (asset.size > 0).then_some(asset.size),
    });
    let data = download(&req.client, &asset.browser_download_url, MAX_ARCHIVE_BYTES, |done, total| {
        on_event(UpdateEvent::Progress { done, total: total.or((asset.size > 0).then_some(asset.size)) })
    })
    .await?;
    verify_sha256(&data, &expected, &asset.name)?;
    let binary = extract_binary(&asset.name, &data, &exe_name(&req.target))?;
    drop(data);
    remove_moved_aside(&req.installed);
    let staged = write_staged(&req.installed, &binary)?;
    let version = match probe_version(&staged).await {
        Ok(v) => v,
        Err(err) => {
            let _ = std::fs::remove_file(&staged);
            return Err(err.context(format!("the downloaded meccha from {} does not run here", asset.name)));
        }
    };
    if compare_versions(&version, &release.version) != Some(Ordering::Equal) {
        let _ = std::fs::remove_file(&staged);
        bail!("{} contains meccha {version}, not {}; not installed", asset.name, release.version);
    }
    swap_in(&staged, &req.installed).map_err(|err| {
        anyhow!(
            "could not replace {}: {err}. Close other Meccha instances and retry.",
            req.installed.display()
        )
    })?;
    Ok(version)
}

#[cfg(test)]
mod tests;
