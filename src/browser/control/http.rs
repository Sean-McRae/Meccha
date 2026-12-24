//! The optional loopback listener: Pyris's HTTP API on `127.0.0.1:PORT`
//! over the same [`Daemon`] the Meccha tool drives, so Pyris's own Python
//! test suite (and any Pyris client) can run against the Rust build. Opt
//! in: nothing listens unless [`run_daemon`] / [`serve`] is called (the
//! `pyris_daemon` example binary does: `cargo run --example pyris_daemon --
//! 8811`).
//!
//! A small HTTP/1.1 server: keep-alive, `Content-Length` and chunked
//! bodies, `Expect: 100-continue`, `X-Pyris-Client` as the client id, and
//! WebSocket upgrades handed (after the owner lock) to the stream package's
//! [`WsHandler`]. Binds 127.0.0.1 only, like Pyris.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response, Router};
use super::super::launch::LaunchConfig;
use super::super::session::Browser;
use super::lock::owner_lock_middleware;
use super::{ControlState, Daemon, ProfileNaming, Wiring};
use futures_util::future::BoxFuture;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A WebSocket upgrade, after the owner lock admitted it: the socket, the
/// request's headers (for `Sec-WebSocket-Key`) and any bytes already read
/// past the request head.
pub struct WsUpgrade {
    pub stream: TcpStream,
    pub headers: Vec<(String, String)>,
    pub buffered: Vec<u8>,
}

/// Serves `/screencast` and `/stream` upgrades (WP5): performs the
/// handshake and runs the socket.
pub type WsHandler = Arc<dyn Fn(Arc<DaemonState>, Request, WsUpgrade) -> BoxFuture<'static, ()> + Send + Sync>;

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 64 * 1024 * 1024;

fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Request Entity Too Large",
        423 => "Locked",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        504 => "Gateway Timeout",
        _ => "Unknown",
    }
}

/// `%XX` and (in queries) `+` decoding, invalid UTF-8 replaced.
pub fn percent_decode(s: &str, plus_space: bool) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' if plus_space => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Split `a=1&b=2` into decoded pairs (blank pairs dropped, like aiohttp).
pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k, true), percent_decode(v, true)),
            None => (percent_decode(p, true), String::new()),
        })
        .collect()
}

struct Head {
    method: String,
    target: String,
    version: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_head(raw: &[u8]) -> Option<Head> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    let version = first.next().unwrap_or("HTTP/1.1").to_string();
    let headers = lines
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Some(Head {
        method,
        target,
        version,
        headers,
    })
}

/// Read more bytes into `buf`; false on EOF/error.
async fn fill(sock: &mut TcpStream, buf: &mut Vec<u8>) -> bool {
    let mut chunk = [0u8; 16 * 1024];
    match sock.read(&mut chunk).await {
        Ok(0) | Err(_) => false,
        Ok(n) => {
            buf.extend_from_slice(&chunk[..n]);
            true
        }
    }
}

/// A chunked body from `buf` (reading more as needed); `None` on error.
async fn read_chunked(sock: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = loop {
            if let Some(p) = buf.windows(2).position(|w| w == b"\r\n") {
                break p;
            }
            if !fill(sock, buf).await {
                return None;
            }
        };
        let size_text = String::from_utf8_lossy(&buf[..line_end]).to_string();
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        buf.drain(..line_end + 2);
        if size == 0 {
            // Trailers end with an empty line.
            loop {
                if let Some(p) = buf.windows(2).position(|w| w == b"\r\n") {
                    let empty = p == 0;
                    buf.drain(..p + 2);
                    if empty {
                        return Some(body);
                    }
                } else if !fill(sock, buf).await {
                    return Some(body);
                }
            }
        }
        while buf.len() < size + 2 {
            if !fill(sock, buf).await {
                return None;
            }
        }
        body.extend_from_slice(&buf[..size]);
        buf.drain(..size + 2);
        if body.len() > MAX_BODY {
            return None;
        }
    }
}

async fn write_response(sock: &mut TcpStream, resp: &Response, head_only: bool, close: bool) -> std::io::Result<()> {
    let (ct, body) = resp.encode();
    let len = if head_only { 0 } else { body.len() };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {ct}\r\nContent-Length: {len}\r\nServer: meccha-pyris\r\n{}\r\n",
        resp.status,
        reason(resp.status),
        if close { "Connection: close\r\n" } else { "" }
    );
    sock.write_all(head.as_bytes()).await?;
    if !head_only {
        sock.write_all(&body).await?;
    }
    sock.flush().await
}

async fn handle_conn(daemon: Daemon, mut sock: TcpStream) {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let head_end = loop {
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p;
            }
            if buf.len() > MAX_HEAD || !fill(&mut sock, &mut buf).await {
                return;
            }
        };
        let Some(head) = parse_head(&buf[..head_end]) else {
            return;
        };
        buf.drain(..head_end + 4);
        let chunked = head
            .header("Transfer-Encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let length = head.header("Content-Length").and_then(|v| v.parse::<usize>().ok());
        if head.header("Expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
            let _ = sock.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
        }
        let body = if chunked {
            match read_chunked(&mut sock, &mut buf).await {
                Some(b) if !b.is_empty() => Some(b),
                Some(_) => None,
                None => return,
            }
        } else if let Some(n) = length.filter(|n| *n > 0) {
            if n > MAX_BODY {
                let _ = write_response(&mut sock, &Response::text(413, "413: Request Entity Too Large"), false, true).await;
                return;
            }
            while buf.len() < n {
                if !fill(&mut sock, &mut buf).await {
                    return;
                }
            }
            Some(buf.drain(..n).collect())
        } else {
            None
        };
        let (path, query) = match head.target.split_once('?') {
            Some((p, q)) => (percent_decode(p, false), parse_query(q)),
            None => (percent_decode(&head.target, false), Vec::new()),
        };
        let upgrade = head
            .header("Upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
        let mut req = Request::new(&head.method, &path);
        req.query = query;
        req.body = body;
        req.websocket = upgrade;
        req = req.with_client(head.header("X-Pyris-Client").unwrap_or(""));
        let keep_alive = match head.header("Connection").map(str::to_ascii_lowercase) {
            Some(c) if c.contains("close") => false,
            Some(c) if c.contains("keep-alive") => true,
            _ => head.version != "HTTP/1.0",
        };

        let ws_route = Router::route("GET", &req.path).is_some_and(|r| r.websocket);
        if upgrade && ws_route && req.method == "GET" {
            if let Some(resp) = owner_lock_middleware(&daemon.state, &req) {
                let _ = write_response(&mut sock, &resp, false, true).await;
                return;
            }
            if let Some(ws) = daemon.state.ext::<Wiring>().ws_handler() {
                let upgrade = WsUpgrade {
                    stream: sock,
                    headers: head.headers,
                    buffered: std::mem::take(&mut buf),
                };
                ws(daemon.state.clone(), req, upgrade).await;
                return;
            }
        }
        let head_only = req.method == "HEAD";
        let resp = daemon.call(req).await;
        if write_response(&mut sock, &resp, head_only, !keep_alive).await.is_err() || !keep_alive {
            return;
        }
    }
}

/// Serve `daemon` on an already-bound listener until the process ends.
pub async fn serve(daemon: Daemon, listener: TcpListener) -> std::io::Result<()> {
    if let Ok(addr) = listener.local_addr() {
        *daemon.state.ext::<ControlState>().listen_host.lock().unwrap() = Some(format!("127.0.0.1:{}", addr.port()));
    }
    loop {
        let (sock, _) = listener.accept().await?;
        let _ = sock.set_nodelay(true);
        tokio::spawn(handle_conn(daemon.clone(), sock));
    }
}

/// A Pyris-style daemon over `config` for port `port`: Pyris's port-scoped
/// profile naming, the working directory as `PROJECT_DIR`.
pub fn daemon_for_port(config: LaunchConfig, port: u16) -> Daemon {
    let state = DaemonState::new(Browser::new(config));
    let ctl = state.ext::<ControlState>();
    *ctl.naming.lock().unwrap() = ProfileNaming::Port(port);
    *ctl.project_dir.lock().unwrap() = std::env::current_dir().ok();
    Daemon::new(state)
}

/// pyris: `__main__`: sweep what a previous instance on this port left,
/// then serve `127.0.0.1:port` (the environment configures the browser).
/// Exits on SIGINT/SIGTERM after killing the browsers it launched.
pub async fn run_daemon(port: u16) -> std::io::Result<()> {
    let config = LaunchConfig::from_env();
    std::fs::create_dir_all(&config.data_dir)?;
    let daemon = daemon_for_port(config, port);
    super::stop::startup_sweep(&daemon.state);
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let state = daemon.state.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
                return;
            };
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        super::super::launch::kill_spawned_browsers();
        super::stop::cleanup_owned_profile_dir(&state);
        std::process::exit(0);
    });
    serve(daemon, listener).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_decoding() {
        assert_eq!(
            parse_query("url=http%3A%2F%2Fa.test%2F%3Fx%3D1&n=5&&k=a+b"),
            vec![
                ("url".to_string(), "http://a.test/?x=1".to_string()),
                ("n".into(), "5".into()),
                ("k".into(), "a b".into())
            ]
        );
        assert_eq!(percent_decode("/a%20b+c", false), "/a b+c");
        assert_eq!(percent_decode("100%", true), "100%");
        assert_eq!(percent_decode("%zz", true), "%zz");
    }
}
