//! URL rules of browser-use's `SecurityWatchdog`. the actions package uses them in
//! `navigate`; the net package (`net::security`) reuses them for the navigation-complete
//! bounce and the tab-creation close.
//!
//! With the contract's defaults (no `allowed_domains`, no `prohibited_domains`,
//! `block_ip_addresses=False`) the rule that bites is "no hostname =>
//! blocked", evaluated with Python's `urllib.parse.urlparse`: `file:///x`,
//! `about:srcdoc`, `about:newtab`, `javascript:...`, `view-source:...` and the
//! empty string are blocked; `about:blank`, the new-tab pages, `data:` and
//! `blob:` are allowed.

use std::collections::HashSet;

/// `allowed_domains` / `prohibited_domains`: a Python `set` (exact host or
/// its `www.` variant) or a `list` of patterns.
#[derive(Debug, Clone, PartialEq)]
pub enum DomainList {
    Set(HashSet<String>),
    List(Vec<String>),
}

impl DomainList {
    fn is_empty(&self) -> bool {
        match self {
            DomainList::Set(s) => s.is_empty(),
            DomainList::List(l) => l.is_empty(),
        }
    }
}

/// The `BrowserProfile` fields the watchdog reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UrlPolicy {
    pub allowed_domains: Option<DomainList>,
    pub prohibited_domains: Option<DomainList>,
    pub block_ip_addresses: bool,
}

/// browser-use: SecurityWatchdog._is_url_allowed with the contract's profile (no lists,
/// IPs allowed).
pub fn is_url_allowed(url: &str) -> bool {
    UrlPolicy::default().is_url_allowed(url)
}

/// Why a local file outside of what may be opened did not open.
pub const FILE_BLOCKED: &str = "only files in the working folder and the scratch folder open in the browser";

/// browser-use: SecurityWatchdog.on_NavigateToUrlEvent's `ValueError` text.
pub fn navigation_blocked_message(url: &str) -> String {
    format!("Navigation to {url} blocked by security policy")
}

/// browser-use: SecurityWatchdog.on_NavigateToUrlEvent's BrowserErrorEvent message.
pub fn navigation_blocked_event_message(url: &str) -> String {
    format!("Navigation blocked to disallowed URL: {url}")
}

/// browser-use: SecurityWatchdog.on_NavigationCompleteEvent's BrowserErrorEvent message.
pub fn navigation_redirect_message(url: &str) -> String {
    format!("Navigation blocked to non-allowed URL: {url} - redirecting to about:blank")
}

/// browser-use: SecurityWatchdog.on_TabCreatedEvent's BrowserErrorEvent message.
pub fn tab_blocked_message(url: &str) -> String {
    format!("Tab created with non-allowed URL: {url}")
}

impl UrlPolicy {
    /// browser-use: SecurityWatchdog._is_url_allowed
    pub fn is_url_allowed(&self, url: &str) -> bool {
        if matches!(
            url,
            "about:blank" | "chrome://new-tab-page/" | "chrome://new-tab-page" | "chrome://newtab/"
        ) {
            return true;
        }
        let Ok(parsed) = urlparse(url) else {
            return false;
        };
        if parsed.scheme == "data" || parsed.scheme == "blob" {
            return true;
        }
        let Some(host) = parsed.hostname() else {
            return false;
        };
        if self.block_ip_addresses && is_ip_address(&host) {
            return false;
        }
        let allowed = self.allowed_domains.as_ref().filter(|d| !d.is_empty());
        let prohibited = self.prohibited_domains.as_ref().filter(|d| !d.is_empty());
        if allowed.is_none() && prohibited.is_none() {
            return true;
        }
        if let Some(allowed) = allowed {
            return match allowed {
                DomainList::Set(set) => {
                    let (a, b) = domain_variants(&host);
                    set.contains(&a) || set.contains(&b)
                }
                DomainList::List(list) => list
                    .iter()
                    .any(|p| is_url_match(url, &host, &parsed.scheme, p)),
            };
        }
        if let Some(prohibited) = prohibited {
            return match prohibited {
                DomainList::Set(set) => {
                    let (a, b) = domain_variants(&host);
                    !set.contains(&a) && !set.contains(&b)
                }
                DomainList::List(list) => !list
                    .iter()
                    .any(|p| is_url_match(url, &host, &parsed.scheme, p)),
            };
        }
        true
    }
}

/// browser-use: SecurityWatchdog._get_domain_variants
fn domain_variants(host: &str) -> (String, String) {
    match host.strip_prefix("www.") {
        Some(rest) => (host.to_string(), rest.to_string()),
        None => (host.to_string(), format!("www.{host}")),
    }
}

/// browser-use: SecurityWatchdog._is_root_domain
fn is_root_domain(domain: &str) -> bool {
    if domain.contains('*') || domain.contains("://") {
        return false;
    }
    domain.matches('.').count() == 1
}

/// browser-use: SecurityWatchdog._is_url_match
pub fn is_url_match(url: &str, host: &str, scheme: &str, pattern: &str) -> bool {
    let full_url_pattern = format!("{scheme}://{host}");
    if pattern.contains('*') {
        if let Some(domain_part) = pattern.strip_prefix("*.") {
            if (host == domain_part || host.ends_with(&format!(".{domain_part}")))
                && (scheme == "http" || scheme == "https")
            {
                return true;
            }
        } else if pattern.ends_with("/*") {
            if fnmatch(url, pattern) {
                return true;
            }
        } else if fnmatch(
            if pattern.contains("://") { &full_url_pattern } else { host },
            pattern,
        ) {
            return true;
        }
    } else if pattern.contains("://") {
        if url.starts_with(pattern) {
            return true;
        }
    } else {
        if host.to_lowercase() == pattern.to_lowercase() {
            return true;
        }
        if is_root_domain(pattern) && host.to_lowercase() == format!("www.{}", pattern.to_lowercase()) {
            return true;
        }
    }
    false
}

/// Python `fnmatch.fnmatch` on POSIX (`fnmatchcase`): `*`, `?`, `[seq]`,
/// `[!seq]`, whole-string match.
pub fn fnmatch(name: &str, pattern: &str) -> bool {
    let re = fnmatch_translate(pattern);
    regex::Regex::new(&re).map(|r| r.is_match(name)).unwrap_or(false)
}

/// `fnmatch.translate` (the subset of semantics that matters: literal
/// characters escaped, `[` without a closing `]` literal).
fn fnmatch_translate(pat: &str) -> String {
    let chars: Vec<char> = pat.chars().collect();
    let mut out = String::from("(?s)^");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                while i < chars.len() && chars[i] == '*' {
                    i += 1;
                }
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => {
                let mut j = i;
                if j < chars.len() && chars[j] == '!' {
                    j += 1;
                }
                if j < chars.len() && chars[j] == ']' {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                if j >= chars.len() {
                    out.push_str("\\[");
                } else {
                    let mut body: String = chars[i..j].iter().collect();
                    i = j + 1;
                    let negate = body.starts_with('!');
                    if negate {
                        body.remove(0);
                    }
                    let escaped: String = body
                        .chars()
                        .map(|ch| match ch {
                            '\\' | '[' | ']' | '^' | '&' | '~' => format!("\\{ch}"),
                            _ => ch.to_string(),
                        })
                        .collect();
                    if escaped.is_empty() {
                        // `[]` / `[!]`: Python matches nothing / any char.
                        out.push_str(if negate { "." } else { "(?!)" });
                    } else {
                        out.push('[');
                        if negate {
                            out.push('^');
                        }
                        out.push_str(&escaped);
                        out.push(']');
                    }
                }
            }
            _ => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out.push('$');
    out
}

/// What `urllib.parse.urlparse` extracts that the rules need.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedUrl {
    /// Lower-cased scheme (`''` when absent).
    pub scheme: String,
    pub netloc: String,
}

impl ParsedUrl {
    /// `urlparse(url).hostname`: the host part of `netloc` (after the last
    /// `@`, without port or brackets), lower-cased except an IPv6 zone.
    pub fn hostname(&self) -> Option<String> {
        let hostinfo = match self.netloc.rfind('@') {
            Some(i) => &self.netloc[i + 1..],
            None => &self.netloc[..],
        };
        let host = match hostinfo.split_once('[') {
            Some((_, bracketed)) => bracketed.split_once(']').map(|(h, _)| h).unwrap_or(bracketed),
            None => hostinfo.split_once(':').map(|(h, _)| h).unwrap_or(hostinfo),
        };
        if host.is_empty() {
            return None;
        }
        Some(match host.split_once('%') {
            Some((h, zone)) => format!("{}%{}", h.to_lowercase(), zone),
            None => host.to_lowercase(),
        })
    }
}

const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";

/// `urllib.parse.urlsplit`'s scheme/netloc split as Python 3.12 (the contract's
/// container) has it, including its `ValueError`s for malformed brackets.
pub fn urlparse(url: &str) -> Result<ParsedUrl, String> {
    // WHATWG C0 control-or-space stripped at the start, tab/CR/LF removed.
    let url = url.trim_start_matches(|c: char| c <= ' ');
    let url: String = url.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut rest: &str = &url;
    let mut scheme = String::new();
    if let Some(i) = rest.find(':') {
        let first = rest.chars().next().unwrap_or(' ');
        if i > 0 && first.is_ascii_alphabetic() && rest[..i].chars().all(|c| SCHEME_CHARS.contains(c)) {
            scheme = rest[..i].to_ascii_lowercase();
            rest = &rest[i + 1..];
        }
    }
    let mut netloc = String::new();
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = after[..end].to_string();
        let open = netloc.contains('[');
        let close = netloc.contains(']');
        if open != close {
            return Err("Invalid IPv6 URL".into());
        }
        if open && close {
            check_bracketed_netloc(&netloc)?;
        }
    }
    Ok(ParsedUrl { scheme, netloc })
}

/// `urllib.parse._check_bracketed_netloc` (mirrors `_hostinfo`'s split).
fn check_bracketed_netloc(netloc: &str) -> Result<(), String> {
    let hostname_and_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    let hostname = match hostname_and_port.split_once('[') {
        Some((before_bracket, bracketed)) => {
            // No data is allowed before a bracket.
            if !before_bracket.is_empty() {
                return Err("Invalid IPv6 URL".into());
            }
            let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            // No data is allowed after the bracket but before the port delimiter.
            if !port.is_empty() && !port.starts_with(':') {
                return Err("Invalid IPv6 URL".into());
            }
            hostname
        }
        None => hostname_and_port.split_once(':').map_or(hostname_and_port, |(h, _)| h),
    };
    check_bracketed_host(hostname)
}

/// `urllib.parse._check_bracketed_host`: `v<hex>.<anything>` (IPvFuture) or
/// what `ipaddress.ip_address` accepts, IPv4 excepted.
fn check_bracketed_host(hostname: &str) -> Result<(), String> {
    if let Some(rest) = hostname.strip_prefix('v') {
        // re.match(r"\Av[a-fA-F0-9]+\..+\Z", hostname)
        let ok = rest.split_once('.').is_some_and(|(ver, tail)| {
            !ver.is_empty() && ver.chars().all(|c| c.is_ascii_hexdigit()) && !tail.is_empty()
        });
        if !ok {
            return Err("IPvFuture address is invalid".into());
        }
        return Ok(());
    }
    if hostname.parse::<std::net::Ipv4Addr>().is_ok() {
        return Err("An IPv4 address cannot be in brackets".into());
    }
    // ipaddress.IPv6Address: an optional `%scope` that is non-empty and has
    // no further `%`.
    let (addr, scope) = match hostname.split_once('%') {
        Some((a, z)) => (a, Some(z)),
        None => (hostname, None),
    };
    let scope_ok = scope.is_none_or(|z| !z.is_empty() && !z.contains('%'));
    if scope_ok && addr.parse::<std::net::Ipv6Addr>().is_ok() {
        Ok(())
    } else {
        Err(format!("'{hostname}' does not appear to be an IPv4 or IPv6 address"))
    }
}

/// browser-use: SecurityWatchdog._is_ip_address (ipaddress + inet_aton forms;
/// NFKC normalization of full-width digits is not applied).
pub fn is_ip_address(host: &str) -> bool {
    let bare = host.trim_matches(|c| c == '[' || c == ']');
    let bare = percent_decode(bare).replace(['\u{3002}', '\u{ff61}'], ".");
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let v6 = bare.split_once('%').map(|(a, _)| a).unwrap_or(&bare);
    if v6.contains(':') && v6.parse::<std::net::Ipv6Addr>().is_ok() {
        return true;
    }
    inet_aton(&bare)
}

fn percent_decode(s: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// glibc `inet_aton`: 1-4 parts, each decimal, `0x` hex or `0` octal, the
/// last part filling the remaining bytes.
fn inet_aton(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    // glibc accepts trailing whitespace after a valid address.
    let s = s.split(|c: char| c.is_ascii_whitespace()).next().unwrap_or("");
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() > 4 {
        return false;
    }
    let mut vals = Vec::new();
    for p in &parts {
        let v = if let Some(h) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            if h.is_empty() {
                Some(0)
            } else {
                u64::from_str_radix(h, 16).ok()
            }
        } else if p.len() > 1 && p.starts_with('0') {
            u64::from_str_radix(&p[1..], 8).ok()
        } else if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
            p.parse::<u64>().ok()
        } else {
            None
        };
        match v {
            Some(v) => vals.push(v),
            None => return false,
        }
    }
    let n = vals.len();
    for v in &vals[..n - 1] {
        if *v > 255 {
            return false;
        }
    }
    let last_max: u64 = match n {
        1 => u32::MAX as u64,
        2 => 0xff_ffff,
        3 => 0xffff,
        _ => 0xff,
    };
    vals[n - 1] <= last_max
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules() {
        for u in [
            "about:blank",
            "chrome://new-tab-page/",
            "chrome://newtab/",
            "chrome://newtab",
            "data:text/html,hi",
            "blob:http://x/1",
            "http://127.0.0.1:8000/a",
            "https://example.com",
        ] {
            assert!(is_url_allowed(u), "{u}");
        }
        for u in [
            "file:///etc/passwd",
            "about:srcdoc",
            "about:newtab",
            "javascript:alert(1)",
            "view-source:http://x",
            "",
            "localhost:8080/x",
            "http://[::1",
        ] {
            assert!(!is_url_allowed(u), "{u}");
        }
    }

    #[test]
    fn hostname_like_python() {
        let h = |u: &str| urlparse(u).unwrap().hostname();
        assert_eq!(h("http://User@Example.COM:80/x"), Some("example.com".into()));
        assert_eq!(h("http://[FE80::1%Zone]:1/"), Some("fe80::1%Zone".into()));
        assert_eq!(h("HTTP://a.b/"), Some("a.b".into()));
        assert_eq!(urlparse("HTTP://a.b/").unwrap().scheme, "http");
        assert_eq!(h("mailto:x@y"), None);
        assert!(urlparse("http://[zz]/").is_err());
    }

    /// Python 3.12's bracket checks (CVE-2025-0938 form), and the vectors
    /// The net package's net::security relies on.
    #[test]
    fn brackets_like_python_312() {
        for bad in [
            "http://[1.2.3.4]/",
            "http://a[::1]/",
            "http://[::1]x/",
            "http://[::1/",
            "http://::1]/",
            "http://a[b]@host/",
            "http://[v1]/",
            "http://[vz.x]/",
            "http://[fe80::1%]/",
            "http://[fe80::1%a%b]/",
        ] {
            assert!(urlparse(bad).is_err(), "{bad}");
        }
        for good in ["http://[::1]:80/", "http://u@[::1]/", "http://[v1f.a:b]/", "http://[fe80::1%eth0]/"] {
            assert!(urlparse(good).is_ok(), "{good}");
        }
        for ok in [
            "about:blank",
            "chrome://newtab/",
            "chrome://new-tab-page",
            "https://example.com/x",
            "http://127.0.0.1:8080/",
            "HTTP://[::1]:80/",
            "chrome://settings",
            "data:text/html,hi",
            "blob:https://a/1",
            "ftp://user:pw@Host/",
            "  https://a/",
            "chrome-error://chromewebdata/",
            "chrome://newtab",
        ] {
            assert!(is_url_allowed(ok), "{ok}");
        }
        for bad in [
            "about:blank#x",
            "about:srcdoc",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://:80/",
            "http://[::1/",
            "http://[1.2.3.4]/",
            "",
        ] {
            assert!(!is_url_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn patterns() {
        let p = UrlPolicy {
            allowed_domains: Some(DomainList::List(vec![
                "*.example.com".into(),
                "https://docs.rs".into(),
                "rust-lang.org".into(),
                "http://*.local/*".into(),
            ])),
            ..Default::default()
        };
        assert!(p.is_url_allowed("https://example.com/"));
        assert!(p.is_url_allowed("https://a.b.example.com/"));
        assert!(!p.is_url_allowed("ftp://a.example.com/"));
        assert!(p.is_url_allowed("https://docs.rs/serde"));
        assert!(p.is_url_allowed("https://www.rust-lang.org/"));
        assert!(p.is_url_allowed("http://x.local/a/b"));
        assert!(!p.is_url_allowed("https://evil.com/"));
        let set = UrlPolicy {
            prohibited_domains: Some(DomainList::Set(["bad.com".to_string()].into())),
            ..Default::default()
        };
        assert!(!set.is_url_allowed("https://www.bad.com/"));
        assert!(set.is_url_allowed("https://good.com/"));
        let ips = UrlPolicy {
            block_ip_addresses: true,
            ..Default::default()
        };
        for u in ["http://127.0.0.1/", "http://2130706433/", "http://0x7f.1/", "http://[::1]/", "http://127.1/"] {
            assert!(!ips.is_url_allowed(u), "{u}");
        }
        assert!(ips.is_url_allowed("http://example.com/"));
    }

    #[test]
    fn fnmatch_like_python() {
        assert!(fnmatch("abc", "a*"));
        assert!(fnmatch("abc", "a?c"));
        assert!(fnmatch("abc", "[ab]bc"));
        assert!(!fnmatch("abc", "[!a]bc"));
        assert!(fnmatch("a.c", "a.c"));
        assert!(!fnmatch("abc", "a.c"));
        assert!(fnmatch("[x", "[x"));
    }
}
