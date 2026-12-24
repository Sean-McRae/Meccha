//! `GET /screencast` and `GET /stream` over WebSocket (Pyris Part C §1.9,
//! §3.1-§3.2) for the optional loopback listener: a small RFC 6455 codec
//! over any `AsyncRead + AsyncWrite` (a TCP stream, a hyper upgrade), the
//! two socket handlers, and the route handlers that gate the upgrade.
//!
//! The Meccha tool does not use sockets: it calls [`super::ops`] directly
//! through [`super::reflex`]. This module keeps the wire behaviour aiohttp
//! gave Pyris: text frames only, JSON replies with Python separators, the
//! `request must be a JSON object` reply, `1011 no live session: <Exc>` when
//! the cast cannot start, 4 MiB inbound messages, automatic pongs, and a
//! close answered with a close.
//!
//! # Listener contract
//!
//! 1. Read the request head; run the router (owner lock 423, then the
//!    handler [`install`] sets: 400 `{"error": "no session"}` or 101).
//! 2. On 101: [`check_handshake`] the headers (aiohttp's 400 texts), write
//!    [`handshake_response`], then run [`serve_stream`] (with the request's
//!    client id) or [`serve_screencast`] on the socket.

use super::ops;
use super::screencast::{screencast_acquire_watched, screencast_release, ConsumerGuard, ViewerMsg};
use super::stream_state;
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{handler, Body, Request, Response, Router};
use crate::browser::pyfmt;
use base64::Engine as _;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// RFC 6455 accept-key GUID.
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// `/stream` inbound limit (`WebSocketResponse(max_msg_size=4 MiB)`); also
/// aiohttp's default, which `/screencast` uses.
pub const MAX_MSG_SIZE: usize = 4 * 1024 * 1024;
/// How long a close waits for the peer's close (aiohttp `timeout=10.0`).
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Close codes used here.
pub mod close_code {
    pub const OK: u16 = 1000;
    pub const PROTOCOL_ERROR: u16 = 1002;
    pub const INVALID_TEXT: u16 = 1007;
    pub const MESSAGE_TOO_BIG: u16 = 1009;
    pub const INTERNAL_ERROR: u16 = 1011;
}

/// `Sec-WebSocket-Accept` for a `Sec-WebSocket-Key`.
pub fn accept_key(key: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// The `101 Switching Protocols` head aiohttp sends (no extensions, no
/// subprotocol).
pub fn handshake_response(key: &str) -> String {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        accept_key(key)
    )
}

/// aiohttp `WebSocketResponse._handshake` validation: the client key, or
/// the 400 text response aiohttp answers. `header` looks a request header
/// up case-insensitively.
pub fn check_handshake(header: impl Fn(&str) -> Option<String>) -> Result<String, Response> {
    let upgrade = header("Upgrade");
    if !upgrade.as_deref().unwrap_or("").trim().eq_ignore_ascii_case("websocket") {
        return Err(Response::text(400, non_upgrade_text(upgrade.as_deref())));
    }
    let connection = header("Connection");
    if !connection.as_deref().unwrap_or("").to_ascii_lowercase().contains("upgrade") {
        return Err(Response::text(
            400,
            format!("No CONNECTION upgrade hdr: {}", py_opt(connection.as_deref())),
        ));
    }
    let version = header("Sec-WebSocket-Version").unwrap_or_default();
    if !matches!(version.as_str(), "13" | "8" | "7") {
        return Err(Response::text(400, format!("Unsupported version: {version}")));
    }
    let key = header("Sec-WebSocket-Key");
    let valid = key.as_deref().is_some_and(|k| {
        !k.is_empty()
            && base64::engine::general_purpose::STANDARD
                .decode(k)
                .is_ok_and(|b| b.len() == 16)
    });
    match (valid, key) {
        (true, Some(k)) => Ok(k),
        (_, k) => Err(Response::text(
            400,
            format!(
                "Handshake error: {}",
                k.map(|s| pyfmt::py_repr_str(&s)).unwrap_or_else(|| "None".into())
            ),
        )),
    }
}

fn py_opt(v: Option<&str>) -> String {
    v.map(str::to_string).unwrap_or_else(|| "None".into())
}

/// aiohttp's 400 text for a plain GET on a WebSocket route.
pub fn non_upgrade_text(upgrade: Option<&str>) -> String {
    format!(
        "No WebSocket UPGRADE hdr: {}\n Can \"Upgrade\" only to \"WebSocket\".",
        py_opt(upgrade)
    )
}

/// The upgrade gate both routes share: `if not S['session']` -> 400
/// `{"error": "no session"}`; a non-upgrade request -> aiohttp's 400 text;
/// otherwise `101` (empty body): the listener completes the upgrade.
pub fn upgrade_gate(state: &DaemonState, req: &Request) -> Response {
    if state.instance().is_none() {
        return Response::json(400, json!({"error": "no session"}));
    }
    if !req.websocket {
        return Response::text(400, non_upgrade_text(None));
    }
    Response {
        status: 101,
        body: Body::Text(String::new()),
    }
}

/// Install the GET /screencast and GET /stream handlers.
pub fn install(router: &mut Router) {
    router.set(
        "GET",
        "/screencast",
        handler(|st, req| async move { upgrade_gate(&st, &req) }),
    );
    router.set(
        "GET",
        "/stream",
        handler(|st, req| async move { upgrade_gate(&st, &req) }),
    );
}

// ---------------------------------------------------------------------------
// Codec

/// Which end of the connection this is (clients mask their frames).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Server,
    Client,
}

/// One WebSocket message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    /// Close code (if the frame had one) and reason.
    Close(Option<u16>, String),
}

/// A connection-ending protocol problem, with the close code to send.
#[derive(Debug, Clone, PartialEq)]
pub struct WsError {
    pub code: u16,
    pub message: String,
}

impl WsError {
    fn new(code: u16, message: impl Into<String>) -> Self {
        WsError {
            code,
            message: message.into(),
        }
    }
}

/// `(fin, opcode, unmasked payload, bytes used)`.
type RawFrame = (bool, u8, Vec<u8>, usize);

/// Reads messages. Cancel safe: partial frames stay buffered, so `next`
/// can sit in a `select!`.
pub struct WsReader<R> {
    r: R,
    buf: Vec<u8>,
    frag: Option<(u8, Vec<u8>)>,
    max_size: usize,
    role: Role,
}

impl<R: AsyncRead + Unpin> WsReader<R> {
    pub fn new(r: R, role: Role, max_size: usize) -> Self {
        WsReader {
            r,
            buf: Vec::with_capacity(8192),
            frag: None,
            max_size,
            role,
        }
    }

    /// The next message; `Ok(None)` at end of stream.
    pub async fn next(&mut self) -> Result<Option<Message>, WsError> {
        loop {
            if let Some(m) = self.parse()? {
                return Ok(Some(m));
            }
            let mut chunk = [0u8; 16384];
            let n = self
                .r
                .read(&mut chunk)
                .await
                .map_err(|e| WsError::new(close_code::PROTOCOL_ERROR, e.to_string()))?;
            if n == 0 {
                return Ok(None);
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// One complete message from the buffer, if there is one.
    fn parse(&mut self) -> Result<Option<Message>, WsError> {
        loop {
            let Some((fin, opcode, payload, used)) = self.frame()? else {
                return Ok(None);
            };
            self.buf.drain(..used);
            if opcode >= 0x8 {
                if !fin || payload.len() > 125 {
                    return Err(WsError::new(close_code::PROTOCOL_ERROR, "invalid control frame"));
                }
                return Ok(Some(match opcode {
                    0x8 => {
                        let code = (payload.len() >= 2).then(|| u16::from_be_bytes([payload[0], payload[1]]));
                        let reason = String::from_utf8_lossy(payload.get(2..).unwrap_or(&[])).to_string();
                        Message::Close(code, reason)
                    }
                    0x9 => Message::Ping(payload),
                    0xA => Message::Pong(payload),
                    _ => return Err(WsError::new(close_code::PROTOCOL_ERROR, format!("unknown opcode {opcode}"))),
                }));
            }
            let (op, data) = match (opcode, self.frag.take()) {
                (0x0, Some((op, mut acc))) => {
                    acc.extend_from_slice(&payload);
                    (op, acc)
                }
                (0x0, None) => return Err(WsError::new(close_code::PROTOCOL_ERROR, "continuation without a start")),
                (0x1 | 0x2, None) => (opcode, payload),
                (0x1 | 0x2, Some(_)) => {
                    return Err(WsError::new(close_code::PROTOCOL_ERROR, "new message inside a fragmented one"))
                }
                _ => return Err(WsError::new(close_code::PROTOCOL_ERROR, format!("unknown opcode {opcode}"))),
            };
            if data.len() > self.max_size {
                return Err(WsError::new(
                    close_code::MESSAGE_TOO_BIG,
                    format!("Message size {} exceeds limit {}", data.len(), self.max_size),
                ));
            }
            if !fin {
                self.frag = Some((op, data));
                continue;
            }
            return Ok(Some(if op == 0x1 {
                Message::Text(
                    String::from_utf8(data).map_err(|_| WsError::new(close_code::INVALID_TEXT, "invalid utf-8 text"))?,
                )
            } else {
                Message::Binary(data)
            }));
        }
    }

    /// `(fin, opcode, unmasked payload, bytes used)` of the frame at the
    /// front of the buffer, if complete.
    fn frame(&self) -> Result<Option<RawFrame>, WsError> {
        let b = &self.buf;
        if b.len() < 2 {
            return Ok(None);
        }
        let fin = b[0] & 0x80 != 0;
        if b[0] & 0x70 != 0 {
            return Err(WsError::new(close_code::PROTOCOL_ERROR, "reserved bits set"));
        }
        let opcode = b[0] & 0x0f;
        let masked = b[1] & 0x80 != 0;
        if self.role == Role::Client && masked {
            return Err(WsError::new(close_code::PROTOCOL_ERROR, "masked server frame"));
        }
        let (len, mut pos) = match b[1] & 0x7f {
            126 => {
                if b.len() < 4 {
                    return Ok(None);
                }
                (u16::from_be_bytes([b[2], b[3]]) as u64, 4usize)
            }
            127 => {
                if b.len() < 10 {
                    return Ok(None);
                }
                (u64::from_be_bytes(b[2..10].try_into().unwrap_or([0; 8])), 10usize)
            }
            n => (n as u64, 2usize),
        };
        let pending = self.frag.as_ref().map_or(0, |f| f.1.len()) as u64;
        if opcode < 0x8 && len + pending > self.max_size as u64 {
            return Err(WsError::new(
                close_code::MESSAGE_TOO_BIG,
                format!("Message size {} exceeds limit {}", len + pending, self.max_size),
            ));
        }
        let mask = if masked {
            if b.len() < pos + 4 {
                return Ok(None);
            }
            let m = [b[pos], b[pos + 1], b[pos + 2], b[pos + 3]];
            pos += 4;
            Some(m)
        } else {
            None
        };
        let end = pos + len as usize;
        if b.len() < end {
            return Ok(None);
        }
        let mut payload = b[pos..end].to_vec();
        if let Some(m) = mask {
            for (i, x) in payload.iter_mut().enumerate() {
                *x ^= m[i % 4];
            }
        }
        Ok(Some((fin, opcode, payload, end)))
    }
}

/// Writes messages.
pub struct WsWriter<W> {
    w: W,
    role: Role,
    closed: bool,
}

impl<W: AsyncWrite + Unpin> WsWriter<W> {
    pub fn new(w: W, role: Role) -> Self {
        WsWriter { w, role, closed: false }
    }

    async fn frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut out = Vec::with_capacity(payload.len() + 14);
        out.push(0x80 | opcode);
        let mask_bit = if self.role == Role::Client { 0x80 } else { 0 };
        match payload.len() {
            n if n < 126 => out.push(mask_bit | n as u8),
            n if n <= u16::MAX as usize => {
                out.push(mask_bit | 126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                out.push(mask_bit | 127);
                out.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        if self.role == Role::Client {
            let key: [u8; 4] = rand::random();
            out.extend_from_slice(&key);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        } else {
            out.extend_from_slice(payload);
        }
        self.w.write_all(&out).await?;
        self.w.flush().await
    }

    pub async fn send_text(&mut self, text: &str) -> std::io::Result<()> {
        self.frame(0x1, text.as_bytes()).await
    }
    pub async fn send_binary(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.frame(0x2, data).await
    }
    pub async fn send_ping(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.frame(0x9, data).await
    }
    pub async fn send_pong(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.frame(0xA, data).await
    }
    /// Send a close frame (once).
    pub async fn send_close(&mut self, code: u16, reason: &str) -> std::io::Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let mut p = code.to_be_bytes().to_vec();
        p.extend_from_slice(&reason.as_bytes()[..reason.len().min(123)]);
        self.frame(0x8, &p).await
    }
    pub async fn shutdown(&mut self) {
        let _ = self.w.shutdown().await;
    }
}

/// aiohttp `ws.close(code, message)`: send the close, wait (bounded) for the
/// peer's close, then shut the socket.
pub async fn close_with<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut WsReader<R>,
    writer: &mut WsWriter<W>,
    code: u16,
    reason: &str,
) {
    if writer.send_close(code, reason).await.is_ok() {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
            loop {
                match reader.next().await {
                    Ok(Some(Message::Close(..))) | Ok(None) | Err(_) => break,
                    Ok(Some(_)) => continue,
                }
            }
        })
        .await;
    }
    writer.shutdown().await;
}

// ---------------------------------------------------------------------------
// Handlers

/// pyris: `stream_ws`, after the upgrade: register as a stream consumer,
/// start the cast (waiting up to 3 s for a first frame), then answer one op
/// per text message, strictly in order.
pub async fn serve_stream<IO>(state: Arc<DaemonState>, io: IO, client_id: String)
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (r, w) = tokio::io::split(io);
    let mut reader = WsReader::new(r, Role::Server, MAX_MSG_SIZE);
    let mut writer = WsWriter::new(w, Role::Server);
    let guard = ConsumerGuard::new(&state);
    let ss = stream_state(&state);
    match screencast_acquire_watched(&state).await {
        Ok(()) => {
            if !ss.frames.has_data() {
                let seen = ss.frames.id();
                ss.frames.wait_next(seen, 3.0).await;
            }
        }
        Err(e) => {
            close_with(
                &mut reader,
                &mut writer,
                close_code::INTERNAL_ERROR,
                &format!("no live session: {}", e.type_name),
            )
            .await;
            guard.release().await;
            return;
        }
    }
    loop {
        let msg = match reader.next().await {
            Ok(Some(m)) => m,
            Ok(None) => break,
            Err(e) => {
                close_with(&mut reader, &mut writer, e.code, &e.message).await;
                break;
            }
        };
        match msg {
            Message::Text(t) => {
                let reply = match serde_json::from_str::<Value>(&t) {
                    Err(_) => json!({"ok": false, "error": "request must be a JSON object"}),
                    Ok(Value::Object(q)) => Value::Object(ops::handle_request(&state, &q, &client_id).await),
                    // Pyris: `q.get('op')` raises outside the per-op try and
                    // the handler dies; the socket closes abnormally.
                    Ok(_) => {
                        close_with(&mut reader, &mut writer, close_code::INTERNAL_ERROR, "").await;
                        break;
                    }
                };
                if writer.send_text(&pyfmt::py_json(&reply)).await.is_err() {
                    break;
                }
            }
            Message::Ping(p) => {
                if writer.send_pong(&p).await.is_err() {
                    break;
                }
            }
            Message::Close(..) => {
                let _ = writer.send_close(close_code::OK, "").await;
                writer.shutdown().await;
                break;
            }
            Message::Binary(_) | Message::Pong(_) => continue,
        }
    }
    guard.release().await;
}

/// pyris: `screencast_ws`, after the upgrade: one text message per pushed
/// frame (the raw base64 JPEG), nothing else; client messages are ignored
/// until it disconnects. Teardown closes it with 1000.
pub async fn serve_screencast<IO>(state: Arc<DaemonState>, io: IO)
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (r, w) = tokio::io::split(io);
    let mut reader = WsReader::new(r, Role::Server, MAX_MSG_SIZE);
    let mut writer = WsWriter::new(w, Role::Server);
    let ss = stream_state(&state);
    let mut viewer = ss.cast.add_viewer();
    if let Err(e) = screencast_acquire_watched(&state).await {
        close_with(
            &mut reader,
            &mut writer,
            close_code::INTERNAL_ERROR,
            &format!("no live session: {}", e.type_name),
        )
        .await;
        ss.cast.remove_viewer(viewer.id);
        screencast_release(&state).await;
        return;
    }
    loop {
        tokio::select! {
            m = reader.next() => match m {
                Ok(Some(Message::Ping(p))) => {
                    if writer.send_pong(&p).await.is_err() { break; }
                }
                Ok(Some(Message::Close(..))) => {
                    let _ = writer.send_close(close_code::OK, "").await;
                    writer.shutdown().await;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) => break,
                Err(e) => {
                    close_with(&mut reader, &mut writer, e.code, &e.message).await;
                    break;
                }
            },
            f = viewer.frames.recv() => match f {
                Some(ViewerMsg::Frame(data)) => {
                    if writer.send_text(&data).await.is_err() { break; }
                }
                // Teardown dropped this viewer (its close signal may lose
                // the race): close normally either way.
                None => {
                    close_with(&mut reader, &mut writer, close_code::OK, "").await;
                    break;
                }
            },
            _ = &mut viewer.closed => {
                close_with(&mut reader, &mut writer, close_code::OK, "").await;
                break;
            }
        }
    }
    ss.cast.remove_viewer(viewer.id);
    screencast_release(&state).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_key_matches_rfc_6455_example() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn handshake_checks_match_aiohttp() {
        let hs = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(k))
                    .map(|(_, v)| v.to_string())
            }
        };
        let e = check_handshake(hs(&[])).unwrap_err();
        assert_eq!(
            e.body,
            Body::Text("No WebSocket UPGRADE hdr: None\n Can \"Upgrade\" only to \"WebSocket\".".into())
        );
        let e = check_handshake(hs(&[("upgrade", "websocket")])).unwrap_err();
        assert_eq!(e.body, Body::Text("No CONNECTION upgrade hdr: None".into()));
        let e = check_handshake(hs(&[("upgrade", "websocket"), ("connection", "Upgrade")])).unwrap_err();
        assert_eq!(e.body, Body::Text("Unsupported version: ".into()));
        let ok = check_handshake(hs(&[
            ("upgrade", "WebSocket"),
            ("connection", "keep-alive, Upgrade"),
            ("sec-websocket-version", "13"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ]))
        .unwrap();
        assert_eq!(ok, "dGhlIHNhbXBsZSBub25jZQ==");
        let e = check_handshake(hs(&[
            ("upgrade", "websocket"),
            ("connection", "upgrade"),
            ("sec-websocket-version", "13"),
            ("sec-websocket-key", "short"),
        ]))
        .unwrap_err();
        assert_eq!(e.body, Body::Text("Handshake error: 'short'".into()));
    }

    #[tokio::test]
    async fn codec_round_trips_masked_fragmented_and_control_frames() {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let mut client = WsWriter::new(aw, Role::Client);
        let mut server = WsReader::new(br, Role::Server, 1024);
        let mut server_w = WsWriter::new(bw, Role::Server);
        let mut client_r = WsReader::new(ar, Role::Client, 1 << 20);
        client.send_text("{\"op\": \"ping\"}").await.unwrap();
        client.send_ping(b"hi").await.unwrap();
        let big = "x".repeat(300);
        client.send_text(&big).await.unwrap();
        assert_eq!(server.next().await.unwrap(), Some(Message::Text("{\"op\": \"ping\"}".into())));
        assert_eq!(server.next().await.unwrap(), Some(Message::Ping(b"hi".to_vec())));
        assert_eq!(server.next().await.unwrap(), Some(Message::Text(big)));
        // A fragmented message: text "ab" + continuation "cd".
        let key = [1u8, 2, 3, 4];
        let mut raw = vec![0x01, 0x82];
        raw.extend_from_slice(&key);
        raw.extend(b"ab".iter().enumerate().map(|(i, c)| c ^ key[i % 4]));
        raw.extend_from_slice(&[0x80, 0x82]);
        raw.extend_from_slice(&key);
        raw.extend(b"cd".iter().enumerate().map(|(i, c)| c ^ key[i % 4]));
        client.w.write_all(&raw).await.unwrap();
        assert_eq!(server.next().await.unwrap(), Some(Message::Text("abcd".into())));
        // Over the limit: 1009.
        client.send_text(&"y".repeat(2000)).await.unwrap();
        assert_eq!(server.next().await.unwrap_err().code, close_code::MESSAGE_TOO_BIG);
        server_w.send_text("reply").await.unwrap();
        server_w.send_close(1011, "no live session: AssertionError").await.unwrap();
        assert_eq!(client_r.next().await.unwrap(), Some(Message::Text("reply".into())));
        assert_eq!(
            client_r.next().await.unwrap(),
            Some(Message::Close(Some(1011), "no live session: AssertionError".into()))
        );
    }

    #[tokio::test]
    async fn gate_answers_like_pyris() {
        let st = DaemonState::for_config(crate::browser::LaunchConfig::default());
        let mut router = Router::with_stubs();
        install(&mut router);
        let r = router.dispatch(st.clone(), Request::get("/stream")).await;
        assert_eq!(r, Response::json(400, json!({"error": "no session"})));
        let r = router.dispatch(st, Request::get("/screencast")).await;
        assert_eq!(r.status, 400);
    }
}
