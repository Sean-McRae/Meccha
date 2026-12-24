//! `Content-Length` framed JSON over a child's stdio or a TCP socket. The
//! language-server client (JSON-RPC) and the debug-adapter client (DAP)
//! both speak it.
//!
//! Reading runs on a plain thread, not a tokio task, so a connection
//! outlives any one runtime and never blocks one; replies reach async
//! callers through channels. Every wait on the other side is bounded by
//! the callers.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Bytes of a peer's stderr kept for error messages.
const STDERR_TAIL: usize = 8 * 1024;
/// Largest message accepted (a broken peer cannot exhaust memory).
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// What arrives from the peer.
pub trait Inbox: Send + Sync + 'static {
    /// `from` is the connection it came over, for a reply. A peer may speak
    /// before whoever opened the connection has it in hand.
    fn message(&self, from: &Framed, message: Value);
    /// The connection ended (EOF, a read error, or the process exited);
    /// `stderr` is the end of what the peer wrote there.
    fn closed(&self, stderr: &str);
}

/// A program to start.
#[derive(Clone, Debug)]
pub struct Spawn {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
}

pub struct Framed {
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Option<Child>>,
    alive: Arc<AtomicBool>,
    stderr: Arc<Mutex<String>>,
}

impl Framed {
    /// Start `spawn` and speak over its stdin/stdout. The child gets its
    /// own process group, so a Ctrl+C in the terminal does not kill it; it
    /// exits when its stdin closes (when Meccha exits) or on [`Self::kill`].
    pub fn spawn(spawn: &Spawn, inbox: Arc<dyn Inbox>) -> io::Result<Arc<Framed>> {
        let mut child = command(spawn).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
        let stderr_pipe = child.stderr.take();
        let framed = Arc::new(Framed {
            writer: Mutex::new(Box::new(stdin)),
            child: Mutex::new(Some(child)),
            alive: Arc::new(AtomicBool::new(true)),
            stderr: Arc::new(Mutex::new(String::new())),
        });
        if let Some(pipe) = stderr_pipe {
            drain_stderr(pipe, framed.stderr.clone());
        }
        start_reader(Box::new(stdout), &framed, inbox);
        Ok(framed)
    }

    /// Speak over a TCP connection (adapters that only listen on a port);
    /// `child` is the listening process, killed with the connection.
    pub fn connect(addr: std::net::SocketAddr, child: Option<Child>, inbox: Arc<dyn Inbox>, timeout: Duration) -> io::Result<Arc<Framed>> {
        let deadline = std::time::Instant::now() + timeout;
        let stream = loop {
            match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                Ok(stream) => break stream,
                Err(err) if std::time::Instant::now() >= deadline => return Err(err),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        stream.set_nodelay(true).ok();
        let reader = stream.try_clone()?;
        let framed = Arc::new(Framed {
            writer: Mutex::new(Box::new(stream)),
            child: Mutex::new(child),
            alive: Arc::new(AtomicBool::new(true)),
            stderr: Arc::new(Mutex::new(String::new())),
        });
        start_reader(Box::new(reader), &framed, inbox);
        Ok(framed)
    }

    /// Speak over any pair of streams (tests, in-process peers).
    pub fn from_streams(reader: Box<dyn Read + Send>, writer: Box<dyn Write + Send>, inbox: Arc<dyn Inbox>) -> Arc<Framed> {
        let framed = Arc::new(Framed {
            writer: Mutex::new(writer),
            child: Mutex::new(None),
            alive: Arc::new(AtomicBool::new(true)),
            stderr: Arc::new(Mutex::new(String::new())),
        });
        start_reader(reader, &framed, inbox);
        framed
    }

    pub fn send(&self, message: &Value) -> io::Result<()> {
        if !self.is_alive() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "connection closed"));
        }
        let body = serde_json::to_vec(message)?;
        let mut writer = self.writer.lock().unwrap();
        let result = writer
            .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
            .and_then(|_| writer.write_all(&body))
            .and_then(|_| writer.flush());
        if result.is_err() {
            self.alive.store(false, Ordering::SeqCst);
        }
        result
    }

    pub fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        let mut child = self.child.lock().unwrap();
        if let Some(child) = child.as_mut() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                self.alive.store(false, Ordering::SeqCst);
                return false;
            }
        }
        true
    }

    /// The end of what the peer wrote to stderr.
    pub fn stderr_tail(&self) -> String {
        self.stderr.lock().unwrap().trim().to_string()
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.lock().unwrap().as_ref().map(Child::id)
    }

    /// Stop the peer now (and its process group on Unix).
    pub fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(mut child) = self.child.lock().unwrap().take() {
            #[cfg(unix)]
            unsafe {
                // SAFETY: plain syscall on the child's own process group.
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Framed {
    fn drop(&mut self) {
        self.kill();
    }
}

fn command(spawn: &Spawn) -> Command {
    let mut cmd = Command::new(&spawn.program);
    cmd.args(&spawn.args).current_dir(&spawn.cwd);
    for (key, value) in &spawn.env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

/// Start a program whose stdout is not the protocol (an adapter that
/// listens on a port), keeping its stderr for messages.
pub fn spawn_listener(spawn: &Spawn) -> io::Result<(Child, Arc<Mutex<String>>)> {
    let mut child = command(spawn).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let log = Arc::new(Mutex::new(String::new()));
    if let Some(pipe) = child.stderr.take() {
        drain_stderr(pipe, log.clone());
    }
    if let Some(pipe) = child.stdout.take() {
        drain_stderr(pipe, log.clone());
    }
    Ok((child, log))
}

fn drain_stderr(pipe: impl Read + Send + 'static, tail: Arc<Mutex<String>>) {
    std::thread::Builder::new()
        .name("code-peer-stderr".into())
        .spawn(move || {
            let mut reader = BufReader::new(pipe);
            let mut line = String::new();
            while reader.read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
                let mut kept = tail.lock().unwrap();
                kept.push_str(&line);
                if kept.len() > STDERR_TAIL {
                    let cut = kept.len() - STDERR_TAIL;
                    let cut = (cut..kept.len()).find(|&i| kept.is_char_boundary(i)).unwrap_or(kept.len());
                    kept.drain(..cut);
                }
                line.clear();
            }
        })
        .ok();
}

fn start_reader(reader: Box<dyn Read + Send>, framed: &Arc<Framed>, inbox: Arc<dyn Inbox>) {
    let (alive, stderr) = (framed.alive.clone(), framed.stderr.clone());
    // Not kept alive by its reader: the last owner's drop stops the peer.
    let framed = Arc::downgrade(framed);
    std::thread::Builder::new()
        .name("code-peer-reader".into())
        .spawn(move || {
            let mut reader = BufReader::new(reader);
            while let Ok(Some(message)) = read_message(&mut reader) {
                let Some(from) = framed.upgrade() else { break };
                inbox.message(&from, message);
            }
            alive.store(false, Ordering::SeqCst);
            let tail = stderr.lock().unwrap().trim().to_string();
            inbox.closed(&tail);
        })
        .ok();
}

/// The next framed message. Lines that are not headers before a message
/// (a banner a wrapper printed to stdout) are skipped rather than fatal.
/// `Ok(None)` at end of stream.
pub fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    loop {
        let mut length: Option<usize> = None;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if length.is_some() {
                    break;
                }
                continue;
            }
            // The header may follow output that lacked a newline.
            let lower = trimmed.to_ascii_lowercase();
            if let Some(at) = lower.find("content-length:") {
                length = trimmed[at + "content-length:".len()..].trim().parse().ok();
            }
        }
        let length = length.unwrap_or(0);
        if length == 0 || length > MAX_MESSAGE {
            continue;
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body)?;
        match serde_json::from_slice::<Value>(&body) {
            Ok(value) => return Ok(Some(value)),
            Err(_) => continue,
        }
    }
}

/// Write one framed message (for in-process peers and tests).
pub fn write_message(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    writer.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())?;
    writer.write_all(&body)?;
    writer.flush()
}

/// Why a request failed.
#[derive(Debug, Clone)]
pub enum RpcError {
    Timeout,
    Closed(String),
    Server { code: i64, message: String },
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::Timeout => write!(f, "timed out"),
            RpcError::Closed(tail) if tail.is_empty() => write!(f, "the server exited"),
            RpcError::Closed(tail) => write!(f, "the server exited: {}", last_lines(tail, 3)),
            RpcError::Server { code, message } => write!(f, "{message} ({code})"),
        }
    }
}

pub fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join(" | ")
}

type Pending = Mutex<HashMap<i64, tokio::sync::oneshot::Sender<Result<Value, RpcError>>>>;
pub type RequestHandler = Box<dyn Fn(&str, &Value) -> Result<Value, (i64, String)> + Send + Sync>;
pub type NotificationHandler = Box<dyn Fn(&str, &Value) + Send + Sync>;

/// A JSON-RPC 2.0 peer (language servers).
pub struct Rpc {
    shared: Arc<RpcShared>,
    framed: Arc<Framed>,
}

struct RpcShared {
    pending: Pending,
    next_id: AtomicI64,
    on_request: RequestHandler,
    on_notification: NotificationHandler,
}

impl Inbox for RpcShared {
    fn message(&self, from: &Framed, message: Value) {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            (Some(method), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let reply = match (self.on_request)(method, &params) {
                    Ok(result) => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Err((code, text)) => serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}}),
                };
                let _ = from.send(&reply);
            }
            (Some(method), None) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                (self.on_notification)(method, &params);
            }
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { return };
                let Some(sender) = self.pending.lock().unwrap().remove(&id) else { return };
                let result = match message.get("error") {
                    Some(error) if !error.is_null() => Err(RpcError::Server {
                        code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: error.get("message").and_then(Value::as_str).unwrap_or("error").to_string(),
                    }),
                    _ => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = sender.send(result);
            }
            (None, None) => {}
        }
    }

    fn closed(&self, stderr: &str) {
        for (_, sender) in self.pending.lock().unwrap().drain() {
            let _ = sender.send(Err(RpcError::Closed(stderr.to_string())));
        }
    }
}

impl Rpc {
    fn shared(on_request: RequestHandler, on_notification: NotificationHandler) -> Arc<RpcShared> {
        Arc::new(RpcShared {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicI64::new(1),
            on_request,
            on_notification,
        })
    }

    pub fn spawn(spawn: &Spawn, on_request: RequestHandler, on_notification: NotificationHandler) -> io::Result<Rpc> {
        let shared = Self::shared(on_request, on_notification);
        let framed = Framed::spawn(spawn, shared.clone())?;
        Ok(Rpc { shared, framed })
    }

    pub fn over_streams(reader: Box<dyn Read + Send>, writer: Box<dyn Write + Send>, on_request: RequestHandler, on_notification: NotificationHandler) -> Rpc {
        let shared = Self::shared(on_request, on_notification);
        let framed = Framed::from_streams(reader, writer, shared.clone());
        Rpc { shared, framed }
    }

    /// Send a request and wait at most `timeout` for its reply; a timed-out
    /// request is cancelled.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError> {
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.shared.pending.lock().unwrap().insert(id, tx);
        let message = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.framed.send(&message).is_err() {
            self.shared.pending.lock().unwrap().remove(&id);
            return Err(RpcError::Closed(self.framed.stderr_tail()));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(RpcError::Closed(self.framed.stderr_tail())),
            Err(_) => {
                self.shared.pending.lock().unwrap().remove(&id);
                let _ = self.notify("$/cancelRequest", serde_json::json!({"id": id}));
                Err(RpcError::Timeout)
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        self.framed.send(&serde_json::json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    pub fn is_alive(&self) -> bool {
        self.framed.is_alive()
    }

    pub fn stderr_tail(&self) -> String {
        self.framed.stderr_tail()
    }

    pub fn kill(&self) {
        self.framed.kill();
    }
}

/// `file:///a/b%20c.rs` for a path.
pub fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b':' if cfg!(windows) => out.push(':'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The path of a `file://` URI.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let text = String::from_utf8(out).ok()?;
    // `/C:/x` on Windows.
    let text = if cfg!(windows) && text.len() > 2 && text.as_bytes()[2] == b':' { text[1..].to_string() } else { text };
    Some(PathBuf::from(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_junk_before_headers_is_skipped() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(b"running 1 test\nsome banner\nno newline: ");
        write_message(&mut buffer, &serde_json::json!({"a": 1})).unwrap();
        write_message(&mut buffer, &serde_json::json!({"b": "\u{e9}"})).unwrap();
        let mut reader = BufReader::new(&buffer[..]);
        assert_eq!(read_message(&mut reader).unwrap().unwrap()["a"], 1);
        assert_eq!(read_message(&mut reader).unwrap().unwrap()["b"], "\u{e9}");
        assert!(read_message(&mut reader).unwrap().is_none());
    }

    #[test]
    fn uris_round_trip() {
        let path = Path::new("/tmp/a b/c#d.rs");
        let uri = path_to_uri(path);
        assert_eq!(uri, "file:///tmp/a%20b/c%23d.rs");
        assert_eq!(uri_to_path(&uri).unwrap(), path);
        assert_eq!(uri_to_path("file:///x/%C3%A9.rs").unwrap(), Path::new("/x/\u{e9}.rs"));
    }

    #[tokio::test]
    async fn rpc_requests_get_replies_and_server_requests_are_answered() {
        let (client_read, server_write) = std::io::pipe().unwrap();
        let (server_read, client_write) = std::io::pipe().unwrap();
        // A tiny echo server on a thread: replies to requests, asks one back.
        let server = std::thread::spawn(move || {
            let mut reader = BufReader::new(server_read);
            let mut writer = server_write;
            write_message(&mut writer, &serde_json::json!({"jsonrpc": "2.0", "id": 99, "method": "workspace/configuration", "params": {}})).unwrap();
            let mut answered = false;
            let mut echoed = false;
            while !(answered && echoed) {
                let Some(message) = read_message(&mut reader).unwrap() else { break };
                if message.get("id") == Some(&serde_json::json!(99)) {
                    assert_eq!(message["result"], serde_json::json!([null]));
                    answered = true;
                } else if message.get("method").and_then(Value::as_str) == Some("echo") {
                    write_message(&mut writer, &serde_json::json!({"jsonrpc": "2.0", "id": message["id"], "result": message["params"]})).unwrap();
                    echoed = true;
                }
            }
        });
        let rpc = Rpc::over_streams(
            Box::new(client_read),
            Box::new(client_write),
            Box::new(|method, _| if method == "workspace/configuration" { Ok(serde_json::json!([null])) } else { Err((-32601, "no".into())) }),
            Box::new(|_, _| {}),
        );
        let reply = rpc.request("echo", serde_json::json!({"x": 5}), Duration::from_secs(5)).await.unwrap();
        assert_eq!(reply["x"], 5);
        server.join().unwrap();
        // The server is gone: a request fails fast instead of hanging.
        let err = rpc.request("echo", serde_json::json!({}), Duration::from_secs(5)).await.unwrap_err();
        assert!(matches!(err, RpcError::Closed(_) | RpcError::Timeout), "{err:?}");
    }

    /// A server may ask something the moment it starts. The reply was lost
    /// when that came before the client had stored its connection, and the
    /// server waited for it forever.
    #[test]
    fn a_request_sent_before_the_client_is_ready_is_answered() {
        for round in 0..200 {
            let (client_read, mut server_write) = std::io::pipe().unwrap();
            let (server_read, client_write) = std::io::pipe().unwrap();
            write_message(&mut server_write, &serde_json::json!({"jsonrpc": "2.0", "id": round, "method": "early", "params": {}})).unwrap();
            let rpc = Rpc::over_streams(Box::new(client_read), Box::new(client_write), Box::new(|_, _| Ok(Value::Null)), Box::new(|_, _| {}));
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(read_message(&mut BufReader::new(server_read)).unwrap()));
            let reply = rx.recv_timeout(Duration::from_secs(30)).expect("no reply").expect("connection closed");
            assert_eq!(reply["id"], round);
            drop(rpc);
        }
    }
}
