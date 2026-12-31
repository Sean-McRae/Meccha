//! Model Context Protocol client over stdio (newline-delimited JSON-RPC 2.0)
//! and Streamable HTTP (JSON or SSE responses, optional session id). Supports
//! tool discovery/calls and resources.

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
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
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

struct McpClient {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn new(mut child: Child) -> Result<Self> {
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("MCP stdin unavailable"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("MCP stdout unavailable"))?;
        Ok(Self {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        })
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
                return Err(anyhow!("MCP server closed stdout"));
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
            return serde_json::from_str(trimmed)
                .with_context(|| format!("MCP server wrote non-JSON output: {}", trimmed.chars().take(200).collect::<String>()));
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;
        for _ in 0..200 {
            let message = self.read_message().await?;
            let message_id = message.get("id").and_then(|v| v.as_u64());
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
}

pub struct McpServer {
    pub name: String,
    pub tools: Vec<McpToolInfo>,
    client: Mutex<AnyMcpClient>,
    error: Option<String>,
}

impl McpServer {
    pub fn status(&self) -> McpServerStatus {
        McpServerStatus {
            name: self.name.clone(),
            status: if self.error.is_some() { "error" } else { "connected" }.to_string(),
            tools: self.tools.len(),
            error: self.error.clone(),
        }
    }
}

pub struct McpManager {
    pub servers: Vec<Arc<McpServer>>,
    pub warnings: Vec<String>,
    index: BTreeMap<String, (Arc<McpServer>, McpToolInfo)>,
}

impl Default for McpManager {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            warnings: Vec::new(),
            index: BTreeMap::new(),
        }
    }
}

impl McpManager {
    pub async fn connect_all(
        configs: &BTreeMap<String, McpServerConfig>,
        cwd: &std::path::Path,
    ) -> Self {
        let mut manager = Self::default();
        // Side by side: a session waits for the slowest, not for the sum.
        let wanted = configs.iter().filter(|(_, config)| !config.disabled).map(|(name, config)| async move {
            if crate::security::mcp_pin::ambiguous_name(name) {
                return (name, None);
            }
            (name, Some(connect_server(name, config, cwd).await))
        });
        let connected = futures_util::future::join_all(wanted).await;
        manager.warnings.extend(crate::security::mcp_pin::drain_warnings());
        for (name, connected) in connected {
            match connected {
                None => manager.warnings.push(format!("MCP server '{name}' skipped: server names may not contain `__`")),
                Some(Ok((server, tools))) => {
                    let server = Arc::new(server);
                    for tool in tools {
                        manager.index.insert(tool.full_name.clone(), (server.clone(), tool));
                    }
                    manager.servers.push(server);
                }
                Some(Err(err)) => {
                    manager
                        .warnings
                        .push(format!("MCP server '{name}' unavailable: {err}"));
                }
            }
        }
        manager
    }

    pub fn tool_defs(&self) -> Vec<ToolDef> {
        self.index
            .values()
            .map(|(_, tool)| {
                ToolDef::new(
                    &tool.full_name,
                    &format!("[MCP server: {}] {}", tool.server, tool.description),
                    tool.input_schema.clone(),
                )
            })
            .collect()
    }

    /// The names of a server's tools, as the server gives them.
    pub fn tools_of(&self, server: &str) -> Vec<String> {
        self.servers.iter().filter(|s| s.name == server).flat_map(|s| s.tools.iter().map(|t| t.original_name.clone())).collect()
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    pub fn is_mcp_tool(name: &str) -> bool {
        name.starts_with("mcp__")
    }

    /// Pictures, sound and other files in the answer are saved under `keep`.
    pub async fn call_tool(&self, full_name: &str, input: &Value, keep: &Path) -> Result<ToolOutcome> {
        let (server, tool) = self
            .index
            .get(full_name)
            .cloned()
            .ok_or_else(|| anyhow!("MCP tool '{full_name}' not found"))?;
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
        .map_err(|_| anyhow!("MCP tool '{full_name}' timed out"))??;
        Ok(tool_result(&result, keep))
    }

    pub fn statuses(&self) -> Vec<McpServerStatus> {
        self.servers.iter().map(|s| s.status()).collect()
    }

    pub async fn list_resources(&self, server_filter: Option<&str>) -> Result<String> {
        let mut out = Vec::new();
        for server in &self.servers {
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
            .servers
            .iter()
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

fn connect_server<'a>(
    name: &'a str,
    config: &'a McpServerConfig,
    cwd: &'a std::path::Path,
) -> BoxFuture<'a, Result<(McpServer, Vec<McpToolInfo>)>> {
    Box::pin(connect_server_unboxed(name, config, cwd))
}

async fn connect_server_unboxed(
    name: &str,
    config: &McpServerConfig,
    cwd: &std::path::Path,
) -> Result<(McpServer, Vec<McpToolInfo>)> {
    let is_http = config.url.is_some()
        || matches!(
            config.kind.as_deref(),
            Some("http") | Some("sse") | Some("streamable-http")
        );
    let mut client = if is_http {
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
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let child = process
            .spawn()
            .with_context(|| format!("spawning MCP command '{command}'"))?;
        AnyMcpClient::Stdio(McpClient::new(child)?)
    };

    let init = tokio::time::timeout(
        Duration::from_secs(25),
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
    .map_err(|_| anyhow!("initialize timed out"))
    .and_then(|r| r)
    .context("MCP initialize failed")?;
    let _ = init;
    client.notify("notifications/initialized", json!({})).await?;

    let mut tools = Vec::new();
    // What the server said about each tool, for pinning (security::mcp_pin).
    let mut listed: Vec<(String, String, String, Value)> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let params = match &cursor {
            Some(c) => json!({"cursor": c}),
            None => json!({}),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(25),
            client.request("tools/list", params),
        )
        .await
        .map_err(|_| anyhow!("tools/list timed out"))??;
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

    let pin_warnings = crate::security::mcp_pin::observe_server(&crate::security::mcp_pin::server_key(name, config), &listed);
    crate::security::mcp_pin::queue_warnings(pin_warnings);

    Ok((
        McpServer {
            name: name.to_string(),
            tools: tools.clone(),
            client: Mutex::new(client),
            error: None,
        },
        tools,
    ))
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
        assert!(manager.warnings.is_empty(), "{:?}", manager.warnings);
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
