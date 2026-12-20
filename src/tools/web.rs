//! WebFetch and WebSearch tools.

use super::{truncate_text, ToolContext, ToolOutcome};
use regex::Regex;
use serde_json::Value;
use std::time::Duration;

fn html_unescape(text: &str) -> String {
    let mut out = text
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ");
    // Numeric entities such as &#8217;
    if let Ok(re) = Regex::new(r"&#x?([0-9a-fA-F]+);") {
        out = re
            .replace_all(&out, |caps: &regex::Captures| {
                let raw = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                let code = if raw.starts_with('x') || raw.starts_with('X') {
                    u32::from_str_radix(&raw[1..], 16).ok()
                } else if caps.get(0).map(|m| m.as_str().starts_with("&#x")).unwrap_or(false) {
                    u32::from_str_radix(raw, 16).ok()
                } else {
                    raw.parse::<u32>().ok()
                };
                code.and_then(char::from_u32).map(|c| c.to_string()).unwrap_or_default()
            })
            .to_string();
    }
    out
}

fn strip_html(input: &str) -> String {
    let mut text = input.to_string();
    for pattern in [
        r"(?is)<script\b[^>]*>.*?</script>",
        r"(?is)<style\b[^>]*>.*?</style>",
        r"(?is)<noscript\b[^>]*>.*?</noscript>",
        r"(?is)<!--.*?-->",
    ] {
        if let Ok(re) = Regex::new(pattern) {
            text = re.replace_all(&text, " ").to_string();
        }
    }
    let text = Regex::new(r"(?s)<[^>]+>")
        .map(|re| re.replace_all(&text, " ").to_string())
        .unwrap_or(text);
    let text = html_unescape(&text);
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            if !lines.last().map(|l| l.is_empty()).unwrap_or(true) {
                lines.push(String::new());
            }
        } else {
            lines.push(collapsed);
        }
    }
    while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines.join("\n")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(value) = u8::from_str_radix(hex, 16) {
                    out.push(value);
                    i += 3;
                    continue;
                }
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn encode_query(input: &str) -> String {
    let mut out = String::new();
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*byte as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn normalize_result_url(raw: &str) -> String {
    let decoded = html_unescape(raw);
    let decoded = if decoded.starts_with("//") {
        format!("https:{decoded}")
    } else {
        decoded
    };
    if let Some(pos) = decoded.find("uddg=") {
        let rest = &decoded[pos + 5..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        return percent_decode(encoded);
    }
    decoded
}

fn parse_search_results(html: &str) -> Vec<(String, String, String)> {
    let mut results: Vec<(String, String, String)> = Vec::new();
    let link_re = Regex::new(
        r#"(?is)<a[^>]*class=["'][^"']*(?:result__a|result-link)[^"']*["'][^>]*href=["']([^"']+)["'][^>]*>(.*?)</a>"#,
    )
    .ok();
    let reverse_re = Regex::new(
        r#"(?is)<a[^>]*href=["']([^"']+)["'][^>]*class=["'][^"']*(?:result__a|result-link)[^"']*["'][^>]*>(.*?)</a>"#,
    )
    .ok();
    let snippet_re = Regex::new(
        r#"(?is)<(?:a|td|div)[^>]*class=["'][^"']*(?:result__snippet|result-snippet)[^"']*["'][^>]*>(.*?)</(?:a|td|div)>"#,
    )
    .ok();
    let snippets: Vec<String> = snippet_re
        .as_ref()
        .map(|re| {
            re.captures_iter(html)
                .map(|caps| {
                    strip_html(caps.get(1).map(|m| m.as_str()).unwrap_or(""))
                        .replace('\n', " ")
                        .trim()
                        .to_string()
                })
                .collect()
        })
        .unwrap_or_default();
    let mut links: Vec<(String, String)> = Vec::new();
    for re in [link_re, reverse_re].into_iter().flatten() {
        for caps in re.captures_iter(html) {
            let url = normalize_result_url(caps.get(1).map(|m| m.as_str()).unwrap_or(""));
            let title = strip_html(caps.get(2).map(|m| m.as_str()).unwrap_or(""))
                .replace('\n', " ")
                .trim()
                .to_string();
            if url.starts_with("http") && !title.is_empty() {
                links.push((url, title));
            }
        }
        if !links.is_empty() {
            break;
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (i, (url, title)) in links.into_iter().enumerate() {
        if !seen.insert(url.clone()) {
            continue;
        }
        let snippet = snippets.get(i).cloned().unwrap_or_default();
        results.push((title, url, snippet));
        if results.len() >= 8 {
            break;
        }
    }
    results
}

fn shorten(text: &str, max: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() > max {
        format!("{}…", clean.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        clean
    }
}

fn strip_cdata(text: &str) -> String {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("<![CDATA[") {
        if let Some(inner) = rest.strip_suffix("]]>") {
            return inner.to_string();
        }
    }
    trimmed.to_string()
}

fn parse_bing_rss(xml: &str) -> Vec<(String, String, String)> {
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let Ok(item_re) = Regex::new(r"(?is)<item>(.*?)</item>") else {
        return results;
    };
    let field = |block: &str, tag: &str| -> String {
        let pattern = format!(r"(?is)<{tag}>(.*?)</{tag}>");
        Regex::new(&pattern)
            .ok()
            .and_then(|re| re.captures(block))
            .map(|caps| caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string())
            .unwrap_or_default()
    };
    for caps in item_re.captures_iter(xml) {
        let block = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let title = strip_html(&strip_html(&strip_cdata(&field(block, "title"))))
            .replace('\n', " ")
            .trim()
            .to_string();
        let link = strip_cdata(&field(block, "link")).trim().to_string();
        let snippet = strip_html(&strip_html(&strip_cdata(&field(block, "description"))))
            .replace('\n', " ")
            .trim()
            .to_string();
        if title.is_empty() || !link.starts_with("http") || !seen.insert(link.clone()) {
            continue;
        }
        results.push((title, link, shorten(&snippet, 320)));
        if results.len() >= 8 {
            break;
        }
    }
    results
}

fn parse_arxiv_atom(xml: &str) -> Vec<(String, String, String)> {
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let Ok(entry_re) = Regex::new(r"(?is)<entry>(.*?)</entry>") else {
        return results;
    };
    let field = |block: &str, tag: &str| -> String {
        let pattern = format!(r"(?is)<{tag}[^>]*>(.*?)</{tag}>");
        Regex::new(&pattern)
            .ok()
            .and_then(|re| re.captures(block))
            .map(|caps| caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string())
            .unwrap_or_default()
    };
    for caps in entry_re.captures_iter(xml) {
        let block = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let title = strip_html(&field(block, "title"))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let link = field(block, "id").trim().to_string();
        let summary = strip_html(&field(block, "summary"))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if title.is_empty() || !link.starts_with("http") || !seen.insert(link.clone()) {
            continue;
        }
        results.push((title, link, shorten(&summary, 320)));
        if results.len() >= 5 {
            break;
        }
    }
    results
}

fn looks_research_query(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    [
        "arxiv", "paper", "papers", "research", "study", "survey", "benchmark", "journal",
        "citation", "literature", "llm", "transformer", "dataset", "model",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn host_of(url: &str) -> String {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let host = without_scheme.split('/').next().unwrap_or("").to_ascii_lowercase();
    host.split(':').next().unwrap_or("").to_string()
}

fn domain_matches(host: &str, domain: &str) -> bool {
    let domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    if domain.is_empty() {
        return false;
    }
    host == domain || host.ends_with(&format!(".{domain}")) || host.contains(&domain)
}

fn apply_domain_filters(
    results: Vec<(String, String, String)>,
    allowed: &[String],
    blocked: &[String],
) -> Vec<(String, String, String)> {
    results
        .into_iter()
        .filter(|(_, url, _)| {
            let host = host_of(url);
            if !blocked.is_empty() && blocked.iter().any(|d| domain_matches(&host, d)) {
                return false;
            }
            if !allowed.is_empty() && !allowed.iter().any(|d| domain_matches(&host, d)) {
                return false;
            }
            true
        })
        .collect()
}

fn merge_results(
    results: &mut Vec<(String, String, String)>,
    extra: Vec<(String, String, String)>,
    limit: usize,
) {
    let mut seen: std::collections::HashSet<String> =
        results.iter().map(|(_, url, _)| url.clone()).collect();
    for item in extra {
        if results.len() >= limit {
            break;
        }
        if seen.insert(item.1.clone()) {
            results.push(item);
        }
    }
}

fn format_search_output(query: &str, results: &[(String, String, String)]) -> String {
    let mut out = format!("Search results for: {query}\n\n");
    for (i, (title, link, snippet)) in results.iter().enumerate() {
        out.push_str(&format!("{}. {title}\n   {link}\n", i + 1));
        if !snippet.is_empty() {
            out.push_str(&format!("   {snippet}\n"));
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

async fn fetch_bing_rss(
    client: &reqwest::Client,
    query: &str,
) -> Result<Vec<(String, String, String)>, String> {
    let encoded = encode_query(query);
    let url = format!("https://www.bing.com/search?format=rss&q={encoded}&setlang=en-us&cc=US");
    let response = client
        .get(&url)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("Bing HTTP {}", response.status().as_u16()));
    }
    let xml = response.text().await.map_err(|err| err.to_string())?;
    Ok(parse_bing_rss(&xml))
}

async fn fetch_arxiv(
    client: &reqwest::Client,
    query: &str,
) -> Result<Vec<(String, String, String)>, String> {
    let encoded = encode_query(query);
    let url = format!(
        "https://export.arxiv.org/api/query?search_query=all:{encoded}&start=0&max_results=5&sortBy=relevance"
    );
    let response = client
        .get(&url)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("arXiv HTTP {}", response.status().as_u16()));
    }
    let xml = response.text().await.map_err(|err| err.to_string())?;
    Ok(parse_arxiv_atom(&xml))
}

pub async fn web_fetch(_ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(url) = input.get("url").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("WebFetch requires 'url'.");
    };
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return ToolOutcome::err("WebFetch only supports http:// and https:// URLs.");
    }
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(40))
        .user_agent(format!("Meccha/{}", crate::config::VERSION))
        .build()
    {
        Ok(c) => c,
        Err(err) => return ToolOutcome::err(format!("Cannot build HTTP client: {err}")),
    };
    let response = match client.get(url).send().await {
        Ok(r) => r,
        Err(err) => return ToolOutcome::err(format!("WebFetch request failed: {err}")),
    };
    let status = response.status();
    if !status.is_success() {
        return ToolOutcome::err(format!("WebFetch failed with HTTP {}.", status.as_u16()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let final_url = response.url().to_string();
    let body = match response.text().await {
        Ok(t) => t,
        Err(err) => return ToolOutcome::err(format!("Cannot read response body: {err}")),
    };
    let is_html = content_type.contains("html")
        || body.trim_start().to_ascii_lowercase().starts_with("<!doctype html")
        || body.trim_start().to_ascii_lowercase().starts_with("<html");
    let title = if is_html {
        Regex::new(r"(?is)<title[^>]*>(.*?)</title>")
            .ok()
            .and_then(|re| re.captures(&body))
            .map(|caps| strip_html(caps.get(1).map(|m| m.as_str()).unwrap_or("")))
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|t| !t.is_empty())
    } else {
        None
    };
    let text = if is_html { strip_html(&body) } else { body };
    let max_chars = 20_000usize;
    let truncated = text.chars().count() > max_chars;
    let preview = truncate_text(text.trim(), max_chars);
    let prompt = input.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
    let title_line = title
        .map(|t| format!("Title: {t}\n"))
        .unwrap_or_default();
    ToolOutcome::ok(format!(
        "URL: {final_url}\nContent-Type: {content_type}\n{title_line}Prompt: {prompt}\n\n{preview}{}",
        if truncated { "\n\n[page text truncated]" } else { "" }
    ))
}

pub async fn web_search(_ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(query) = input.get("query").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("WebSearch requires 'query'.");
    };
    let allowed: Vec<String> = input
        .get("allowed_domains")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let blocked: Vec<String> = input
        .get("blocked_domains")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    if !allowed.is_empty() && !blocked.is_empty() {
        return ToolOutcome::err("WebSearch: allowed_domains and blocked_domains cannot be combined.");
    }
    let mut full_query = query.trim().to_string();
    if !allowed.is_empty() {
        full_query.push_str(" (");
        full_query.push_str(
            &allowed
                .iter()
                .map(|d| format!("site:{d}"))
                .collect::<Vec<_>>()
                .join(" OR "),
        );
        full_query.push(')');
    }
    for domain in &blocked {
        full_query.push_str(&format!(" -site:{domain}"));
    }
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36")
        .build()
    {
        Ok(c) => c,
        Err(err) => return ToolOutcome::err(format!("Cannot build HTTP client: {err}")),
    };
    let encoded = encode_query(&full_query);
    let ddg_urls = [
        format!("https://html.duckduckgo.com/html/?q={encoded}"),
        format!("https://lite.duckduckgo.com/lite/?q={encoded}"),
    ];
    let mut last_error = String::new();
    let mut results: Vec<(String, String, String)> = Vec::new();
    for url in ddg_urls {
        match client.get(&url).timeout(Duration::from_secs(8)).send().await {
            Ok(response) if response.status().is_success() => {
                if let Ok(html) = response.text().await {
                    let parsed = parse_search_results(&html);
                    if !parsed.is_empty() {
                        results = parsed;
                        break;
                    }
                }
            }
            Ok(response) => last_error = format!("DuckDuckGo HTTP {}", response.status().as_u16()),
            Err(err) => last_error = format!("DuckDuckGo: {err}"),
        }
    }
    let research = looks_research_query(query);
    if results.is_empty() && research {
        match fetch_arxiv(&client, &full_query).await {
            Ok(parsed) if !parsed.is_empty() => results = parsed,
            Ok(_) => {}
            Err(err) => last_error = format!("arXiv: {err}"),
        }
    }
    if results.is_empty() || (research && results.len() < 5) {
        match fetch_bing_rss(&client, &full_query).await {
            Ok(parsed) if !parsed.is_empty() => merge_results(&mut results, parsed, 8),
            Ok(_) => {}
            Err(err) => {
                if last_error.is_empty() {
                    last_error = format!("Bing: {err}");
                }
            }
        }
    }
    if results.is_empty() && research {
        if let Ok(parsed) = fetch_arxiv(&client, &full_query).await {
            results = parsed;
        }
    }
    let results = apply_domain_filters(results, &allowed, &blocked);
    let results: Vec<_> = results.into_iter().take(8).collect();
    if results.is_empty() {
        return ToolOutcome::err(format!(
            "WebSearch returned no matching results{}. Try a simpler query or WebFetch a known URL.",
            if last_error.is_empty() { String::new() } else { format!(" ({last_error})") }
        ));
    }
    ToolOutcome::ok(format_search_output(query, &results))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_scripts_and_tags() {
        let html = "<html><head><style>x{}</style><script>alert(1)</script></head><body><h1>Hello &amp; bye</h1><p>One <b>two</b></p></body></html>";
        let text = strip_html(html);
        assert!(text.contains("Hello & bye"));
        assert!(text.contains("One two"));
        assert!(!text.contains("alert"));
    }

    #[test]
    fn parses_search_result_links_and_snippets() {
        let html = r#"<a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa%3Fx%3D1&rut=abc">Example <b>Title</b></a><a class="result__snippet">A snippet here</a>"#;
        let results = parse_search_results(html);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, "Example Title");
        assert_eq!(results[0].1, "https://example.com/a?x=1");
        assert_eq!(results[0].2, "A snippet here");
    }

    #[test]
    fn parses_bing_rss_items() {
        let xml = r#"<?xml version="1.0"?><rss><channel><item><title>Rust &amp; Cargo</title><link>https://example.com/rust</link><description>Learn &lt;b&gt;Rust&lt;/b&gt; today</description></item><item><title><![CDATA[Second Result]]></title><link>https://example.org/two</link><description><![CDATA[A second snippet]]></description></item></channel></rss>"#;
        let results = parse_bing_rss(xml);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "Rust & Cargo");
        assert_eq!(results[0].1, "https://example.com/rust");
        assert_eq!(results[0].2, "Learn Rust today");
        assert_eq!(results[1].0, "Second Result");
        assert_eq!(results[1].1, "https://example.org/two");
    }

    #[test]
    fn parses_arxiv_atom_entries() {
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><title>NoLiMa: Long-Context
Evaluation</title><id>http://arxiv.org/abs/2502.05167v1</id><summary>We test long context models.</summary></entry></feed>"#;
        let results = parse_arxiv_atom(xml);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, "NoLiMa: Long-Context Evaluation");
        assert_eq!(results[0].1, "http://arxiv.org/abs/2502.05167v1");
        assert!(results[0].2.contains("long context"));
    }

    #[test]
    fn domain_filters_apply() {
        let results = vec![
            ("A".to_string(), "https://docs.rs/foo".to_string(), String::new()),
            ("B".to_string(), "https://example.com/bar".to_string(), String::new()),
        ];
        let blocked = vec!["example.com".to_string()];
        let filtered = apply_domain_filters(results.clone(), &[], &blocked);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "A");
        let allowed = vec!["example.com".to_string()];
        let filtered = apply_domain_filters(results, &allowed, &[]);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "B");
    }
}
