//! Instruments that are services: what a card says to send, and where in
//! the answer the result stands. No service is known here by name.

use crate::card::{Card, Problem};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A result larger than this is not taken in.
const MOST: usize = 300 << 20;
const PATIENCE: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    pub url: String,
    /// What is sent, as JSON: "{field}" becomes the field's value, and an
    /// entry whose field was not given is left out.
    pub body: Value,
    /// The name of the key it needs, as its makers write it (`X_API_KEY`).
    #[serde(default)]
    pub key: String,
    /// Where a person gets one.
    #[serde(default)]
    pub key_page: String,
    /// How the key is sent.
    #[serde(default = "bearer")]
    pub header: String,
    /// Where the result stands in the answer (`/data/0/b64_json`): base64
    /// or an address. Empty when the answer is the result itself.
    #[serde(default)]
    pub result: String,
    /// Where the answer says what it cost, in dollars.
    #[serde(default)]
    pub cost: String,
}

fn bearer() -> String {
    "Authorization: Bearer {key}".into()
}

/// The host of an address, in small letters.
pub fn host(url: &str) -> Option<String> {
    reqwest::Url::parse(url).ok()?.host_str().map(str::to_ascii_lowercase)
}

/// Only over a line nobody else can read, or to this machine.
fn private(url: &str) -> bool {
    url.starts_with("https://") || (url.starts_with("http://") && matches!(host(url).as_deref(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

pub(crate) fn check(request: &Request) -> Result<(), Problem> {
    if !private(&request.url) {
        return Err(Problem(format!("{}: a service is asked over https", request.url)));
    }
    if !request.header.contains(": ") || request.header.contains(['\n', '\r']) {
        return Err(Problem("header is written \"Name: value\", with {key} where the key goes".into()));
    }
    Ok(())
}

fn data_url(path: &Path) -> Result<String, Problem> {
    let bytes = std::fs::read(path).map_err(|e| Problem(format!("{}: {e}", path.display())))?;
    let kind = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, ..] => "image/jpeg",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "audio/wav",
        [b'I', b'D', b'3', ..] => "audio/mpeg",
        _ => "application/octet-stream",
    };
    Ok(format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// `shape` with its "{}" filled.
fn wrapped(shape: &Value, text: &str) -> Value {
    match shape {
        Value::Null => Value::String(text.into()),
        Value::String(s) if s == "{}" => Value::String(text.into()),
        Value::Array(all) => all.iter().map(|v| wrapped(v, text)).collect(),
        Value::Object(all) => Value::Object(all.iter().map(|(k, v)| (k.clone(), wrapped(v, text))).collect()),
        other => other.clone(),
    }
}

fn filled(shape: &Value, words: &Map<String, Value>) -> Option<Value> {
    Some(match shape {
        Value::String(s) => match s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(name) if !name.contains(['{', '}']) => words.get(name).filter(|v| !v.is_null())?.clone(),
            _ => shape.clone(),
        },
        Value::Array(all) => Value::Array(all.iter().filter_map(|v| filled(v, words)).collect()),
        Value::Object(all) => Value::Object(all.iter().filter_map(|(k, v)| Some((k.clone(), filled(v, words)?))).collect()),
        other => other.clone(),
    })
}

/// The files a field names: one, or several in a list.
pub fn paths(value: &Value) -> Vec<PathBuf> {
    match value {
        Value::String(s) if s.trim_start().starts_with('[') => serde_json::from_str::<Vec<String>>(s).map(|l| l.into_iter().map(PathBuf::from).collect()).unwrap_or_else(|_| vec![PathBuf::from(s)]),
        Value::String(s) if !s.trim().is_empty() => vec![PathBuf::from(s)],
        Value::Array(all) => all.iter().filter_map(|v| v.as_str()).map(PathBuf::from).collect(),
        _ => Vec::new(),
    }
}

/// What a call with this input sends.
pub fn body(card: &Card, request: &Request, input: &Value, seed: u64) -> Result<Value, Problem> {
    let given = input.as_object().cloned().unwrap_or_default();
    card.known(&given)?;
    let mut words = Map::new();
    words.insert("seed".into(), seed.into());
    for (name, field) in &card.fields {
        let value = given.get(name).filter(|v| !v.is_null()).unwrap_or(&field.default).clone();
        if value.is_null() || value.as_str().is_some_and(|s| s.trim().is_empty()) {
            if field.needed {
                return Err(Problem(format!("{} needs \"{name}\": {}", card.name, field.about)));
            }
            continue;
        }
        words.insert(name.clone(), if field.file {
            let all = paths(&value).iter().map(|p| Ok(wrapped(&field.shape, &data_url(p)?))).collect::<Result<Vec<_>, Problem>>()?;
            if field.many { Value::Array(all) } else { all.into_iter().next().unwrap_or_default() }
        } else {
            value
        });
    }
    filled(&request.body, &words).ok_or_else(|| Problem(format!("{} would send nothing", card.name)))
}

pub struct Answer {
    pub bytes: Vec<u8>,
    pub cost: Option<f64>,
}

async fn take(mut reply: reqwest::Response) -> Result<Vec<u8>, Problem> {
    let mut out = Vec::new();
    while let Some(part) = reply.chunk().await.map_err(|e| Problem(format!("the answer broke off: {}", e.without_url())))? {
        out.extend_from_slice(&part);
        if out.len() > MOST {
            return Err(Problem("the answer is larger than is taken in".into()));
        }
    }
    Ok(out)
}

/// Ask the service once.
pub async fn send(client: &reqwest::Client, request: &Request, body: &Value, key: Option<&str>) -> Result<Answer, Problem> {
    let place = host(&request.url).unwrap_or_default();
    let mut asked = client.post(&request.url).timeout(PATIENCE).json(body);
    if let Some(key) = key {
        let (name, value) = request.header.split_once(": ").unwrap_or(("Authorization", "Bearer {key}"));
        let mut value = reqwest::header::HeaderValue::from_str(&value.replace("{key}", key)).map_err(|_| Problem(format!("the key for {place} has characters no key has")))?;
        value.set_sensitive(true);
        asked = asked.header(name, value);
    }
    let reply = asked.send().await.map_err(|e| Problem(format!("{place} was not reached: {}", e.without_url())))?;
    let status = reply.status();
    let bytes = take(reply).await?;
    if !status.is_success() {
        let said: String = String::from_utf8_lossy(&bytes).chars().take(800).collect();
        let why = match status.as_u16() {
            401 | 403 => " (the key was not accepted)",
            402 => " (the account has no credit left)",
            429 => " (too many requests, or the limit of the account)",
            _ => "",
        };
        return Err(Problem(format!("{place} answered {status}{why}: {said}")));
    }
    if request.result.is_empty() {
        return Ok(Answer { bytes, cost: None });
    }
    let answer: Value = serde_json::from_slice(&bytes).map_err(|_| Problem(format!("{place} answered with something that is no JSON")))?;
    let cost = answer.pointer(&request.cost).filter(|_| !request.cost.is_empty()).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let Some(result) = answer.pointer(&request.result).and_then(Value::as_str) else {
        let said: String = answer.to_string().chars().take(600).collect();
        return Err(Problem(format!("{place} answered without a result: {said}")));
    };
    let bytes = if private(result) {
        // Fetched without the key: it is another host's.
        let file = client.get(result).timeout(PATIENCE).send().await.and_then(|r| r.error_for_status()).map_err(|e| Problem(format!("the result was not fetched: {}", e.without_url())))?;
        take(file).await?
    } else {
        let text = result.split_once(";base64,").map_or(result, |(_, t)| t);
        base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|_| Problem(format!("{place} answered with a result that cannot be read")))?
    };
    if bytes.is_empty() { Err(Problem(format!("{place} answered with an empty result"))) } else { Ok(Answer { bytes, cost }) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read as _, Write as _};

    fn card(url: &str) -> Card {
        crate::parse(&json!({
            "name": "far", "makes": "pictures", "service": "a.example", "ending": "png",
            "fields": {"prompt": {"needed": true}, "ratio": {}, "like": {"file": true, "many": true, "shape": {"type": "image_url", "image_url": {"url": "{}"}}}},
            "request": {"url": url, "key": "FAR_API_KEY", "body": {"model": "m", "prompt": "{prompt}", "ratio": "{ratio}", "refs": "{like}", "seed": "{seed}"}, "result": "/data/0/b64", "cost": "/usage/cost"}
        }).to_string()).unwrap()
    }

    #[test]
    fn what_is_sent_holds_what_was_given_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        std::fs::write(&file, [0x89, b'P', b'N', b'G']).unwrap();
        let card = card("https://a.example/v1");
        let request = card.request.clone().unwrap();
        let sent = body(&card, &request, &json!({"prompt": "a {ratio} \"lamp\"", "like": [file]}), 7).unwrap();
        assert_eq!(sent, json!({"model": "m", "prompt": "a {ratio} \"lamp\"", "refs": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw=="}}], "seed": 7}));
        assert!(body(&card, &request, &json!({}), 1).unwrap_err().0.contains("needs \"prompt\""));
        assert!(body(&card, &request, &json!({"prompt": "a", "size": 1}), 1).unwrap_err().0.contains("takes no"));
        assert!(crate::parse(r#"{"name": "a", "makes": "b", "request": {"url": "http://a.example", "body": {}}}"#).is_err());
        assert!(crate::parse(r#"{"name": "a", "makes": "b"}"#).is_err(), "neither a command nor a service");
    }

    #[tokio::test]
    async fn the_result_and_its_cost_are_taken_from_the_answer() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for answer in [("200 OK", r#"{"data": [{"b64": "aGk="}], "usage": {"cost": 0.02}}"#), ("402 Payment Required", r#"{"error": "no credit"}"#)] {
                let (mut line, _) = server.accept().unwrap();
                let mut buffer = [0u8; 8192];
                let mut text = String::new();
                while !text.contains("\r\n\r\n") || !text.contains("\"model\"") {
                    let n = line.read(&mut buffer).unwrap();
                    text.push_str(&String::from_utf8_lossy(&buffer[..n]));
                }
                write!(line, "HTTP/1.1 {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", answer.0, answer.1.len(), answer.1).unwrap();
                heads.push(text.to_lowercase());
            }
            heads
        });
        let request = card(&url).request.unwrap();
        let client = reqwest::Client::new();
        let answer = send(&client, &request, &json!({"model": "m"}), Some("k-1")).await.unwrap();
        assert_eq!((answer.bytes.as_slice(), answer.cost), (b"hi".as_slice(), Some(0.02)));
        let refused = send(&client, &request, &json!({"model": "m"}), Some("k-1")).await.err().unwrap();
        assert!(refused.0.contains("no credit left") && !refused.0.contains("k-1"), "{refused}");
        assert!(seen.join().unwrap()[0].contains("authorization: bearer k-1"));
    }
}
