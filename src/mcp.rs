//! Model Context Protocol client over stdio (newline-delimited JSON-RPC 2.0)
//! and Streamable HTTP (JSON or SSE responses, optional session id). Supports
//! tool discovery/calls and resources. Servers come and go while a session
//! runs; one that does not work says why in its own words, so that whoever
//! made it can mend it.

use crate::config::VERSION;
use crate::context::McpServerConfig;
use crate::provider::{Block, ToolDef};
use crate::tools::ToolOutcome;
use futures_util::future::BoxFuture;
use anyhow::{anyhow, Context as _, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Clone, Debug)]
pub struct McpToolInfo {
    pub server: String,
    pub original_name: String,
    pub full_name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct McpServerStatus {
    pub name: String,
    pub status: String,
    pub tools: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// How long the first answers of a server may take: at the start the person
/// waits for them, later nobody does, and a program that is fetched before
/// it first runs takes a while.
const AT_START: Duration = Duration::from_secs(25);
const LATER: Duration = Duration::from_secs(120);

/// What a server writes beside its answers: its errors and its log. The last
/// of it is kept.
#[derive(Clone, Default)]
struct Aside(Arc<std::sync::Mutex<(Vec<u8>, usize)>>);

impl Aside {
    const KEPT: usize = 4_000;

    fn of(stderr: ChildStderr) -> Self {
        let aside = Self::default();
        let to = aside.clone();
        tokio::spawn(async move {
            let (mut from, mut part) = (stderr, [0u8; 4096]);
            while let Ok(read @ 1..) = from.read(&mut part).await {
                to.add(&part[..read]);
            }
        });
        aside
    }

    fn add(&self, bytes: &[u8]) {
        let mut kept = self.0.lock().unwrap_or_else(|p| p.into_inner());
        kept.0.extend_from_slice(bytes);
        kept.1 += bytes.len();
        let over = kept.0.len().saturating_sub(Self::KEPT);
        kept.0.drain(..over);
    }

    /// How much it has written up to now.
    fn at(&self) -> usize {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).1
    }

    /// What it wrote since `at`, as far as it is kept.
    fn since(&self, at: usize) -> String {
        let kept = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let new = (kept.1 - at.min(kept.1)).min(kept.0.len());
        String::from_utf8_lossy(&kept.0[kept.0.len() - new..]).trim().to_string()
    }
}

/// The line of an error text that says the most.
fn telling(text: &str) -> &str {
    let lines = || text.lines().map(str::trim).filter(|l| !l.is_empty());
    let says = |l: &&str| { let l = l.to_ascii_lowercase(); ["error", "exception", "panicked", "cannot", "not found"].iter().any(|w| l.contains(w)) };
    lines().filter(says).last().or(lines().last()).unwrap_or("")
}

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    aside: Aside,
    /// Where `aside` stood when the last request went out.
    asked_at: usize,
    /// It said that its tools are others now.
    tools_changed: bool,
}

impl McpClient {
    fn new(mut child: Child) -> Result<Self> {
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("MCP stdin unavailable"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("MCP stdout unavailable"))?;
        Ok(Self {
            aside: child.stderr.take().map(Aside::of).unwrap_or_default(),
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            asked_at: 0,
            tools_changed: false,
        })
    }

    /// After a request failed: whether the program still runs, and what it
    /// wrote meanwhile. One that ends takes a moment to be gone.
    async fn after(&mut self) -> String {
        let ended = tokio::time::timeout(Duration::from_millis(400), self.child.wait()).await.ok().and_then(|r| r.ok());
        let ended = ended.map(|status| match status.code() {
            Some(code) => format!(" Its program ended with exit code {code}."),
            None => " Its program was ended from outside.".to_string(),
        });
        // Its last words are on their way still.
        tokio::time::sleep(Duration::from_millis(60)).await;
        ended.unwrap_or_default() + &self.wrote()
    }

    /// What it wrote beside its answers since the last request.
    fn wrote(&self) -> String {
        let wrote = self.aside.since(self.asked_at);
        if wrote.is_empty() { String::new() } else { format!("\nIt wrote:\n{wrote}") }
    }

    async fn write_message(&mut self, value: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn read_message(&mut self) -> Result<Value> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = self.stdout.read_line(&mut line).await?;
            if read == 0 {
                return Err(anyhow!("it closed its output without an answer."));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.to_ascii_lowercase().starts_with("content-length:") {
                let length: usize = trimmed
                    .split_once(':')
                    .and_then(|(_, v)| v.trim().parse().ok())
                    .ok_or_else(|| anyhow!("invalid MCP Content-Length header"))?;
                // Consume remaining headers until the blank line.
                loop {
                    line.clear();
                    let read = self.stdout.read_line(&mut line).await?;
                    if read == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let mut buf = vec![0u8; length];
                self.stdout.read_exact(&mut buf).await?;
                return Ok(serde_json::from_slice(&buf)?);
            }
            match serde_json::from_str(trimmed) {
                Ok(message) => return Ok(message),
                // A line of its log among the answers says nothing of them.
                Err(_) if !trimmed.starts_with(['{', '[']) => self.aside.add(format!("{trimmed}\n").as_bytes()),
                Err(why) => return Err(anyhow!("its answer is no JSON on one line ({why}): {}", trimmed.chars().take(200).collect::<String>())),
            }
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.asked_at = if id == 1 { 0 } else { self.aside.at() };
        let sent = self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await;
        if sent.is_err() {
            return Err(anyhow!("it takes no requests any more."));
        }
        for _ in 0..200 {
            let message = self.read_message().await?;
            self.tools_changed |= message["method"] == "notifications/tools/list_changed";
            let message_id = message.get("id").and_then(|v| v.as_u64()).filter(|_| message.get("method").is_none());
            if message_id == Some(id) {
                if let Some(error) = message.get("error") {
                    let code = error.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
                    let text = error
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown MCP error");
                    return Err(anyhow!("MCP error {code}: {text}"));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
            // Ignore notifications and server-initiated requests we do not use.
        }
        Err(anyhow!("MCP server sent too many unrelated messages"))
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }
}

struct HttpMcpClient {
    http: reqwest::Client,
    url: String,
    headers: HashMap<String, String>,
    session_id: Option<String>,
    next_id: u64,
}

impl HttpMcpClient {
    fn new(url: String, headers: HashMap<String, String>) -> Result<Self> {
        let http = crate::provider::reach::lasting(reqwest::Client::builder())
            .user_agent(format!("meccha/{VERSION}"))
            .build()
            .map_err(|e| anyhow!("building HTTP MCP client: {e}"))?;
        Ok(Self {
            http,
            url,
            headers,
            session_id: None,
            next_id: 1,
        })
    }

    fn apply_headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut has_accept = false;
        for (key, value) in &self.headers {
            if key.eq_ignore_ascii_case("accept") {
                has_accept = true;
            }
            if key.eq_ignore_ascii_case("content-type")
                || key.eq_ignore_ascii_case("mcp-protocol-version")
                || key.eq_ignore_ascii_case("mcp-session-id")
            {
                continue;
            }
            request = request.header(key, value);
        }
        if !has_accept {
            request = request.header("Accept", "application/json, text/event-stream");
        }
        request = request
            .header("Content-Type", "application/json")
            .header("MCP-Protocol-Version", "2025-06-18");
        if let Some(session_id) = &self.session_id {
            request = request.header("Mcp-Session-Id", session_id);
        }
        request
    }

    async fn post(&mut self, body: Value, expect_response: bool) -> Result<Value> {
        let response = self
            .apply_headers(self.http.post(&self.url))
            .json(&body)
            .send()
            .await
            .with_context(|| format!("HTTP MCP request to {} failed", self.url))?;
        if let Some(session_id) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            if self.session_id.is_none() {
                self.session_id = Some(session_id.to_string());
            }
        }
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let text = response.text().await?;
        if !status.is_success() {
            return Err(anyhow!(
                "HTTP {} from MCP server: {}",
                status.as_u16(),
                text.trim().chars().take(300).collect::<String>()
            ));
        }
        if !expect_response {
            return Ok(Value::Null);
        }
        let id = body.get("id").and_then(|v| v.as_u64());
        if content_type.contains("text/event-stream")
            || text.lines().any(|l| l.trim_start().starts_with("data:"))
        {
            parse_sse_response(&text, id)
        } else if text.trim().is_empty() {
            Err(anyhow!("MCP server returned no response body"))
        } else {
            let value: Value = serde_json::from_str(&text).with_context(|| {
                format!(
                    "MCP server returned non-JSON body: {}",
                    text.chars().take(200).collect::<String>()
                )
            })?;
            extract_jsonrpc_result(value, id)
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.post(body, true).await
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.post(body, false).await?;
        Ok(())
    }
}

fn jsonrpc_result(message: &Value, id: Option<u64>) -> Option<Result<Value>> {
    let message_id = message.get("id").and_then(|v| v.as_u64());
    if id.is_some() && message_id != id {
        return None;
    }
    if id.is_none() && message_id.is_none() {
        return None;
    }
    if let Some(error) = message.get("error") {
        let code = error.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        let text = error
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown MCP error");
        return Some(Err(anyhow!("MCP error {code}: {text}")));
    }
    Some(Ok(message.get("result").cloned().unwrap_or(Value::Null)))
}

fn extract_jsonrpc_result(value: Value, id: Option<u64>) -> Result<Value> {
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(result) = jsonrpc_result(&item, id) {
                    return result;
                }
            }
            Err(anyhow!("MCP response did not match request id"))
        }
        other => jsonrpc_result(&other, id)
            .unwrap_or_else(|| Err(anyhow!("MCP response did not match request id"))),
    }
}

fn parse_sse_response(text: &str, id: Option<u64>) -> Result<Value> {
    let mut events: Vec<String> = Vec::new();
    let mut data: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("data:") {
            data.push(rest.trim_start().to_string());
        } else if line.is_empty() && !data.is_empty() {
            events.push(data.join("\n"));
            data.clear();
        }
    }
    if !data.is_empty() {
        events.push(data.join("\n"));
    }
    let mut matched: Option<Result<Value>> = None;
    for event in events {
        let Ok(value) = serde_json::from_str::<Value>(&event) else {
            continue;
        };
        match value {
            Value::Array(items) => {
                for item in items {
                    if let Some(result) = jsonrpc_result(&item, id) {
                        matched = Some(result);
                        break;
                    }
                }
            }
            other => {
                if let Some(result) = jsonrpc_result(&other, id) {
                    matched = Some(result);
                }
            }
        }
        if matched.is_some() {
            break;
        }
    }
    matched.unwrap_or_else(|| Err(anyhow!("MCP SSE stream had no matching response")))
}

enum AnyMcpClient {
    Stdio(McpClient),
    Http(HttpMcpClient),
}

impl AnyMcpClient {
    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        match self {
            AnyMcpClient::Stdio(client) => client.request(method, params).await,
            AnyMcpClient::Http(client) => client.request(method, params).await,
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        match self {
            AnyMcpClient::Stdio(client) => client.notify(method, params).await,
            AnyMcpClient::Http(client) => client.notify(method, params).await,
        }
    }

    /// What there is to say after a request failed.
    async fn after(&mut self) -> String {
        match self {
            AnyMcpClient::Stdio(client) => client.after().await,
            AnyMcpClient::Http(_) => String::new(),
        }
    }

    /// Its tools are others since the last look at them.
    fn tools_changed(&mut self) -> bool {
        match self {
            AnyMcpClient::Stdio(client) => std::mem::take(&mut client.tools_changed),
            AnyMcpClient::Http(_) => false,
        }
    }
}

/// A server that runs.
struct McpServer {
    name: String,
    client: Mutex<AnyMcpClient>,
}

/// One server, running or not.
#[derive(Clone)]
struct Known {
    config: McpServerConfig,
    server: Option<Arc<McpServer>>,
    /// What it has, or had when it last ran.
    tools: Vec<McpToolInfo>,
    /// Why it does not run, in full.
    error: Option<String>,
}

#[derive(Default)]
struct Live {
    servers: BTreeMap<String, Known>,
    /// Tools that a server had and has no more: an agent whose list was sent
    /// with them keeps them in it.
    past: BTreeMap<String, McpToolInfo>,
    warnings: Vec<String>,
}

#[derive(Default)]
pub struct McpManager {
    live: RwLock<Live>,
}

fn def(tool: &McpToolInfo) -> ToolDef {
    ToolDef::new(&tool.full_name, &format!("[MCP server: {}] {}", tool.server, tool.description), tool.input_schema.clone())
}

impl McpManager {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, Live> {
        self.live.read().unwrap_or_else(|p| p.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Live> {
        self.live.write().unwrap_or_else(|p| p.into_inner())
    }

    pub async fn connect_all(
        configs: &BTreeMap<String, McpServerConfig>,
        cwd: &std::path::Path,
    ) -> Self {
        let manager = Self::default();
        // Side by side: a session waits for the slowest, not for the sum.
        let wanted = configs.iter().filter(|(_, config)| !config.disabled).map(|(name, config)| manager.start(name, config, cwd, AT_START));
        let connected: Vec<(&String, Result<(), String>)> = configs.keys().filter(|name| !configs[*name].disabled).zip(futures_util::future::join_all(wanted).await).collect();
        let mut live = manager.write();
        live.warnings.extend(crate::security::mcp_pin::drain_warnings());
        for (name, connected) in connected {
            if let Err(why) = connected {
                live.warnings.push(format!("MCP server '{name}' unavailable: {}", why.lines().next().unwrap_or("")));
            }
        }
        drop(live);
        manager
    }

    /// Start a server in the running session, or start it anew. The error is
    /// in full, with what the server wrote.
    pub async fn connect(&self, name: &str, config: &McpServerConfig, cwd: &Path) -> Result<Vec<ToolDef>, String> {
        self.start(name, config, cwd, LATER).await?;
        let changed = crate::security::mcp_pin::drain_warnings();
        self.write().warnings.extend(changed);
        Ok(self.defs_of(name))
    }

    async fn start(&self, name: &str, config: &McpServerConfig, cwd: &Path, patience: Duration) -> Result<(), String> {
        if crate::security::mcp_pin::ambiguous_name(name) {
            return Err("a server's name may not contain `__`".into());
        }
        // The old one goes first: both may want the same port or file.
        self.disconnect(name);
        let connected = connect_server(name, config, cwd, patience).await;
        let mut live = self.write();
        let mut known = Known { config: config.clone(), server: None, tools: Vec::new(), error: None };
        let result = match connected {
            Ok((server, tools)) => {
                tools.iter().for_each(|t| { live.past.remove(&t.full_name); });
                (known.server, known.tools) = (Some(Arc::new(server)), tools);
                Ok(())
            }
            Err(why) => {
                known.error = Some(why.clone());
                Err(why)
            }
        };
        live.servers.insert(name.to_string(), known);
        result
    }

    /// Stop a server; its tools are gone. Whether there was one.
    pub fn disconnect(&self, name: &str) -> bool {
        let mut live = self.write();
        let Some(known) = live.servers.remove(name) else { return false };
        live.past.extend(known.tools.into_iter().map(|t| (t.full_name.clone(), t)));
        true
    }

    /// How a server is started.
    pub fn config(&self, name: &str) -> Option<McpServerConfig> {
        self.read().servers.get(name).map(|k| k.config.clone())
    }

    pub fn warnings(&self) -> Vec<String> {
        self.read().warnings.clone()
    }

    /// The tools of all servers, by name.
    pub fn tool_defs(&self) -> Vec<ToolDef> {
        let live = self.read();
        let all: BTreeMap<&str, &McpToolInfo> = live.servers.values().filter(|k| k.server.is_some()).flat_map(|k| &k.tools).map(|t| (t.full_name.as_str(), t)).collect();
        all.into_values().map(def).collect()
    }

    /// Those that are no longer there.
    pub fn past_defs(&self) -> Vec<ToolDef> {
        self.read().past.values().map(def).collect()
    }

    pub fn defs_of(&self, server: &str) -> Vec<ToolDef> {
        self.read().servers.get(server).filter(|k| k.server.is_some()).map(|k| k.tools.iter().map(def).collect()).unwrap_or_default()
    }

    /// The names of a server's tools, as the server gives them.
    pub fn tools_of(&self, server: &str) -> Vec<String> {
        self.read().servers.get(server).map(|k| k.tools.iter().map(|t| t.original_name.clone()).collect()).unwrap_or_default()
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    fn find(&self, full_name: &str) -> Option<(Arc<McpServer>, McpToolInfo)> {
        self.read().servers.values().find_map(|k| Some((k.server.clone()?, k.tools.iter().find(|t| t.full_name == full_name)?.clone())))
    }

    /// Why a tool that looks like a server's cannot be called.
    pub fn why_not(&self, full_name: &str) -> String {
        let live = self.read();
        let server = full_name.strip_prefix("mcp__").and_then(|rest| rest.split("__").next()).unwrap_or("");
        let Some(known) = live.servers.get(server) else {
            let there: Vec<&str> = live.servers.keys().map(String::as_str).collect();
            return format!("There is no tool server '{server}' here{}", if there.is_empty() { ".".into() } else { format!("; there is {}.", there.join(", ")) });
        };
        match &known.error {
            Some(why) => format!("The tool server {server} does not run: {why}\nOnce that is mended, Plugins connect starts it anew."),
            None => format!("The tool server {server} has no such tool. It has: {}.", known.tools.iter().map(|t| t.full_name.as_str()).collect::<Vec<_>>().join(", ")),
        }
    }

    pub fn is_mcp_tool(name: &str) -> bool {
        name.starts_with("mcp__")
    }

    /// Pictures, sound and other files in the answer are saved under `keep`.
    pub async fn call_tool(&self, full_name: &str, input: &Value, keep: &Path) -> Result<ToolOutcome> {
        let (server, tool) = self.find(full_name).ok_or_else(|| anyhow!("{}", self.why_not(full_name)))?;
        let arguments = if input.is_object() { input.clone() } else { json!({}) };
        let mut client = server.client.lock().await;
        let result = tokio::time::timeout(
            Duration::from_secs(300),
            client.request(
                "tools/call",
                json!({"name": tool.original_name, "arguments": arguments}),
            ),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow!("no answer in five minutes.")));
        let result = match result {
            Ok(result) => result,
            Err(why) => {
                let after = client.after().await;
                // One whose program is gone answers no more calls.
                if after.starts_with(" Its program") {
                    self.lost(&server, &format!("{why}{after}"));
                    return Err(anyhow!("{}: {why}{after}\nOnce that is mended, Plugins connect starts it anew.", server.name));
                }
                return Err(anyhow!("{}: {why}{after}", server.name));
            }
        };
        if client.tools_changed() {
            if let Ok(tools) = list_tools(&mut client, &server.name, LATER).await {
                self.has_now(&server, tools);
            }
        }
        let mut outcome = tool_result(&result, keep);
        if let (true, AnyMcpClient::Stdio(client)) = (outcome.is_error, &*client) {
            outcome.output.push_str(&client.wrote());
        }
        Ok(outcome)
    }

    /// `server` ended by itself.
    fn lost(&self, server: &Arc<McpServer>, why: &str) {
        self.change(server, |known, past| {
            (known.server, known.error) = (None, Some(why.to_string()));
            past.extend(known.tools.iter().map(|t| (t.full_name.clone(), t.clone())));
        });
    }

    /// `server` says that its tools are these now.
    fn has_now(&self, server: &Arc<McpServer>, tools: Vec<McpToolInfo>) {
        self.change(server, |known, past| {
            past.extend(std::mem::replace(&mut known.tools, tools).into_iter().map(|t| (t.full_name.clone(), t)));
            known.tools.iter().for_each(|t| { past.remove(&t.full_name); });
        });
    }

    /// Change what is known of `server`, if it is still the one in use.
    fn change(&self, server: &Arc<McpServer>, change: impl FnOnce(&mut Known, &mut BTreeMap<String, McpToolInfo>)) {
        let mut live = self.write();
        let Live { servers, past, .. } = &mut *live;
        if let Some(known) = servers.get_mut(&server.name).filter(|k| k.server.as_ref().is_some_and(|s| Arc::ptr_eq(s, server))) {
            change(known, past);
        }
    }

    /// Every server, also one that does not run.
    pub fn statuses(&self) -> Vec<McpServerStatus> {
        self.read().servers.iter().map(|(name, known)| McpServerStatus {
            name: name.clone(),
            status: if known.server.is_some() { "connected" } else { "error" }.to_string(),
            tools: if known.server.is_some() { known.tools.len() } else { 0 },
            error: known.error.as_ref().map(|why| why.lines().next().unwrap_or("").to_string()),
        }).collect()
    }

    fn running(&self) -> Vec<Arc<McpServer>> {
        self.read().servers.values().filter_map(|k| k.server.clone()).collect()
    }

    pub async fn list_resources(&self, server_filter: Option<&str>) -> Result<String> {
        let mut out = Vec::new();
        for server in &self.running() {
            if let Some(filter) = server_filter {
                if server.name != filter {
                    continue;
                }
            }
            let mut client = server.client.lock().await;
            match tokio::time::timeout(
                Duration::from_secs(30),
                client.request("resources/list", json!({})),
            )
            .await
            {
                Ok(Ok(result)) => {
                    if let Some(resources) = result.get("resources").and_then(|v| v.as_array()) {
                        for resource in resources {
                            out.push(json!({
                                "server": server.name,
                                "uri": resource.get("uri"),
                                "name": resource.get("name"),
                                "description": resource.get("description"),
                                "mimeType": resource.get("mimeType"),
                            }));
                        }
                    }
                }
                Ok(Err(err)) => {
                    return Err(anyhow!("resources/list failed on '{}': {err}", server.name));
                }
                Err(_) => return Err(anyhow!("resources/list timed out on '{}'", server.name)),
            }
        }
        Ok(serde_json::to_string_pretty(&out)?)
    }

    pub async fn read_resource(&self, server_name: &str, uri: &str, keep: &Path) -> Result<ToolOutcome> {
        let server = self
            .running()
            .into_iter()
            .find(|s| s.name == server_name)
            .ok_or_else(|| anyhow!("MCP server '{server_name}' not found"))?;
        let mut client = server.client.lock().await;
        let result = tokio::time::timeout(
            Duration::from_secs(60),
            client.request("resources/read", json!({"uri": uri})),
        )
        .await
        .map_err(|_| anyhow!("resources/read timed out on '{server_name}'"))??;
        let mut answer = Answer::new(keep);
        for item in result.get("contents").and_then(|v| v.as_array()).into_iter().flatten() {
            match item.get("text").and_then(|v| v.as_str()) {
                Some(text) => answer.parts.push(text.to_string()),
                None => answer.file("resource", item, "blob"),
            }
        }
        Ok(answer.outcome(&result, false))
    }
}

/// What a server answered, on its way to the model. Files are saved, so they
/// can be opened, changed and used, and the first picture is also shown.
struct Answer<'a> {
    keep: &'a Path,
    parts: Vec<String>,
    image: Option<Block>,
}

impl<'a> Answer<'a> {
    fn new(keep: &'a Path) -> Self {
        Self { keep, parts: Vec::new(), image: None }
    }

    /// One picture, sound or other file, given as base64 under `field`.
    fn file(&mut self, what: &str, item: &Value, field: &str) {
        let mime = item.get("mimeType").and_then(|v| v.as_str()).unwrap_or("application/octet-stream");
        let about = match item.get("uri").and_then(|v| v.as_str()) {
            Some(uri) => format!("{what} {uri} ({mime})"),
            None => format!("{what} ({mime})"),
        };
        let Some(data) = item.get(field).and_then(|v| v.as_str()) else {
            self.parts.push(format!("[{about}: the server sent no data]"));
            return;
        };
        let Some(bytes) = crate::tools::picture::decoded(data) else {
            self.parts.push(format!("[{about}: its data could not be read as base64]"));
            return;
        };
        let info = crate::tools::fs_tools::image_info(&bytes);
        // The name is ours: nothing a server sends chooses where a file goes.
        let name = format!("mcp-{}.{}", uuid::Uuid::new_v4().simple(), extension(info.map_or(mime, |i| i.0)));
        let path = self.keep.join(name);
        if let Err(err) = std::fs::create_dir_all(self.keep).and_then(|()| std::fs::write(&path, &bytes)) {
            self.parts.push(format!("[{about}, {} bytes, could not be saved: {err}]", bytes.len()));
            return;
        }
        let size = info.map(|(_, w, h)| format!("{w}x{h} pixels, ")).unwrap_or_default();
        let mut line = format!("[{about}, {size}{} bytes, saved to {}", bytes.len(), path.display());
        if info.is_some() {
            match crate::tools::browser::image_block(&path) {
                Ok(block) if self.image.is_none() => {
                    self.image = Some(block);
                    line.push_str("; shown below");
                }
                _ => line.push_str("; Read it to look at it"),
            }
        }
        line.push(']');
        self.parts.push(line);
    }

    fn outcome(self, result: &Value, is_error: bool) -> ToolOutcome {
        let mut output = self.parts.join("\n");
        if output.is_empty() {
            let rest = result.get("structuredContent").unwrap_or(result);
            output = serde_json::to_string_pretty(rest).unwrap_or_default();
        }
        ToolOutcome { output, is_error, image: self.image }
    }
}

/// A file name ending for a media type. An unknown one gets `bin`.
fn extension(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/ogg" => "ogg",
        "audio/flac" | "audio/x-flac" => "flac",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "model/gltf-binary" => "glb",
        "model/gltf+json" => "gltf",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "application/json" => "json",
        _ => "bin",
    }
}

fn tool_result(result: &Value, keep: &Path) -> ToolOutcome {
    let is_error = result.get("isError").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut answer = Answer::new(keep);
    for item in result.get("content").and_then(|v| v.as_array()).into_iter().flatten() {
        match item.get("type").and_then(|v| v.as_str()).unwrap_or("") {
            "text" => {
                if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                    answer.parts.push(text.to_string());
                }
            }
            "image" => answer.file("image", item, "data"),
            "audio" => answer.file("sound", item, "data"),
            "resource" => {
                let resource = item.get("resource").unwrap_or(&Value::Null);
                match resource.get("text").and_then(|v| v.as_str()) {
                    Some(text) => answer.parts.push(format!(
                        "[resource {}]\n{text}",
                        resource.get("uri").and_then(|v| v.as_str()).unwrap_or("")
                    )),
                    None => answer.file("resource", resource, "blob"),
                }
            }
            "resource_link" => answer.parts.push(format!(
                "[resource link {}]",
                item.get("uri").and_then(|v| v.as_str()).unwrap_or("")
            )),
            _ => answer.parts.push(item.to_string()),
        }
    }
    answer.outcome(result, is_error)
}

/// How a server is started or where it is, on one line.
pub fn typed(config: &McpServerConfig) -> String {
    match &config.command {
        Some(program) => std::iter::once(program).chain(&config.args).map(|w| crate::code::shell_word(w)).collect::<Vec<_>>().join(" "),
        None => config.url.clone().unwrap_or_default(),
    }
}

/// The same with the values it is given, as the command it is judged as.
pub fn command_line(config: &McpServerConfig) -> String {
    let mut env: Vec<String> = config.env.iter().map(|(k, v)| format!("{k}={} ", crate::code::shell_word(v))).collect();
    env.sort();
    env.concat() + &typed(config)
}

fn connect_server<'a>(
    name: &'a str,
    config: &'a McpServerConfig,
    cwd: &'a std::path::Path,
    patience: Duration,
) -> BoxFuture<'a, Result<(McpServer, Vec<McpToolInfo>), String>> {
    Box::pin(async move {
        let mut client = open(config, cwd).map_err(|why| format!("{why:#}"))?;
        match greet(&mut client, name, patience).await {
            Ok((tools, listed)) => {
                let pin_warnings = crate::security::mcp_pin::observe_server(&crate::security::mcp_pin::server_key(name, config), &listed);
                crate::security::mcp_pin::queue_warnings(pin_warnings);
                Ok((McpServer { name: name.to_string(), client: Mutex::new(client) }, tools))
            }
            Err(why) => {
                let after = client.after().await;
                let (first, wrote) = after.split_once("\nIt wrote:\n").unwrap_or((after.as_str(), ""));
                let telling = if wrote.is_empty() { String::new() } else { format!(" {}\nIt wrote:\n{wrote}", telling(wrote)) };
                Err(format!("`{}` gave no list of tools: {why:#}{first}{telling}", typed(config)))
            }
        }
    })
}

/// Start the program, or get ready to ask the address.
fn open(config: &McpServerConfig, cwd: &Path) -> Result<AnyMcpClient> {
    let is_http = config.url.is_some()
        || matches!(
            config.kind.as_deref(),
            Some("http") | Some("sse") | Some("streamable-http")
        );
    Ok(if is_http {
        let url = config
            .url
            .clone()
            .ok_or_else(|| anyhow!("no url configured for HTTP MCP server"))?;
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(anyhow!("MCP url must start with http:// or https://"));
        }
        AnyMcpClient::Http(HttpMcpClient::new(url, config.headers.clone())?)
    } else {
        let command = config
            .command
            .as_deref()
            .ok_or_else(|| anyhow!("no command configured for stdio MCP server"))?;
        let mut process = Command::new(meccha_sys::path::to_start(command));
        // A clean environment: the basics, the server's own `env`, and
        // what `passEnv` names; never the user's tokens by default (V8).
        process
            .args(&config.args)
            .env_clear()
            .envs(crate::security::mcp_pin::server_env(config))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = process.spawn().map_err(|why| match why.kind() {
            std::io::ErrorKind::NotFound => anyhow!("the program {command} was not found on this computer"),
            _ => anyhow!("the program {command} could not be started: {why}"),
        })?;
        AnyMcpClient::Stdio(McpClient::new(child)?)
    })
}

/// What the server said about each tool, for pinning (security::mcp_pin).
type Listed = Vec<(String, String, String, Value)>;

async fn greet(client: &mut AnyMcpClient, name: &str, patience: Duration) -> Result<(Vec<McpToolInfo>, Listed)> {
    tokio::time::timeout(
        patience,
        client.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "meccha", "version": VERSION},
            }),
        ),
    )
    .await
    .map_err(|_| anyhow!("no answer to `initialize` in {} seconds.", patience.as_secs()))
    .and_then(|r| r)?;
    client.notify("notifications/initialized", json!({})).await?;
    list_with_facts(client, name, patience).await
}

async fn list_tools(client: &mut AnyMcpClient, name: &str, patience: Duration) -> Result<Vec<McpToolInfo>> {
    Ok(list_with_facts(client, name, patience).await?.0)
}

async fn list_with_facts(client: &mut AnyMcpClient, name: &str, patience: Duration) -> Result<(Vec<McpToolInfo>, Listed)> {
    let mut tools = Vec::new();
    let mut listed: Listed = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let params = match &cursor {
            Some(c) => json!({"cursor": c}),
            None => json!({}),
        };
        let result = tokio::time::timeout(patience, client.request("tools/list", params))
            .await
            .map_err(|_| anyhow!("no answer to `tools/list` in {} seconds.", patience.as_secs()))??;
        if let Some(items) = result.get("tools").and_then(|v| v.as_array()) {
            for item in items {
                let Some(original_name) = item.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                // `mcp__a__b__c` could be server `a` or `a__b` (V8).
                if crate::security::mcp_pin::ambiguous_name(original_name) {
                    log::warn!("MCP server '{name}': tool name '{original_name}' skipped (names may not contain `__`)");
                    continue;
                }
                let description = item
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("MCP tool")
                    .to_string();
                let input_schema = item
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                listed.push((format!("mcp__{name}__{original_name}"), original_name.to_string(), description.clone(), item.clone()));
                tools.push(McpToolInfo {
                    server: name.to_string(),
                    original_name: original_name.to_string(),
                    full_name: format!("mcp__{name}__{original_name}"),
                    description,
                    input_schema,
                });
            }
        }
        cursor = result
            .get("nextCursor")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok((tools, listed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tempfile::tempdir;

    #[tokio::test]
    async fn stdio_server_lists_and_calls_tools() {
        let dir = tempdir().unwrap();
        let script = dir.path().join("mock_mcp.py");
        std::fs::write(
            &script,
            r#"import sys, json
for line in sys.stdin:
    line=line.strip()
    if not line: continue
    msg=json.loads(line)
    mid=msg.get("id"); method=msg.get("method")
    if method=="initialize":
        out={"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"mock","version":"1"}}}
    elif method=="tools/list":
        out={"jsonrpc":"2.0","id":mid,"result":{"tools":[{"name":"echo","description":"Echo text","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}}]}}
    elif method=="tools/call":
        text=msg.get("params",{}).get("arguments",{}).get("text","")
        out={"jsonrpc":"2.0","id":mid,"result":{"content":[{"type":"text","text":"echo:"+text}],"isError":False}}
    elif mid is None:
        continue
    else:
        out={"jsonrpc":"2.0","id":mid,"error":{"code":-32601,"message":"no such method"}}
    print(json.dumps(out), flush=True)
"#,
        )
        .unwrap();
        let mut configs = BTreeMap::new();
        configs.insert(
            "mock".to_string(),
            McpServerConfig {
                kind: Some("stdio".to_string()),
                command: Some("python3".to_string()),
                args: vec![script.to_string_lossy().to_string()],
                env: HashMap::new(),
                ..Default::default()
            },
        );
        let manager = McpManager::connect_all(&configs, dir.path()).await;
        assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());
        let defs = manager.tool_defs();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "mcp__mock__echo");
        assert_eq!(manager.tools_of("mock"), ["echo"]);
        let output = manager
            .call_tool("mcp__mock__echo", &json!({"text": "hi"}), dir.path())
            .await
            .unwrap();
        assert_eq!(output.output, "echo:hi");
        assert!(!output.is_error);
    }

    #[test]
    fn pictures_and_sounds_a_server_sends_are_kept_and_the_first_picture_is_shown() {
        use base64::Engine as _;
        let dir = tempdir().unwrap();
        let keep = dir.path().join("tool-output");
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(3, 2, image::Rgba([9, 8, 7, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let out = tool_result(
            &json!({"content": [
                {"type": "text", "text": "done"},
                {"type": "image", "mimeType": "image/png", "data": b64(png.get_ref())},
                {"type": "image", "mimeType": "image/png", "data": b64(png.get_ref())},
                {"type": "audio", "mimeType": "audio/wav", "data": b64(b"RIFFsound")},
                {"type": "resource", "resource": {"uri": "file:///../../evil.sh", "mimeType": "model/gltf-binary", "blob": b64(b"glTF")}},
            ]}),
            &keep,
        );
        assert!(out.image.is_some());
        assert_eq!(out.output.matches("shown below").count(), 1, "{}", out.output);
        assert_eq!(out.output.matches("Read it to look at it").count(), 1, "{}", out.output);
        assert!(!out.output.contains(&b64(png.get_ref())));
        let mut kinds: Vec<String> = std::fs::read_dir(&keep)
            .unwrap()
            .map(|e| e.unwrap().path().extension().unwrap().to_string_lossy().into_owned())
            .collect();
        kinds.sort();
        assert_eq!(kinds, ["glb", "png", "png", "wav"]);
    }

    #[test]
    fn a_servers_own_error_is_an_error() {
        let dir = tempdir().unwrap();
        let out = tool_result(&json!({"isError": true, "content": [{"type": "text", "text": "no such scene"}]}), dir.path());
        assert!(out.is_error);
        assert_eq!(out.output, "no such scene");
    }
}
