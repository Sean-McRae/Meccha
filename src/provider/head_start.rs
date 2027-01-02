//! The next request of the work, on its way before it is whole.
//!
//! Every request says the whole talk again, and what it begins with is known
//! as soon as the one before has gone out: all of that one. On a slow line,
//! and far away, sending it is most of the wait for the next word. So it goes
//! ahead while the model still writes, and only the reply and what the tools
//! brought have to follow. What went ahead is compared with the request when
//! that is whole; where it differs, the request goes out as ever.
//!
//! No server begins before a request is whole, so nothing is asked and
//! nothing is paid for by this. One that does not take a request in two parts
//! says so, and after a few times it is left be.

use super::CACHE_MARK;
use bytes::Bytes;
use futures_util::FutureExt as _;
use reqwest::header::HeaderMap;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::oneshot;

/// Less than this is on its way in no time.
const WORTH: usize = 32 * 1024;
/// So long it is held. Most servers and gateways close a request that stands
/// still after a minute.
const HELD: Duration = Duration::from_secs(40);
/// So often in vain, one after the other, and it is not tried any more.
const IN_VAIN: u32 = 3;
/// A server that never answered such a request is given so long at least:
/// some wait for an end that they do not see.
const FIRST_TIME: Duration = Duration::from_secs(10);
const PIECE: usize = 32 * 1024;
/// What is large and stays as it is from one request to the next. All else
/// is small and may change, and comes after the messages.
const STAYS: [&str; 2] = ["tools", "system"];

type Answer = reqwest::Result<reqwest::Response>;

/// The body as it is sent, and how much of it the next one most likely begins
/// with. A message with a mark for the cache may lose it in the next request.
pub fn written(body: &Value) -> serde_json::Result<(Vec<u8>, usize)> {
    let (Some(fields), Some(messages)) = (body.as_object(), body["messages"].as_array()) else {
        return Ok((serde_json::to_vec(body)?, 0));
    };
    let mut all = vec![b'{'];
    for (key, value) in fields.iter().filter(|(key, _)| STAYS.contains(&key.as_str())) {
        serde_json::to_writer(&mut all, key)?;
        all.push(b':');
        serde_json::to_writer(&mut all, value)?;
        all.push(b',');
    }
    all.extend_from_slice(b"\"messages\":[");
    let mut same = None;
    for (nth, message) in messages.iter().enumerate() {
        if nth > 0 {
            all.push(b',');
        }
        let marked = message["content"].as_array().is_some_and(|content| content.iter().any(|block| block.get(CACHE_MARK).is_some()));
        if marked && same.is_none() {
            same = Some(all.len());
        }
        serde_json::to_writer(&mut all, message)?;
    }
    let same = same.unwrap_or(all.len());
    all.push(b']');
    for (key, value) in fields.iter().filter(|(key, _)| key.as_str() != "messages" && !STAYS.contains(&key.as_str())) {
        all.push(b',');
        serde_json::to_writer(&mut all, key)?;
        all.push(b':');
        serde_json::to_writer(&mut all, value)?;
    }
    all.push(b'}');
    Ok((all, same))
}

/// A body whose second part comes when it is known.
struct InTwo {
    now: Bytes,
    rest: Option<oneshot::Receiver<Bytes>>,
}

impl http_body::Body for InTwo {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.now.is_empty() {
            let Some(rest) = this.rest.as_mut() else { return Poll::Ready(None) };
            let came = std::task::ready!(Pin::new(rest).poll(cx));
            this.rest = None;
            match came {
                Ok(rest) => this.now = rest,
                // Given up: it must not look as if it were whole.
                Err(_) => return Poll::Ready(Some(Err(std::io::Error::other("the request is not needed any more")))),
            }
        }
        let take = this.now.len().min(PIECE);
        if take == 0 {
            return Poll::Ready(None);
        }
        Poll::Ready(Some(Ok(http_body::Frame::data(this.now.split_to(take)))))
    }
}

/// A request of which the first part is on its way. Dropped, it is given up.
pub struct HeadStart {
    url: String,
    headers: HeaderMap,
    first: Bytes,
    rest: Option<oneshot::Sender<Bytes>>,
    used: Arc<AtomicBool>,
    /// None when it was held for too long.
    task: tokio::task::JoinHandle<Option<Answer>>,
    /// How long the request before it waited.
    waited: Duration,
}

impl Drop for HeadStart {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HeadStart {
    /// How much of the request went ahead.
    pub fn sent(&self) -> usize {
        self.first.len()
    }

    async fn go_on(mut self, rest: Bytes) -> Option<Answer> {
        self.used.store(true, Ordering::SeqCst);
        self.rest.take()?.send(rest).ok()?;
        (&mut self.task).await.ok().flatten()
    }
}

/// The one of a session's work, and what came of those before.
#[derive(Default)]
pub struct HeadStarts {
    now: Mutex<Option<HeadStart>>,
    in_vain: AtomicU32,
    /// This server has answered one.
    known: AtomicBool,
    /// For tests: also to a server on this machine.
    pub anywhere: AtomicBool,
}

fn on_this_machine(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else { return true };
    let host = url.host_str().unwrap_or("localhost").trim_matches(|c: char| c == '[' || c == ']');
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// What a server says that does not take a request in two parts. What it
/// says of any other request (too many, no right to it) is an answer.
fn refuses(status: u16) -> bool {
    matches!(status, 300..=399 | 400 | 404 | 405 | 408 | 411 | 413 | 415 | 422 | 500 | 501 | 502)
}

impl HeadStarts {
    /// Whether there is anything to gain by it at the server of `url`.
    pub fn helps(&self, url: &str) -> bool {
        self.in_vain.load(Ordering::SeqCst) < IN_VAIN && (self.anywhere.load(Ordering::SeqCst) || !on_this_machine(url))
    }

    /// Send ahead what the next request begins with. `waited`: how long this
    /// one waited for its answer to begin.
    pub fn begin(&self, client: &reqwest::Client, url: &str, headers: &HeaderMap, first: Bytes, waited: Duration) {
        if first.len() < WORTH || self.in_vain.load(Ordering::SeqCst) >= IN_VAIN {
            return;
        }
        let (rest, comes) = oneshot::channel();
        let body = reqwest::Body::wrap(InTwo { now: first.clone(), rest: Some(comes) });
        let sending = client.post(url).headers(headers.clone()).body(body).send();
        let used = Arc::new(AtomicBool::new(false));
        let is_used = used.clone();
        let task = tokio::spawn(async move {
            tokio::pin!(sending);
            tokio::select! {
                answer = &mut sending => return Some(answer),
                _ = tokio::time::sleep(HELD) => {}
            }
            if !is_used.load(Ordering::SeqCst) {
                return None;
            }
            Some(sending.await)
        });
        let start = HeadStart { url: url.to_string(), headers: headers.clone(), first, rest: Some(rest), used, task, waited };
        *self.now.lock().unwrap() = Some(start);
    }

    /// What went ahead of this request, if it still stands. Else it is given
    /// up: it is never needed after this one.
    pub fn take(&self, url: &str, headers: &HeaderMap, whole: &[u8]) -> Option<HeadStart> {
        let mut start = self.now.lock().unwrap().take()?;
        // An answer to half a request is none.
        let over = (&mut start.task).now_or_never();
        if over.is_none() && start.url == url && start.headers == *headers && whole.starts_with(&start.first) {
            return Some(start);
        }
        if !matches!(over, Some(Ok(None))) {
            self.in_vain.fetch_add(1, Ordering::SeqCst);
        }
        None
    }

    /// The answer when the `rest` has followed. None where the request has to
    /// go out as ever.
    pub async fn finish(&self, start: HeadStart, rest: Bytes) -> Option<reqwest::Response> {
        let limit = (!self.known.load(Ordering::SeqCst)).then(|| (start.waited * 4).max(FIRST_TIME));
        let answer = match limit {
            Some(limit) => tokio::time::timeout(limit, start.go_on(rest)).await.ok().flatten(),
            None => start.go_on(rest).await,
        };
        let answer = answer.and_then(Result::ok).filter(|answer| !refuses(answer.status().as_u16()));
        match &answer {
            Some(answer) => {
                self.known.fetch_or(answer.status().is_success(), Ordering::SeqCst);
                self.in_vain.store(0, Ordering::SeqCst);
            }
            None => {
                self.in_vain.fetch_add(1, Ordering::SeqCst);
            }
        }
        answer
    }

    /// No request follows soon.
    pub fn let_go(&self) {
        drop(self.now.lock().unwrap().take());
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// What a server got: how much of a request was there when its first
    /// part had come, whether it came in parts, and all of it.
    #[derive(Default)]
    struct Got {
        begun: AtomicU32,
        whole: Mutex<Vec<(bool, Value)>>,
    }

    /// The body when all of it is there.
    fn body_of(got: &[u8]) -> Option<(bool, Vec<u8>)> {
        let at = got.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
        let head = String::from_utf8_lossy(&got[..at]).to_ascii_lowercase();
        let mut rest = &got[at..];
        if !head.contains("transfer-encoding: chunked") {
            let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:"))?.trim().parse().ok()?;
            return (rest.len() >= len).then(|| (false, rest[..len].to_vec()));
        }
        let mut body = Vec::new();
        loop {
            let end = rest.windows(2).position(|w| w == b"\r\n")?;
            let size = usize::from_str_radix(std::str::from_utf8(&rest[..end]).ok()?, 16).ok()?;
            let piece = rest.get(end + 2..end + 2 + size)?;
            rest = rest.get(end + 4 + size..)?;
            if size == 0 {
                return Some((true, body));
            }
            body.extend_from_slice(piece);
        }
    }

    /// Answers each request with a call. `takes`: also one in parts.
    async fn server(takes: bool) -> (String, Arc<Got>) {
        let listener = crate::mock_server::listener();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Got::default());
        let got = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let got = got.clone();
                tokio::spawn(async move {
                    let (mut all, mut piece, mut counted) = (Vec::new(), vec![0u8; 64 * 1024], false);
                    loop {
                        let Ok(n @ 1..) = stream.read(&mut piece).await else { return };
                        all.extend_from_slice(&piece[..n]);
                        let parts = String::from_utf8_lossy(&all[..all.len().min(2_000)]).to_ascii_lowercase().contains("transfer-encoding: chunked");
                        if parts && !takes {
                            let _ = stream.write_all(b"HTTP/1.1 411 Length Required\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
                            return;
                        }
                        if parts && !counted && all.len() > WORTH {
                            counted = true;
                            got.begun.fetch_add(1, Ordering::SeqCst);
                        }
                        let Some((parts, body)) = body_of(&all) else { continue };
                        got.whole.lock().unwrap().push((parts, serde_json::from_slice(&body).unwrap()));
                        (all, counted) = (Vec::new(), false);
                        let events = [
                            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t1", "name": "Look", "input": {}}}),
                            json!({"type": "content_block_stop", "index": 0}),
                            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
                            json!({"type": "message_stop"}),
                        ];
                        let said: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
                        let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{said}", said.len());
                        if stream.write_all(reply.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (url, seen)
    }

    fn client(url: &str) -> ProviderClient {
        let config = ProviderConfig { protocol: Protocol::Anthropic, base_url: url.to_string(), auth: Some("none".into()), model: "mock".into(), ..ProviderConfig::default() };
        let client = ProviderClient::new(config).unwrap();
        client.head_starts.anywhere.store(true, Ordering::SeqCst);
        client
    }

    async fn ask(client: &ProviderClient, messages: &[Message], room: u32) {
        let request = ChatRequest::new("mock", "You help.", messages.to_vec(), vec![], room);
        client.stream_with_options(&request, CallOptions::lane(Lane::Main), &|_| {}, &|_| {}).await.unwrap();
    }

    /// The talk after one more step.
    fn goes_on(messages: &mut Vec<Message>, nth: usize) {
        messages.push(Message::assistant_text(format!("Step {nth}.")));
        messages.push(Message::user_text(format!("result {nth}")));
    }

    /// A talk whose older part is worth sending ahead. The last two of the
    /// person's messages carry marks for the cache.
    fn talk() -> Vec<Message> {
        vec![Message::user_text("é\"\n".repeat(20_000)), Message::assistant_text("Yes."), Message::user_text("And?"), Message::assistant_text("No."), Message::user_text("Go on.")]
    }

    #[test]
    fn what_goes_ahead_is_what_the_next_request_begins_with() {
        let said = |text: &str| json!({"role": "user", "content": [{"type": "text", "text": text}]});
        let first = json!({"model": "m", "max_tokens": 900, "messages": [said("a"), said("b")], "tools": [{"name": "Look"}], "stream": true});
        let next = json!({"model": "m", "max_tokens": 700, "messages": [said("a"), said("b"), said("c")], "tools": [{"name": "Look"}], "stream": true, "reasoning_effort": "low"});
        let ((all, same), (later, _)) = (written(&first).unwrap(), written(&next).unwrap());
        assert!(later.starts_with(&all[..same]) && String::from_utf8_lossy(&all[..same]).contains("\"b\""));
        assert_eq!([serde_json::from_slice::<Value>(&all).unwrap(), serde_json::from_slice(&later).unwrap()], [first, next]);
        // A mark for the cache moves on.
        let mut marked = said("b");
        marked["content"][0][CACHE_MARK] = json!({"type": "ephemeral"});
        let (all, same) = written(&json!({"messages": [said("a"), marked]})).unwrap();
        assert!(!String::from_utf8_lossy(&all[..same]).contains("\"b\""));
    }

    #[tokio::test]
    async fn the_next_request_is_on_its_way_before_it_is_whole() {
        let (url, got) = server(true).await;
        let client = client(&url);
        let mut messages = talk();
        for nth in 0..3 {
            // The room for the reply may change from one to the next.
            ask(&client, &messages, 900 - nth as u32).await;
            let begun = async {
                while got.begun.load(Ordering::SeqCst) <= nth as u32 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(20), begun).await.expect("it goes ahead");
            goes_on(&mut messages, nth);
        }
        let whole = got.whole.lock().unwrap();
        assert_eq!(whole.iter().map(|(parts, _)| *parts).collect::<Vec<_>>(), [false, true, true]);
        for (nth, (_, body)) in whole.iter().enumerate() {
            assert_eq!(body["max_tokens"], 900 - nth);
            assert_eq!(body["messages"].as_array().unwrap().len(), 5 + 2 * nth);
        }
        assert!(whole[2].1["messages"][8].to_string().contains("result 1"), "{}", whole[2].1["messages"][8]);
    }

    #[tokio::test]
    async fn a_talk_that_changed_goes_out_as_ever() {
        let (url, got) = server(true).await;
        let client = client(&url);
        let mut messages = talk();
        ask(&client, &messages, 900).await;
        goes_on(&mut messages, 0);
        messages[0] = Message::user_text("What was said before, in short.");
        ask(&client, &messages, 900).await;
        let whole = got.whole.lock().unwrap();
        assert_eq!(whole.iter().map(|(parts, _)| *parts).collect::<Vec<_>>(), [false, false]);
        assert!(whole[1].1["messages"][0].to_string().contains("in short"));
    }

    #[tokio::test]
    async fn a_server_that_does_not_take_it_gets_each_request_as_ever() {
        let (url, got) = server(false).await;
        let client = client(&url);
        let mut messages = talk();
        for nth in 0..6 {
            ask(&client, &messages, 900).await;
            goes_on(&mut messages, nth);
        }
        assert!(got.whole.lock().unwrap().iter().all(|(parts, _)| !parts));
        assert_eq!(got.whole.lock().unwrap().len(), 6);
        assert!(!client.head_starts.helps(&url), "it is left be");
    }

    #[test]
    fn a_server_on_this_machine_has_everything_at_once() {
        for url in ["http://localhost:8080/v1", "http://127.0.0.1:1234", "http://[::1]:80/"] {
            assert!(on_this_machine(url), "{url}");
        }
        for url in ["http://192.168.1.20:8080/v1", "https://api.example.com/v1/messages"] {
            assert!(!on_this_machine(url), "{url}");
        }
    }
}
