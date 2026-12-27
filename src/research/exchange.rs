//! A question on a Stack Exchange site with its answers and comments. The
//! service offers them to programs at an address of their own; its pages are
//! made for people and are not asked for.

use super::backends::{self, BackendKind};
use super::html;
use serde_json::Value;
use std::time::SystemTime;

const KIND: BackendKind = BackendKind::StackExchange;

/// The fields wanted, as the service writes them down: the question, all its
/// answers and comments, who wrote them and under which licence.
const FIELDS: &str = "%21%29PiAlwRxgCI.Y6sKxmwV9vF94F0FgQ6BXHdzPuXrHzAOE%29inbhpT";
const HOST: &str = "api.stackexchange.com";

/// Where the question of this page is to be had.
pub fn address(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let host = url.host_str()?.trim_start_matches("www.");
    let one = KIND.sites().iter().any(|s| *s == host && host != "stackexchange.com") || host.strip_suffix(".stackexchange.com").is_some_and(|s| !matches!(s, "api" | "chat" | "data"));
    let mut parts = url.path().split('/').filter(|p| !p.is_empty());
    let (kind, id) = (parts.next()?, parts.next()?);
    (one && matches!(kind, "questions" | "q") && id.parse::<u64>().is_ok()).then(|| format!("https://{HOST}/2.3/questions/{id}?site={host}&filter={FIELDS}"))
}

/// Whether it may be asked now. It names pauses itself, and all sessions on
/// this machine keep them, for searches and for questions alike.
pub fn may_ask() -> Result<(), String> {
    backends::with_health(|h| h.available(KIND, SystemTime::now())).map_err(|(rest, why)| format!("Stack Exchange is left alone for {} ({why}). Use another source, or come back to it then.", backends::short_duration(rest)))
}

/// What came back is noted. A refusal is final: there is no other way in.
pub fn answered(status: u16, body: &str) {
    let outcome = backends::classify(KIND, status, body);
    backends::with_health(|h| h.record(KIND, &outcome, backends::asked_rest(KIND, body), SystemTime::now(), backends::random_jitter()));
}

/// The page people read, for an address of the service: it is what results
/// and citations name.
pub fn page(there: &str) -> Option<String> {
    let url = reqwest::Url::parse(there).ok().filter(|u| u.host_str() == Some(HOST))?;
    let id = url.path().rsplit('/').next()?.parse::<u64>().ok()?;
    let site = url.query_pairs().find(|(k, _)| k == "site")?.1.into_owned();
    Some(format!("https://{site}/questions/{id}"))
}

pub fn is_answer(url: &str) -> bool {
    url.split_once("://").is_some_and(|(_, r)| r.starts_with(HOST))
}

/// The title and the posts, each with its place: the accepted answer first,
/// then by votes.
pub fn posts(body: &str) -> Result<(String, Vec<(String, String)>), String> {
    let all: Value = serde_json::from_str(body).map_err(|_| "Stack Exchange answered with something that is no question.".to_string())?;
    let q = &all["items"][0];
    if q.is_null() {
        return Err("There is no such question (any more).".into());
    }
    let day = |v: &Value| v.as_i64().and_then(|s| chrono::DateTime::from_timestamp(s, 0)).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
    let who = |v: &Value| html::unescape(v["owner"]["display_name"].as_str().unwrap_or("somebody"));
    let post = |v: &Value| {
        let licence = v["content_license"].as_str().map(|l| format!(", {l}")).unwrap_or_default();
        let mut text = format!("{} ({}, {} votes{licence}):\n{}", who(v), day(&v["creation_date"]), v["score"], html::extract(v["body"].as_str().unwrap_or(""), None, true).text.trim());
        for c in v["comments"].as_array().into_iter().flatten() {
            text.push_str(&format!("\n- Comment of {}: {}", who(c), html::strip_html(c["body"].as_str().unwrap_or("")).trim()));
        }
        text
    };
    let mut answers: Vec<&Value> = q["answers"].as_array().into_iter().flatten().collect();
    answers.sort_by_key(|a| (a["is_accepted"].as_bool() != Some(true), -a["score"].as_i64().unwrap_or(0)));
    let mut out = vec![("question".to_string(), post(q))];
    for a in answers {
        let taken = if a["is_accepted"].as_bool() == Some(true) { ", accepted by the asker" } else { "" };
        out.push((format!("answer {}{taken}", a["answer_id"]), post(a)));
    }
    Ok((html::unescape(q["title"].as_str().unwrap_or("")), out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_asked_for_where_programs_may_and_read_with_its_answers() {
        let there = address("https://physics.stackexchange.com/questions/197471/can-a-nozzle?noredirect=1").unwrap();
        assert!(there.starts_with("https://api.stackexchange.com/2.3/questions/197471?site=physics.stackexchange.com&filter="), "{there}");
        assert!(is_answer(&there) && address(&there).is_none());
        assert_eq!(page(&there).as_deref(), Some("https://physics.stackexchange.com/questions/197471"));
        assert!(address("https://stackoverflow.com/q/12").is_some());
        for other in ["https://stackoverflow.com/questions/tagged/rust", "https://evil.example/questions/12", "https://stackexchange.com/questions/12", "https://notstackoverflow.com/questions/12"] {
            assert!(address(other).is_none(), "{other}");
        }
        let body = r#"{"items":[{"title":"Why &amp; how","body":"<p>It <em>leaks</em>.</p>","score":3,"creation_date":1435708800,"content_license":"CC BY-SA 3.0","owner":{"display_name":"Ann"},"answers":[
            {"answer_id":7,"body":"<p>No.</p>","score":9,"is_accepted":false},
            {"answer_id":8,"body":"<p>Do this:</p><pre><code>a = 1\nb = 2\n</code></pre>","score":2,"is_accepted":true,"comments":[{"body":"Works","owner":{"display_name":"Bo"}}]}]}]}"#;
        let (title, posts) = posts(body).unwrap();
        assert_eq!(title, "Why & how");
        assert_eq!(posts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["question", "answer 8, accepted by the asker", "answer 7"]);
        assert!(posts[0].1.contains("Ann (2015-07-01, 3 votes, CC BY-SA 3.0)"), "{}", posts[0].1);
        assert!(posts[1].1.contains("a = 1\nb = 2") && posts[1].1.contains("Comment of Bo: Works"), "{}", posts[1].1);
        assert!(super::posts(r#"{"items":[]}"#).is_err() && super::posts("<html>").is_err());
    }
}
