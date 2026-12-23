//! Pages fetched through the shell (`curl`, `wget`, HTTPie, a `python -c`
//! one-liner with `requests`/`urllib`, …) belong in the same fetched-page
//! record as WebFetch's, or a citation of them could never be checked and a
//! failed fetch would look like no fetch at all. This module decides, from
//! a finished Bash command and its output, which literal URLs it fetched,
//! with what HTTP status, and what text came back. Pragmatic by design: the
//! URL must appear literally in the command, and the status is read from
//! what the output shows (status lines, curl/wget error messages, an error
//! page's title) or else from the exit code.

use regex::Regex;
use std::sync::OnceLock;

/// Programs (by basename) that fetch URLs given on their command line.
const FETCHERS: &[&str] = &["curl", "wget", "http", "https", "xh", "xhs", "aria2c", "lynx", "w3m", "links", "elinks"];

/// Interpreters whose inline code fetches when it names an HTTP library.
const INTERPRETERS: &[&str] = &["python", "python3", "node", "deno", "bun", "ruby", "perl", "php", "pwsh", "powershell"];
const HTTP_LIBRARIES: &[&str] = &[
    "requests.", "urllib", "httpx", "urlopen", "fetch(", "axios", "net/http", "open-uri", "uri.open", "lwp::", "file_get_contents",
    "invoke-webrequest", "invoke-restmethod",
];

/// One URL a shell command fetched.
#[derive(Debug, Clone, PartialEq)]
pub struct ShellFetch {
    pub url: String,
    /// How it was fetched, for display: `Bash (curl)`.
    pub via: String,
    pub status: Option<u16>,
    pub ok: bool,
}

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s'"`<>|;)\\]+"#).unwrap())
}

/// The fetching program a command runs, if any (`curl`, `python3`, …).
pub fn fetcher(command: &str) -> Option<String> {
    let lower = command.to_ascii_lowercase();
    let words = lower.split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '`' | '$' | '{' | '}'));
    let mut interpreter = None;
    for word in words {
        if word.contains("://") {
            continue;
        }
        let base = word.trim_matches(|c| c == '"' || c == '\'').rsplit('/').next().unwrap_or("");
        if FETCHERS.contains(&base) || matches!(base, "invoke-webrequest" | "iwr" | "invoke-restmethod" | "irm") {
            return Some(base.to_string());
        }
        let stem = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        if interpreter.is_none() && (INTERPRETERS.contains(&base) || INTERPRETERS.contains(&stem)) {
            interpreter = Some(base.to_string());
        }
    }
    interpreter.filter(|_| HTTP_LIBRARIES.iter().any(|lib| lower.contains(lib)))
}

/// Literal http(s) URLs in a command, in order, without duplicates.
pub fn urls_in_command(command: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in url_re().find_iter(command) {
        let url = m.as_str().split("&&").next().unwrap_or("").trim_end_matches(['.', ',', ':', ']', '}', '&']).to_string();
        // A URL with shell expansion in it is not the one fetched.
        if url.contains('$') || url.len() < 10 {
            continue;
        }
        if !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

/// The final HTTP status the output shows, if any.
pub fn status_in_output(command: &str, stdout: &str, stderr: &str) -> Option<u16> {
    static STATUS_LINE: OnceLock<Regex> = OnceLock::new();
    static CURL_ERROR: OnceLock<Regex> = OnceLock::new();
    static WGET: OnceLock<Regex> = OnceLock::new();
    static TRAILING: OnceLock<Regex> = OnceLock::new();
    let status_line = STATUS_LINE.get_or_init(|| Regex::new(r"(?m)^[<>*]?\s*HTTP/[0-9.]+\s+([1-5][0-9]{2})\b").unwrap());
    let curl_error = CURL_ERROR.get_or_init(|| Regex::new(r"returned error:\s*([1-5][0-9]{2})").unwrap());
    let wget = WGET.get_or_init(|| Regex::new(r"(?:awaiting response\.\.\.\s*|ERROR\s+)([1-5][0-9]{2})\b").unwrap());
    let trailing = TRAILING.get_or_init(|| Regex::new(r"(?:^|\s)([1-5][0-9]{2})\s*$").unwrap());
    let both = format!("{stdout}\n{stderr}");
    let last = |re: &Regex| re.captures_iter(&both).last().and_then(|c| c[1].parse::<u16>().ok());
    if let Some(code) = last(curl_error).or_else(|| last(status_line)).or_else(|| last(wget)) {
        return Some(code);
    }
    // `curl -w '%{http_code}'` prints the code last.
    if command.contains("%{http_code}") || command.contains("%{response_code}") {
        return trailing.captures(stdout.trim_end()).and_then(|c| c[1].parse().ok());
    }
    None
}

/// An error page served without a visible status: its title says so.
fn looks_like_error_page(stdout: &str) -> Option<u16> {
    static TITLE: OnceLock<Regex> = OnceLock::new();
    let title = TITLE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>([^<]{0,200})</title>").unwrap());
    let head: String = stdout.chars().take(20_000).collect();
    let text = title.captures(&head)?.get(1)?.as_str().to_ascii_lowercase();
    if text.contains("404") || text.contains("not found") {
        Some(404)
    } else if text.contains("410") || text.contains("gone") && text.len() < 40 {
        Some(410)
    } else {
        None
    }
}

/// What a finished command fetched: one entry per literal URL when the
/// command runs a fetcher, else nothing. `exit_code` is `None` when the
/// command did not finish (timed out).
pub fn analyze(command: &str, stdout: &str, stderr: &str, exit_code: Option<i32>) -> Vec<ShellFetch> {
    let Some(program) = fetcher(command) else {
        return Vec::new();
    };
    let urls = urls_in_command(command);
    if urls.is_empty() {
        return Vec::new();
    }
    // With several URLs the output cannot be split between them: a status is
    // only attributed to a lone URL.
    let status = if urls.len() == 1 {
        status_in_output(command, stdout, stderr).or_else(|| looks_like_error_page(stdout))
    } else {
        None
    };
    let ok = exit_code == Some(0) && status.map(|s| s < 400).unwrap_or(true);
    urls.into_iter()
        .map(|url| ShellFetch { url, via: format!("Bash ({program})"), status, ok })
        .collect()
}

/// Readable text of fetched markup for quote checks: CDATA unwrapped, tags
/// removed and character references decoded (twice, for feeds that escape
/// their HTML content).
pub fn readable_text(raw: &str) -> String {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let tag = TAG.get_or_init(|| Regex::new(r"</?[A-Za-z!?][^<>]{0,2000}>").unwrap());
    if !raw.contains('<') && !raw.contains('&') {
        return raw.to_string();
    }
    let mut text = raw.replace("<![CDATA[", " ").replace("]]>", " ");
    for _ in 0..2 {
        text = tag.replace_all(&text, " ").into_owned();
        text = super::html::unescape(&text);
    }
    tag.replace_all(&text, " ").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_fetching_commands_and_their_literal_urls() {
        assert_eq!(fetcher("curl -sL https://x.example/a | head"), Some("curl".into()));
        assert_eq!(fetcher("cd /tmp && /usr/bin/wget -qO- 'https://x.example/'"), Some("wget".into()));
        assert_eq!(fetcher("http GET https://api.example/v1"), Some("http".into()));
        assert_eq!(fetcher("python3 -c \"import requests; print(requests.get('https://x.example').text)\""), Some("python3".into()));
        assert_eq!(fetcher("node -e \"fetch('https://x.example').then(r=>r.text()).then(console.log)\""), Some("node".into()));
        assert_eq!(fetcher("git clone https://github.com/a/b"), None, "not a page fetch");
        assert_eq!(fetcher("python3 script.py https://x.example"), None, "no HTTP library named");
        assert_eq!(fetcher("echo curling is a sport"), None);
        assert_eq!(
            urls_in_command("curl -s \"https://blog.example/feed.xml\" -o - && curl https://blog.example/feed.xml; curl $BASE/x"),
            vec!["https://blog.example/feed.xml"]
        );
        assert_eq!(urls_in_command("curl 'https://a.example/x?q=1&b=2'"), vec!["https://a.example/x?q=1&b=2"]);
        assert_eq!(urls_in_command("curl -s https://a.example/x&&echo done"), vec!["https://a.example/x"]);
    }

    #[test]
    fn reads_the_status_the_output_shows() {
        let fetched = analyze("curl -si https://b.example/2026-11-12/post/", "HTTP/2 404 \r\ncontent-type: text/html\r\n\r\nnope", "", Some(0));
        assert_eq!(fetched, vec![ShellFetch { url: "https://b.example/2026-11-12/post/".into(), via: "Bash (curl)".into(), status: Some(404), ok: false }]);
        // Redirects: the last status line wins.
        let f = analyze("curl -sIL https://b.example/old", "HTTP/1.1 301 Moved\nlocation: /new\n\nHTTP/1.1 200 OK\n", "", Some(0));
        assert_eq!((f[0].status, f[0].ok), (Some(200), true));
        let f = analyze("curl -fsS https://b.example/x", "", "curl: (22) The requested URL returned error: 404", Some(22));
        assert_eq!((f[0].status, f[0].ok), (Some(404), false));
        let f = analyze("wget -O page.html https://b.example/x", "", "HTTP request sent, awaiting response... 404 Not Found\n2026-12-23 ERROR 404: Not Found.", Some(8));
        assert_eq!((f[0].status, f[0].ok), (Some(404), false));
        let f = analyze("curl -s -o /dev/null -w '%{http_code}' https://b.example/x", "404", "", Some(0));
        assert_eq!((f[0].status, f[0].ok), (Some(404), false));
        // An error page with no visible status.
        let f = analyze("curl -s https://b.example/x", "<html><head><title>Page not found</title></head></html>", "", Some(0));
        assert_eq!((f[0].status, f[0].ok), (Some(404), false));
        let f = analyze("curl -s https://b.example/feed.xml", "<rss><channel><title>Blog</title></channel></rss>", "", Some(0));
        assert_eq!((f[0].status, f[0].ok), (None, true));
        let f = analyze("curl -s https://unreachable.example/", "", "curl: (6) Could not resolve host", Some(6));
        assert_eq!((f[0].status, f[0].ok), (None, false));
        // Two URLs share one output: no status is attributed.
        let f = analyze("curl -s https://a.example/1 https://a.example/2", "HTTP/1.1 404", "", Some(0));
        assert_eq!(f.iter().map(|x| x.status).collect::<Vec<_>>(), vec![None, None]);
        assert!(analyze("ls -la", "x", "", Some(0)).is_empty());
    }

    #[test]
    fn readable_text_unwraps_feeds() {
        let feed = "<entry><content type=\"html\">&lt;p&gt;Let chains are &lt;em&gt;now stable&lt;/em&gt; in &amp;quot;if&amp;quot;.&lt;/p&gt;</content></entry><x><![CDATA[<b>Bold</b> move]]></x>";
        let text = readable_text(feed);
        assert!(super::super::citations::quote_in_text("Let chains are now stable in \"if\"", &text), "{text}");
        assert!(super::super::citations::quote_in_text("Bold move", &text), "{text}");
        assert_eq!(readable_text("plain"), "plain");
    }
}
