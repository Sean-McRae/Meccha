//! How long the person waits for the first word at a server that runs two
//! answers and lets a third stand in line, as graphics cards at home do.

use super::*;
use crate::config::{ProviderConfig, Protocol};
use crate::models::{CallOptions, Lane};
use crate::provider::{ChatRequest, Delta, Message, ProviderClient};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const READING: Duration = Duration::from_millis(60);
const TOKEN: Duration = Duration::from_millis(10);

/// One request: it is read in and answered while it holds a place, `long`
/// ones for as long as their connection stands.
async fn serve(stream: TcpStream, places: Arc<tokio::sync::Semaphore>) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    let (mut line, mut length, mut post) = (String::new(), 0usize, false);
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 || line.trim().is_empty() {
            break;
        }
        post |= line.starts_with("POST");
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    if !post {
        return stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
    }
    let _place = places.acquire_owned().await.unwrap();
    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").await?;
    tokio::time::sleep(READING).await;
    let tokens = if String::from_utf8_lossy(&body).contains("a long one") { 300 } else { 3 };
    for _ in 0..tokens {
        stream.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"word \"}}]}\n\n").await?;
        stream.flush().await?;
        tokio::time::sleep(TOKEN).await;
    }
    stream.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await
}

async fn client() -> Arc<ProviderClient> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let places = Arc::new(tokio::sync::Semaphore::new(2));
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream, places.clone()));
        }
    });
    Arc::new(ProviderClient::new(ProviderConfig { base_url, protocol: Protocol::Openai, auth: Some("none".into()), ..Default::default() }).unwrap())
}

fn request(text: &str) -> ChatRequest {
    ChatRequest::new("m", "s", vec![Message::user_text(text.to_string())], Vec::new(), 2000)
}

/// Asks, and says when the first word came. A helper ends its own request
/// when it has to make way, as an agent does.
async fn first_word(client: &ProviderClient, text: &str, options: CallOptions) -> Option<Duration> {
    let (asked, first) = (Instant::now(), Mutex::new(None));
    let on_delta = |delta: Delta| {
        if matches!(delta, Delta::Text(_)) {
            first.lock().unwrap().get_or_insert_with(|| asked.elapsed());
        }
    };
    let request = request(text);
    let order = at(&client.config.base_url);
    tokio::select! {
        _ = client.stream_with_options(&request, options, &on_delta, &|_| {}) => {}
        _ = order.given_up(options.ticket), if options.ticket != 0 => {}
    }
    let first = *first.lock().unwrap();
    first
}

/// The first word of an answer while all of `beside` is under way.
/// `ordered`: with what this module does, else all go out as they come.
async fn waited(beside: &[Need], ordered: bool) -> Duration {
    let client = client().await;
    let options = |need: Need| match ordered {
        true => CallOptions { need: Some(need), ticket: if need == Need::Helper { ticket() } else { 0 }, ..CallOptions::lane(Lane::Side) },
        false => CallOptions { need: Some(Need::Step), ..CallOptions::lane(Lane::Side) },
    };
    let mut under_way = Vec::new();
    for need in beside {
        let (client, options) = (client.clone(), options(*need));
        under_way.push(tokio::spawn(async move { first_word(&client, "a long one", options).await }));
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let first = first_word(&client, "a question", options(Need::Answer)).await.unwrap();
    under_way.iter().for_each(|task| task.abort());
    first
}

/// Into the log of the tests also when they pass.
fn say(line: String) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "{line}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_person_hears_the_first_word_as_soon_as_if_nothing_else_ran() {
    use Need::*;
    let idle = waited(&[], true).await;
    say(format!("| beside the answer | first word before | now |\n|---|---|---|\n| nothing | {:?} | {idle:?} |", waited(&[], false).await));
    for (name, beside) in [("a helper", &[Helper][..]), ("two helpers", &[Helper, Helper]), ("a look and quiet work", &[Look, Quiet]), ("a helper, a look and quiet work", &[Helper, Look, Quiet])] {
        let (before, now) = (waited(beside, false).await, waited(beside, true).await);
        say(format!("| {name} | {before:?} | {now:?} |"));
        assert!(now < idle + Duration::from_millis(300), "{name}: {now:?}, idle {idle:?}");
    }
}

/// What nobody waits for is asked again and comes to its end all the same.
#[tokio::test(flavor = "multi_thread")]
async fn quiet_work_that_made_way_is_done_later() {
    let client = client().await;
    let (other, order) = (client.clone(), at(&client.config.base_url));
    let quiet = tokio::spawn(async move { other.stream_with_options(&request("a quiet one"), CallOptions::lane(Lane::Side).quiet(), &|_| {}, &|_| {}).await.map(|r| r.text()) });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let step = order.enter(ticket(), Need::Step, false, || Room { streams: 2, spare: false }).await;
    let answer = order.enter(ticket(), Need::Answer, false, || Room { streams: 2, spare: false }).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!quiet.is_finished(), "it made way");
    drop((step, answer));
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), quiet).await.unwrap().unwrap().unwrap().trim(), "word word word");
    // A look is not: what it was to see is over.
    let look = CallOptions { need: Some(Need::Look), ..CallOptions::lane(Lane::Side) };
    let (long, question) = (request("a long one"), request("a question"));
    let old = client.stream_with_options(&long, look, &|_| {}, &|_| {});
    let new = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _step = order.enter(ticket(), Need::Step, false, || Room { streams: 2, spare: false }).await;
        client.stream_with_options(&question, look, &|_| {}, &|_| {}).await
    };
    let (old, new) = tokio::join!(old, new);
    assert!(old.unwrap_err().is::<MadeWay>() && new.is_ok());
}
