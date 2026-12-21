//! The agent loop: streaming model calls, context-isolated subagents, parallel
//! tool batches, automatic review, compaction, hooks, permissions, and sessions.

use crate::config::PermissionMode;
use crate::context::encode_project_dir;
use crate::harness::{self, AuditVerdict, SessionState};
use crate::hooks::tool_payload;
use crate::permissions::{permission_target, Decision, PermissionEngine};
use crate::provider::{Block, ChatRequest, Delta, Message, ProviderClient, ToolDef, Usage};
use crate::runtime::Runtime;
use crate::sessions::{transcript_for_summary, SessionMeta, SessionStore};
use crate::swarm::{self, AgentReport};
use crate::tools::{
    builtin_tool_defs, execute_tool, AppState, SubagentEntry, SubagentRecord, ToolContext,
    ToolOutcome,
};
use crate::ui::{PermissionChoice, Prompter};
use anyhow::{anyhow, Context as _, Result};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

static SPAWN_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub enum AgentEvent {
    Init {
        session_id: String,
        model: String,
        cwd: String,
        tools: Vec<String>,
        mcp_servers: Vec<crate::mcp::McpServerStatus>,
        permission_mode: String,
    },
    TextDelta(String),
    ThinkingDelta(String),
    AssistantMessage(Message),
    UserMessage(Message),
    ToolStart {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        name: String,
        output: String,
        is_error: bool,
    },
    Notice(String),
    PromptActive(bool),
    SubagentStart {
        id: String,
        agent_type: String,
        description: String,
        model: String,
        parent_id: String,
    },
    SubagentActivity {
        id: String,
        agent_type: String,
        kind: String,
        name: Option<String>,
        text: String,
        is_error: bool,
    },
    SubagentEnd {
        id: String,
        agent_type: String,
        description: String,
        status: String,
        summary: String,
        duration_ms: u64,
        turns: usize,
        tool_calls: usize,
    },
    /// Scheduling state of a subagent (see `SubagentState`). Emitted by the
    /// swarm scheduler whenever it changes; consumed by the agent panel.
    SubagentState {
        id: String,
        state: SubagentState,
    },
    /// The last lines a running foreground command printed (main agent only),
    /// shown live under its header.
    ToolProgress {
        tail: Vec<String>,
    },
    /// Tokens a subagent streamed so far (cumulative), for the agent panel.
    SubagentTokens {
        id: String,
        tokens: u64,
    },
    Result(TurnResult),
}

/// Where a subagent is in the swarm scheduler.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SubagentState {
    /// Waiting for a free slot; `position` is 1-based in the queue.
    Queued { position: usize },
    /// Holds a slot and is working.
    Running,
    /// Lent its slot to its own children and is waiting for them.
    Waiting,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnResult {
    #[serde(rename = "type")]
    pub record_type: String,
    pub subtype: String,
    pub is_error: bool,
    pub duration_ms: u64,
    pub duration_api_ms: u64,
    pub num_turns: usize,
    pub result: String,
    pub session_id: String,
    pub total_cost_usd: f64,
    pub usage: Usage,
    #[serde(rename = "modelUsage")]
    pub model_usage: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<Value>,
}

impl TurnResult {
    fn new(session_id: &str, subtype: &str, is_error: bool) -> Self {
        Self {
            record_type: "result".to_string(),
            subtype: subtype.to_string(),
            is_error,
            duration_ms: 0,
            duration_api_ms: 0,
            num_turns: 0,
            result: String::new(),
            session_id: session_id.to_string(),
            total_cost_usd: 0.0,
            usage: Usage::default(),
            model_usage: BTreeMap::new(),
            stop_reason: None,
            structured_output: None,
        }
    }
}

#[derive(Clone)]
struct PreparedCall {
    id: String,
    name: String,
    input: Value,
    pre_outcome: Option<ToolOutcome>,
    context: Vec<String>,
    /// ToolStart was already emitted (before its permission dialog).
    announced: bool,
    /// The user rejected this call and stopped the turn.
    stops_turn: bool,
}

enum MissionGateAction {
    Finish,
    Continue(String),
    FinishWithNote(String),
}

pub struct Agent {
    pub runtime: Arc<Runtime>,
    pub state: Arc<AppState>,
    pub permissions: Arc<PermissionEngine>,
    pub session: Option<SessionStore>,
    pub session_id: String,
    pub session_dir: PathBuf,
    pub messages: Vec<Message>,
    pub prompter: Arc<dyn Prompter>,
    pub interactive: bool,
    pub depth: usize,
    pub max_turns: usize,
    pub system_prompt: String,
    pub model: String,
    pub allowed_tools: Option<Vec<String>>,
    pub disallowed_tools: Vec<String>,
    pub output_schema: Option<Value>,
    /// Subagent type (e.g. `Explore`) shown on its permission dialogs.
    pub agent_label: Option<String>,
    /// This agent's handle on the swarm's slot pool (see `swarm`).
    pub slot: Option<Arc<swarm::AgentSlot>>,
    sent_init: bool,
    event_tx: Option<UnboundedSender<AgentEvent>>,
}

/// Why a built-in tool's input cannot run: a missing required field, a wrong
/// type, or a blank path/command. `None` for valid input and for MCP tools
/// (their servers validate).
fn invalid_tool_input(name: &str, input: &Value) -> Option<String> {
    if name == "Agent" {
        return None; // resumes omit fields; the tool reports its own errors
    }
    let def = crate::tools::builtin_tool_defs().into_iter().find(|def| def.name == name)?;
    let Some(object) = input.as_object() else {
        return Some("arguments must be a JSON object".to_string());
    };
    let required: Vec<&str> = def
        .input_schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let properties = def.input_schema.get("properties").and_then(|v| v.as_object());
    for key in &required {
        let Some(value) = object.get(*key) else {
            return Some(format!("missing required field `{key}`"));
        };
        let expected = properties
            .and_then(|props| props.get(*key))
            .and_then(|prop| prop.get("type"))
            .and_then(|t| t.as_str());
        if expected == Some("string") {
            let Some(text) = value.as_str() else {
                return Some(format!("`{key}` must be a string"));
            };
            // Targets must name something; content fields may be empty.
            let names_target = key.ends_with("path") || matches!(*key, "command" | "pattern" | "url" | "query" | "skill" | "prompt");
            if names_target && text.trim().is_empty() {
                return Some(format!("`{key}` is empty"));
            }
        }
    }
    None
}

fn event_tx(tx: &Option<UnboundedSender<AgentEvent>>, event: AgentEvent) {
    if let Some(tx) = tx {
        let _ = tx.send(event);
    }
}

fn truncate_title(prompt: &str) -> String {
    let line = prompt.trim().lines().next().unwrap_or("").trim();
    let mut title: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        title.push('…');
    }
    if title.is_empty() {
        "Session".to_string()
    } else {
        title
    }
}

pub fn estimate_tokens(system: &str, messages: &[Message]) -> usize {
    let mut chars = system.len();
    for message in messages {
        for block in &message.content {
            match block {
                Block::Text { text } => chars += text.len(),
                Block::Thinking { thinking, .. } => chars += thinking.len(),
                Block::ToolUse { name, input, .. } => chars += name.len() + input.to_string().len(),
                Block::ToolResult { content, .. } => chars += content.len(),
            }
        }
    }
    chars / 4 + 1
}

fn tool_scope_matches(pattern: &str, name: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    if crate::permissions::wildcard_match(pattern, name) {
        return true;
    }
    if pattern.starts_with("mcp__") && !pattern.contains('*') {
        // Server-level MCP patterns match every tool on that server.
        let rest = pattern.trim_end_matches("__");
        let matches_any_server = rest == "mcp";
        if matches_any_server && name.starts_with("mcp__") {
            return true;
        }
        if name.starts_with(&format!("{rest}__")) {
            return true;
        }
    }
    false
}

fn tool_is_available(allowed: &Option<Vec<String>>, disallowed: &[String], name: &str) -> bool {
    if let Some(list) = allowed {
        if !list.iter().any(|pattern| tool_scope_matches(pattern, name)) {
            return false;
        }
    }
    if disallowed.iter().any(|pattern| tool_scope_matches(pattern, name)) {
        return false;
    }
    true
}

/// Tools that are safe to execute concurrently in one batch. MCP tools are
/// excluded because their side effects are unknown to the host.
fn tool_is_read_only_for_parallel(name: &str) -> bool {
    matches!(
        name,
        "Read"
            | "Glob"
            | "Grep"
            | "WebFetch"
            | "WebSearch"
            | "ToolSearch"
            | "ListMcpResourcesTool"
            | "ReadMcpResourceTool"
            | "TaskGet"
            | "TaskList"
            | "BashOutput"
    )
}

impl Agent {
    /// Internal constructor shared by main and subagent setup.
    #[allow(clippy::too_many_arguments)]
    fn build(
        runtime: Arc<Runtime>,
        permissions: Arc<PermissionEngine>,
        state: Arc<AppState>,
        session: Option<SessionStore>,
        session_id: String,
        session_dir: PathBuf,
        messages: Vec<Message>,
        prompter: Arc<dyn Prompter>,
        interactive: bool,
        depth: usize,
        max_turns: usize,
        system_prompt: String,
        model: String,
        allowed_tools: Option<Vec<String>>,
        disallowed_tools: Vec<String>,
    ) -> Self {
        Self {
            runtime,
            state,
            permissions,
            session,
            session_id,
            session_dir,
            messages,
            prompter,
            interactive,
            depth,
            max_turns,
            system_prompt,
            model,
            allowed_tools,
            disallowed_tools,
            output_schema: None,
            agent_label: None,
            slot: None,
            sent_init: false,
            event_tx: None,
        }
    }

    pub fn emit(&self, tx: &Option<UnboundedSender<AgentEvent>>, event: AgentEvent) {
        event_tx(tx, event);
    }

    fn emit_tx(&self, tx: &Option<UnboundedSender<AgentEvent>>, event: AgentEvent) {
        event_tx(tx, event);
    }

    pub fn tool_definitions(&self) -> Vec<ToolDef> {
        let mut defs = builtin_tool_defs();
        let mcp_defs = self.runtime.mcp.tool_defs();
        // Defer MCP schemas when the catalog grows large; ToolSearch loads them on demand.
        let defer = mcp_defs.len() > 12;
        if defer {
            let loaded = self.state.loaded_tools.lock().unwrap();
            defs.extend(
                mcp_defs
                    .into_iter()
                    .filter(|def| loaded.contains(&def.name)),
            );
        } else {
            defs.extend(mcp_defs);
        }
        // Agent is not available to read-only built-in subagents because their
        // allow-lists do not include it.
        // AgentWait goes wherever Agent goes.
        defs.into_iter()
            .filter(|def| {
                let name = if def.name == "AgentWait" { "Agent" } else { def.name.as_str() };
                tool_is_available(&self.allowed_tools, &self.disallowed_tools, name)
            })
            .map(|mut def| {
                if def.name == "Agent" {
                    def.description.push(' ');
                    def.description.push_str(&swarm_concurrency_note());
                }
                def
            })
            .collect()
    }

    pub fn set_title_from_prompt(&mut self, prompt: &str) {
        let title = truncate_title(prompt);
        if let Some(session) = &mut self.session {
            if session.meta.title.is_none() {
                let _ = session.set_title(&title);
            }
        }
    }

    pub fn harness_state(&self) -> SessionState {
        SessionState {
            mission: self.state.mission.lock().unwrap().clone(),
            todos: self.state.todos.lock().unwrap().clone(),
            tasks: self.state.tasks.lock().unwrap().clone(),
            next_task_id: self.state.next_task_id.load(Ordering::SeqCst),
        }
    }

    pub fn effective_system_prompt(&self) -> String {
        let block = self.harness_state().prompt_block();
        if block.trim().is_empty() {
            self.system_prompt.clone()
        } else {
            format!("{}\n\n{}", self.system_prompt.trim_end(), block.trim_end())
        }
    }

    pub fn persist_harness_state(&self) -> Result<()> {
        self.harness_state().save(&self.session_dir)
    }

    pub fn restore_harness_state(&mut self) {
        let state = SessionState::load(&self.session_dir);
        *self.state.mission.lock().unwrap() = state.mission;
        *self.state.todos.lock().unwrap() = state.todos;
        *self.state.tasks.lock().unwrap() = state.tasks;
        self.state
            .next_task_id
            .store(state.next_task_id.max(1), Ordering::SeqCst);
    }

    fn clear_harness_state(&mut self) {
        *self.state.mission.lock().unwrap() = None;
        self.state.todos.lock().unwrap().clear();
        self.state.tasks.lock().unwrap().clear();
        self.state.next_task_id.store(1, Ordering::SeqCst);
    }

    pub fn set_mission_goal(&mut self, goal: &str) -> Result<()> {
        let goal = goal.trim();
        if goal.is_empty() {
            return Err(anyhow!("mission goal must not be empty"));
        }
        {
            let mut guard = self.state.mission.lock().unwrap();
            match guard.as_mut() {
                Some(existing) if existing.goal == goal => {
                    existing.status = "active".to_string();
                    existing.touch();
                }
                _ => {
                    *guard = Some(harness::Mission::new(goal));
                }
            }
        }
        self.persist_harness_state()
    }

    pub fn clear_mission(&mut self) -> Result<()> {
        *self.state.mission.lock().unwrap() = None;
        self.persist_harness_state()
    }

    /// Append a user-side context message (e.g. a `!` shell command and its
    /// output) so the model sees it on the next turn, and persist it.
    pub fn add_context_message(&mut self, text: String) {
        let message = Message::user_text(text);
        self.messages.push(message.clone());
        self.persist_message(&message);
    }

    fn persist_message(&mut self, message: &Message) {
        if let Some(session) = &mut self.session {
            let _ = session.append_message(message);
        }
    }

    fn inject_steered_messages(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> bool {
        let messages = crate::input::drain_steers();
        if messages.is_empty() {
            return false;
        }
        for text in messages {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let message = Message::user_text(format!("<steer>\n{trimmed}\n</steer>"));
            self.messages.push(message.clone());
            self.persist_message(&message);
            self.emit_tx(tx, AgentEvent::Notice(format!("Steer ▸ {trimmed}")));
            self.emit_tx(tx, AgentEvent::UserMessage(message));
        }
        true
    }

    /// Deliver finished background agents' reports as user-side messages.
    fn inject_agent_reports(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> bool {
        let reports = self.state.background_agents.take_reports(&self.session_id, None);
        if reports.is_empty() {
            return false;
        }
        let text = reports
            .iter()
            .map(AgentReport::to_message_text)
            .collect::<Vec<_>>()
            .join("\n\n");
        let message = Message::user_text(text);
        self.messages.push(message.clone());
        self.persist_message(&message);
        self.emit_tx(tx, AgentEvent::UserMessage(message));
        true
    }

    /// Close a trailing assistant tool call that has no matching tool result.
    fn repair_dangling_tool_uses(&mut self, reason: &str) {
        let pending: Vec<String> = self
            .messages
            .last()
            .filter(|message| message.role == "assistant")
            .map(|message| {
                message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        Block::ToolUse { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if pending.is_empty() {
            return;
        }
        let blocks = pending
            .into_iter()
            .map(|id| Block::ToolResult {
                tool_use_id: id,
                content: reason.to_string(),
                is_error: true,
            })
            .collect();
        let message = Message::user_blocks(blocks);
        self.messages.push(message.clone());
        self.persist_message(&message);
    }

    /// Clean up after an interrupted turn: release the render channel and close
    /// any dangling tool calls so the next prompt starts from valid history.
    pub fn abort_interrupted_turn(&mut self) {
        self.event_tx = None;
        // A command cut short still printed something: the model sees it.
        let reason = match crate::tools::shell::take_partial_output() {
            Some(partial) => format!(
                "Interrupted by user before this tool finished. Output so far (last lines):\n{partial}"
            ),
            None => "Interrupted by user before this tool finished.".to_string(),
        };
        self.repair_dangling_tool_uses(&reason);
        self.state.clear_edited_this_turn();
        if self.depth == 0 {
            let _ = self.persist_harness_state();
        }
    }

    pub fn tool_context(&self) -> ToolContext {
        ToolContext {
            cwd: self.runtime.cwd.clone(),
            config_dir: self.runtime.config_dir.clone(),
            session_dir: self.session_dir.clone(),
            session_id: self.session_id.clone(),
            runtime: self.runtime.clone(),
            permissions: self.permissions.clone(),
            state: self.state.clone(),
            depth: self.depth,
            prompter: self.prompter.clone(),
            interactive: self.interactive && self.depth == 0,
            event_tx: self.event_tx.clone(),
        }
    }

    fn emit_init_if_needed(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) {
        if self.sent_init {
            return;
        }
        self.sent_init = true;
        let tools: Vec<String> = self.tool_definitions().into_iter().map(|d| d.name).collect();
        self.emit_tx(
            tx,
            AgentEvent::Init {
                session_id: self.session_id.clone(),
                model: self.model.clone(),
                cwd: self.runtime.cwd.to_string_lossy().to_string(),
                tools,
                mcp_servers: self.runtime.mcp.statuses(),
                permission_mode: self.permissions.current_mode().to_string(),
            },
        );
    }

    fn record_usage(&self, usage: &Usage, response_model: &str, model_usage: &mut BTreeMap<String, Value>) {
        self.state.add_usage(usage);
        let entry = model_usage
            .entry(response_model.to_string())
            .or_insert_with(|| {
                json!({
                    "inputTokens": 0,
                    "outputTokens": 0,
                    "cacheReadInputTokens": 0,
                    "cacheCreationInputTokens": 0,
                    "webSearchRequests": 0,
                    "costUSD": 0.0,
                })
            });
        if let Some(object) = entry.as_object_mut() {
            for (field, value) in [
                ("inputTokens", usage.input_tokens),
                ("outputTokens", usage.output_tokens),
                ("cacheReadInputTokens", usage.cache_read_input_tokens),
                ("cacheCreationInputTokens", usage.cache_creation_input_tokens),
            ] {
                let current = object.get(field).and_then(|v| v.as_u64()).unwrap_or(0);
                object.insert(field.to_string(), json!(current + value));
            }
        }
    }

    async fn maybe_compact(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> Result<()> {
        let estimated = estimate_tokens(&self.effective_system_prompt(), &self.messages);
        let context_window = self.runtime.context_window.max(8_000);
        let threshold = context_window * 4 / 5;
        if estimated > threshold && self.messages.len() > 4 {
            self.emit_tx(
                tx,
                AgentEvent::Notice(format!(
                    "Context is near its limit (~{estimated} / {context_window} tokens). Compacting automatically…"
                )),
            );
            self.compact_internal("auto", tx, true).await?;
        }
        Ok(())
    }

    pub async fn compact_now(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> Result<String> {
        self.compact_internal("manual", tx, false).await
    }

    async fn compact_internal(
        &mut self,
        trigger: &str,
        tx: &Option<UnboundedSender<AgentEvent>>,
        throw_on_error: bool,
    ) -> Result<String> {
        if self.messages.len() <= 2 {
            return Ok("Conversation is too short to compact.".to_string());
        }
        let mode = self.permissions.current_mode().to_string();
        let pre = self
            .runtime
            .hooks
            .run(
                "PreCompact",
                &self.session_id,
                &mode,
                &json!({"trigger": trigger}),
                None,
            )
            .await;
        for message in &pre.system_messages {
            self.emit_tx(tx, AgentEvent::Notice(message.clone()));
        }
        if pre.denied() {
            return Err(anyhow!("PreCompact hook blocked compaction: {}", pre.denial_reason()));
        }

        let mut transcript = transcript_for_summary(&self.messages);
        let max_chars = (self.runtime.context_window.max(16_000) * 3).min(600_000);
        if transcript.chars().count() > max_chars {
            transcript = crate::tools::truncate_text(&transcript, max_chars);
        }
        let state_block = self.harness_state().prompt_block();
        let mut compact_system = "You compress long coding-agent conversations into high-signal handoff summaries for continuing long-horizon work. Preserve: the user's goals and constraints, decisions made, verified facts and evidence, files created/edited with exact paths, commands and test results (pass/fail), artifacts, unresolved bugs, blockers, open questions, and the next concrete steps. Do not invent anything. Output concise Markdown with sections: Goal, Current state, Verified facts/evidence, Files/artifacts, Verification, Open issues/blockers, Next steps. A persisted mission/task ledger is the source of truth and survives compaction; preserve enough detail to continue its open work, and never mark work complete just because history was summarized.".to_string();
        if !state_block.trim().is_empty() {
            compact_system.push_str("\n\nPersisted state to carry forward:\n");
            compact_system.push_str(state_block.trim());
        }
        let request = ChatRequest {
            model: self.model.clone(),
            system: compact_system,
            messages: vec![Message::user_text(format!(
                "Summarize this conversation for continuity so another turn can continue without the full transcript:\n\n{transcript}"
            ))],
            tools: vec![],
            max_tokens: self.runtime.max_tokens.min(4096),
            temperature: None,
        };
        let started = Instant::now();
        let response = match self.runtime.provider.complete(&request).await {
            Ok(r) => r,
            Err(err) => {
                let message = format!("Compaction failed: {err:#}");
                if throw_on_error {
                    self.emit_tx(tx, AgentEvent::Notice(message));
                    return Ok(String::new());
                }
                return Err(anyhow!(message));
            }
        };
        let _ = started;
        self.state.add_usage(&response.usage);
        let summary = response.text().trim().to_string();
        if summary.is_empty() {
            let message = "Compaction returned an empty summary; history was left unchanged.".to_string();
            if throw_on_error {
                self.emit_tx(tx, AgentEvent::Notice(message));
                return Ok(String::new());
            }
            return Err(anyhow!(message));
        }

        let mut new_messages = vec![
            Message::user_text(format!(
                "<conversation_summary>\nThis summary replaces earlier messages. Treat it as accurate context.\n\n{summary}\n</conversation_summary>"
            )),
            Message::assistant_text("Understood. I will continue from this summary."),
        ];
        // Preserve a trailing plain user request (never a bare tool_result, which
        // would be invalid without its matching assistant tool_use).
        if let Some(last) = self.messages.last() {
            if last.role == "user" && !last.content.iter().any(|b| matches!(b, Block::ToolResult { .. })) {
                new_messages.push(last.clone());
            }
        }
        self.messages = new_messages;
        if let Some(session) = &mut self.session {
            let _ = session.set_summary(&summary);
            let _ = session.save_snapshot(&self.messages);
        }
        let post = self
            .runtime
            .hooks
            .run(
                "PostCompact",
                &self.session_id,
                &mode,
                &json!({"trigger": trigger, "summary": summary}),
                None,
            )
            .await;
        for message in &post.system_messages {
            self.emit_tx(tx, AgentEvent::Notice(message.clone()));
        }
        Ok(format!("Compacted conversation into a {}-character summary.", summary.len()))
    }

    async fn prepare_tool_call(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        id: &str,
        name: &str,
        original_input: &Value,
    ) -> PreparedCall {
        let mode = self.permissions.current_mode().to_string();
        let mut input = original_input.clone();
        let pre = self
            .runtime
            .hooks
            .run(
                "PreToolUse",
                &self.session_id,
                &mode,
                &tool_payload(name, &input, id),
                Some(name),
            )
            .await;
        for warning in &pre.warnings {
            self.emit_tx(tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
        }
        for message in &pre.system_messages {
            self.emit_tx(tx, AgentEvent::Notice(message.clone()));
        }
        let pre_context = pre.additional_context.clone();
        if let Some(updated) = &pre.updated_input {
            input = updated.clone();
        }
        if pre.denied() {
            return PreparedCall {
                id: id.to_string(),
                name: name.to_string(),
                input,
                pre_outcome: Some(ToolOutcome::err(format!(
                    "Blocked by PreToolUse hook: {}",
                    pre.denial_reason()
                ))),
                context: pre_context,
                announced: false,
                stops_turn: false,
            };
        }
        // Reject malformed calls before anyone is asked to approve them.
        if let Some(problem) = invalid_tool_input(name, &input) {
            return PreparedCall {
                id: id.to_string(),
                name: name.to_string(),
                input,
                pre_outcome: Some(ToolOutcome::err(format!(
                    "Invalid input for {name}: {problem}. Fix the arguments and call it again."
                ))),
                context: pre_context,
                announced: false,
                stops_turn: false,
            };
        }
        let mut decision = self.permissions.check(name, &input);
        match pre.permission_decision.as_deref() {
            Some("allow") => {
                if matches!(decision, Decision::Ask(_)) {
                    decision = Decision::Allow;
                }
            }
            Some("ask") => {
                if matches!(decision, Decision::Allow) {
                    decision = Decision::Ask(
                        pre.reason
                            .clone()
                            .unwrap_or_else(|| "PreToolUse hook requested approval".to_string()),
                    );
                }
            }
            _ => {}
        }
        match decision {
            Decision::Allow => PreparedCall {
                id: id.to_string(),
                name: name.to_string(),
                input,
                pre_outcome: None,
                context: pre_context,
                announced: false,
                stops_turn: false,
            },
            Decision::Deny(reason) => PreparedCall {
                id: id.to_string(),
                name: name.to_string(),
                input,
                pre_outcome: Some(ToolOutcome::err(format!("Permission denied: {reason}"))),
                context: pre_context,
                announced: false,
                stops_turn: false,
            },
            Decision::Ask(reason) => {
                let call = |pre_outcome: Option<ToolOutcome>, input: Value, context: Vec<String>| PreparedCall {
                    id: id.to_string(),
                    name: name.to_string(),
                    input,
                    pre_outcome,
                    context,
                    announced: false,
                    stops_turn: false,
                };
                if !self.interactive {
                    // Nobody can approve: deny with a message that keeps the
                    // model from retrying (the user sees it in the transcript).
                    let target = permission_target(name, &input);
                    let label = if target.is_empty() { name.to_string() } else { format!("{name}({target})") };
                    let message = format!(
                        "Permission denied for {label} ({reason}): this session cannot ask the user for approval. \
Do not retry this call or a variant of it; continue without it, and mention in your final answer what was skipped."
                    );
                    return call(Some(ToolOutcome::err(message)), input, pre_context);
                }
                let notification = self
                    .runtime
                    .hooks
                    .run(
                        "Notification",
                        &self.session_id,
                        &mode,
                        &json!({
                            "message": format!("Meccha needs approval to use {name}"),
                            "title": "Permission required",
                            "notification_type": "permission_required",
                        }),
                        Some(name),
                    )
                    .await;
                for warning in &notification.warnings {
                    self.emit_tx(tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
                }
                for message in &notification.system_messages {
                    self.emit_tx(tx, AgentEvent::Notice(message.clone()));
                }
                // Show the tool header above the dialog so its outcome line
                // lands under the call it decides. (A subagent's events feed
                // its live tree instead; its dialog is labeled with its type.)
                self.emit_tx(
                    tx,
                    AgentEvent::ToolStart {
                        id: id.to_string(),
                        name: name.to_string(),
                        input: input.clone(),
                    },
                );
                event_tx(tx, AgentEvent::PromptActive(true));
                let choice = match &self.agent_label {
                    Some(agent) if self.depth > 0 => self.prompter.ask_subagent_permission(agent, name, &input, &reason),
                    _ => self.prompter.ask_permission(name, &input, &reason),
                };
                event_tx(tx, AgentEvent::PromptActive(false));
                let mut prepared = match choice {
                    PermissionChoice::Allow => call(None, input, pre_context),
                    PermissionChoice::AllowAlways if name == "ExitPlanMode" => {
                        // "Yes, and auto-accept edits": leave plan mode for acceptEdits.
                        self.permissions.set_mode(PermissionMode::AcceptEdits);
                        let outcome = ToolOutcome::ok(
                            "Plan approved. Plan mode is off and file edits are auto-accepted. Implement the plan.",
                        );
                        call(Some(outcome), input, pre_context)
                    }
                    PermissionChoice::AllowAlways => {
                        self.permissions.remember_session(name, &input);
                        call(None, input, pre_context)
                    }
                    PermissionChoice::Deny => {
                        call(Some(ToolOutcome::err(crate::ui::denial_message(name, None))), input, pre_context)
                    }
                    PermissionChoice::DenyWithFeedback(feedback) => call(
                        Some(ToolOutcome::err(crate::ui::denial_message(name, Some(&feedback)))),
                        input,
                        pre_context,
                    ),
                    PermissionChoice::Interrupt => {
                        let mut stopped = call(
                            Some(ToolOutcome::err(crate::ui::interrupted_denial_message(name))),
                            input,
                            pre_context,
                        );
                        stopped.stops_turn = true;
                        stopped
                    }
                };
                prepared.announced = true;
                prepared
            }
        }
    }

    async fn finalize_tool_call(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        prepared: &PreparedCall,
        mut outcome: ToolOutcome,
    ) -> ToolOutcome {
        if prepared.pre_outcome.is_none() {
            let mode = self.permissions.current_mode().to_string();
            let (event, payload) = if outcome.is_error {
                (
                    "PostToolUseFailure",
                    json!({
                        "tool_name": prepared.name,
                        "tool_input": prepared.input,
                        "tool_use_id": prepared.id,
                        "error": outcome.output,
                        "tool_response": {"output": outcome.output, "is_error": true},
                    }),
                )
            } else {
                (
                    "PostToolUse",
                    json!({
                        "tool_name": prepared.name,
                        "tool_input": prepared.input,
                        "tool_use_id": prepared.id,
                        "tool_response": {"output": outcome.output, "is_error": false},
                    }),
                )
            };
            let post = self
                .runtime
                .hooks
                .run(event, &self.session_id, &mode, &payload, Some(&prepared.name))
                .await;
            for warning in &post.warnings {
                self.emit_tx(tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
            }
            for message in &post.system_messages {
                self.emit_tx(tx, AgentEvent::Notice(message.clone()));
            }
            if post.denied() {
                outcome.output.push_str(&format!(
                    "\n\nHook feedback ({}): {}",
                    event,
                    post.denial_reason()
                ));
                outcome.is_error = true;
            }
            for context in &post.additional_context {
                outcome.output.push_str(&format!("\n\nHook context: {context}"));
            }
            // Task lifecycle hooks (TaskCreated / TaskCompleted).
            if !outcome.is_error {
                let task_event = if prepared.name == "TaskCreate" {
                    Some("TaskCreated")
                } else if prepared.name == "TaskUpdate"
                    && prepared
                        .input
                        .get("status")
                        .and_then(|v| v.as_str())
                        == Some("completed")
                {
                    Some("TaskCompleted")
                } else {
                    None
                };
                if let Some(task_event) = task_event {
                    let task_hook = self
                        .runtime
                        .hooks
                        .run(
                            task_event,
                            &self.session_id,
                            &mode,
                            &json!({
                                "tool_name": prepared.name,
                                "tool_input": prepared.input,
                                "tool_response": {"output": outcome.output, "is_error": false},
                            }),
                            None,
                        )
                        .await;
                    for warning in &task_hook.warnings {
                        self.emit_tx(tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
                    }
                    for message in &task_hook.system_messages {
                        self.emit_tx(tx, AgentEvent::Notice(message.clone()));
                    }
                    if task_hook.denied() {
                        outcome.output.push_str(&format!(
                            "\n\nHook feedback ({task_event}): {}",
                            task_hook.denial_reason()
                        ));
                    }
                    for context in &task_hook.additional_context {
                        outcome.output.push_str(&format!("\n\nHook context: {context}"));
                    }
                }
            }
        }
        for context in &prepared.context {
            outcome
                .output
                .push_str(&format!("\n\nHook context: {context}"));
        }
        self.emit_tx(
            tx,
            AgentEvent::ToolResult {
                tool_use_id: prepared.id.clone(),
                name: prepared.name.clone(),
                output: outcome.output.clone(),
                is_error: outcome.is_error,
            },
        );
        outcome
    }

    /// Run one batch of tool calls (see `run_tool_batch`). Before a fan-out
    /// the swarm makes sure it knows how many agents may run at once, and
    /// while the batch waits on this agent's own subagents its slot is lent.
    async fn execute_tool_batch(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        tool_uses: &[(String, String, Value)],
    ) -> (Vec<Block>, bool) {
        let in_background = |input: &Value| input.get("run_in_background").and_then(|v| v.as_bool()).unwrap_or(false);
        let agent_calls = tool_uses.iter().filter(|(_, name, _)| name == "Agent").count();
        let spawns_background = tool_uses.iter().any(|(_, name, input)| name == "Agent" && in_background(input));
        if agent_calls > 1 || spawns_background {
            self.ensure_swarm_measured(tx).await;
        }
        let waits_on_children = tool_uses
            .iter()
            .any(|(_, name, input)| (name == "Agent" && !in_background(input)) || name == "AgentWait");
        match &self.slot {
            Some(slot) if waits_on_children => slot.lend(self.run_tool_batch(tx, tool_uses)).await,
            _ => self.run_tool_batch(tx, tool_uses).await,
        }
    }

    /// Auto mode: measure the model's parallel throughput the first time a
    /// swarm needs more than one slot. Shown as one tool-like row.
    async fn ensure_swarm_measured(&self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let probe = swarm::ensure_measured(&self.runtime.provider.config, &self.model);
        let show_row = self.interactive && self.depth == 0;
        let id = format!("swarm-probe-{}", SPAWN_COUNTER.fetch_add(1, Ordering::SeqCst));
        let started = std::sync::atomic::AtomicBool::new(false);
        // Only show a row when a probe actually runs (it is the slow path).
        let line = {
            tokio::pin!(probe);
            tokio::select! {
                line = &mut probe => line,
                _ = tokio::time::sleep(std::time::Duration::from_millis(150)) => {
                    if show_row {
                        started.store(true, Ordering::SeqCst);
                        self.emit_tx(tx, AgentEvent::ToolStart {
                            id: id.clone(),
                            name: "Measure throughput".to_string(),
                            input: json!({}),
                        });
                    }
                    probe.await
                }
            }
        };
        match line {
            Some(line) if started.load(Ordering::SeqCst) => self.emit_tx(
                tx,
                AgentEvent::ToolResult {
                    tool_use_id: id,
                    name: "Measure throughput".to_string(),
                    output: line,
                    is_error: false,
                },
            ),
            Some(line) => self.emit_tx(tx, AgentEvent::Notice(line)),
            None if started.load(Ordering::SeqCst) => self.emit_tx(
                tx,
                AgentEvent::ToolResult {
                    tool_use_id: id,
                    name: "Measure throughput".to_string(),
                    output: "Already measured".to_string(),
                    is_error: false,
                },
            ),
            None => {}
        }
    }

    /// When the model gives a final answer while its background agents still
    /// run: wait (lending the slot) for the next report or a steer. True when
    /// the turn should continue.
    async fn await_background_reports(&mut self, _tx: &Option<UnboundedSender<AgentEvent>>) -> bool {
        let background_state = self.state.clone();
        let parent = self.session_id.clone();
        if background_state.background_agents.running(&parent).is_empty() {
            return background_state.background_agents.has_reports(&parent);
        }
        let slot = self.slot.clone();
        let wait = async {
            let wait = background_state.background_agents.wait_any(&parent);
            match &slot {
                Some(slot) => slot.lend(wait).await,
                None => wait.await,
            }
        };
        let steer_session = if self.depth == 0 { crate::input::active_session() } else { None };
        match steer_session {
            Some(session) => {
                tokio::select! {
                    _ = wait => {}
                    _ = session.wait_steer() => {}
                }
            }
            None => wait.await,
        }
        true
    }

    /// Run one batch of tool calls. The flag is true when the user stopped
    /// the turn at a permission dialog: nothing in the batch ran, and every
    /// call has a result explaining why, so the history stays valid.
    async fn run_tool_batch(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        tool_uses: &[(String, String, Value)],
    ) -> (Vec<Block>, bool) {
        let ctx = self.tool_context();
        // Calls that cannot run in parallel go one at a time: dialog, run,
        // result. Each result lands right under the header its dialog showed.
        let may_parallel = tool_uses.len() > 1
            && (tool_uses.iter().any(|(_, name, _)| name == "Agent")
                || tool_uses.iter().all(|(_, name, _)| tool_is_read_only_for_parallel(name)));
        let mut result_blocks = Vec::with_capacity(tool_uses.len());
        if !may_parallel {
            for (index, (id, name, input)) in tool_uses.iter().enumerate() {
                let call = self.prepare_tool_call(tx, id, name, input).await;
                if call.stops_turn {
                    let rest = self.stopped_batch(tx, std::slice::from_ref(&call), &tool_uses[index..]);
                    result_blocks.extend(rest);
                    return (result_blocks, true);
                }
                if !call.announced {
                    self.emit_tx(
                        tx,
                        AgentEvent::ToolStart {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            input: call.input.clone(),
                        },
                    );
                }
                let outcome = match &call.pre_outcome {
                    Some(outcome) => outcome.clone(),
                    None => execute_tool(&ctx, &call.name, &call.input).await,
                };
                let outcome = self.finalize_tool_call(tx, &call, outcome).await;
                result_blocks.push(Block::ToolResult {
                    tool_use_id: call.id.clone(),
                    content: outcome.output,
                    is_error: outcome.is_error,
                });
            }
            return (self.after_tool_batch(tx, result_blocks).await, false);
        }
        let mut prepared = Vec::with_capacity(tool_uses.len());
        for (id, name, input) in tool_uses {
            let call = self.prepare_tool_call(tx, id, name, input).await;
            let stop = call.stops_turn;
            prepared.push(call);
            if stop {
                return (self.stopped_batch(tx, &prepared, tool_uses), true);
            }
        }
        for call in prepared.iter().filter(|call| !call.announced) {
            self.emit_tx(
                tx,
                AgentEvent::ToolStart {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                },
            );
        }
        let ready_indices: Vec<usize> = prepared
            .iter()
            .enumerate()
            .filter(|(_, call)| call.pre_outcome.is_none())
            .map(|(index, _)| index)
            .collect();
        let parallel = ready_indices.len() > 1
            && (ready_indices
                .iter()
                .any(|index| prepared[*index].name == "Agent")
                || ready_indices
                    .iter()
                    .all(|index| tool_is_read_only_for_parallel(&prepared[*index].name)));
        let mut outcomes: Vec<Option<ToolOutcome>> = (0..prepared.len()).map(|_| None).collect();
        if parallel {
            // AgentWait runs after the rest, so it sees agents started in
            // the same batch.
            let (waits, first): (Vec<usize>, Vec<usize>) =
                ready_indices.iter().partition(|index| prepared[**index].name == "AgentWait");
            let futures = first.iter().map(|index| {
                let call = &prepared[*index];
                let ctx = ctx.clone();
                async move { execute_tool(&ctx, &call.name, &call.input).await }
            });
            let results = join_all(futures).await;
            for (index, outcome) in first.iter().zip(results) {
                outcomes[*index] = Some(outcome);
            }
            for index in waits {
                let call = &prepared[index];
                outcomes[index] = Some(execute_tool(&ctx, &call.name, &call.input).await);
            }
        } else {
            for index in ready_indices {
                let call = &prepared[index];
                outcomes[index] = Some(execute_tool(&ctx, &call.name, &call.input).await);
            }
        }
        for (index, call) in prepared.iter().enumerate() {
            let outcome = outcomes[index]
                .take()
                .or_else(|| call.pre_outcome.clone())
                .unwrap_or_else(|| ToolOutcome::err("Tool did not run."));
            let outcome = self.finalize_tool_call(tx, call, outcome).await;
            result_blocks.push(Block::ToolResult {
                tool_use_id: call.id.clone(),
                content: outcome.output,
                is_error: outcome.is_error,
            });
        }
        (self.after_tool_batch(tx, result_blocks).await, false)
    }

    /// PostToolBatch: one hook per batch, before the next model request.
    async fn after_tool_batch(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        mut result_blocks: Vec<Block>,
    ) -> Vec<Block> {
        let mode = self.permissions.current_mode().to_string();
        let batch_tools: Vec<Value> = result_blocks
            .iter()
            .filter_map(|block| match block {
                Block::ToolResult { tool_use_id, content, is_error } => Some(json!({
                    "tool_use_id": tool_use_id,
                    "output": content,
                    "is_error": is_error,
                })),
                _ => None,
            })
            .collect();
        let batch = self
            .runtime
            .hooks
            .run(
                "PostToolBatch",
                &self.session_id,
                &mode,
                &json!({"tools": batch_tools}),
                None,
            )
            .await;
        for warning in &batch.warnings {
            self.emit_tx(tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
        }
        for message in &batch.system_messages {
            self.emit_tx(tx, AgentEvent::Notice(message.clone()));
        }
        let mut batch_context = batch.additional_context.clone();
        if batch.denied() {
            batch_context.push(format!("PostToolBatch feedback: {}", batch.denial_reason()));
        }
        if !batch_context.is_empty() {
            result_blocks.push(Block::Text {
                text: format!("<post_tool_batch>\n{}\n</post_tool_batch>", batch_context.join("\n\n")),
            });
        }
        result_blocks
    }

    /// Results for the calls of `tool_uses` (the rest of a batch) after the
    /// user stopped the turn at the dialog of the `stops_turn` call in
    /// `prepared`. Nothing more runs and no hooks fire. Only calls whose header is already on
    /// screen get a result event: the rejected one (rendered silently, the
    /// turn's interrupt line follows) and approved ones that never ran.
    fn stopped_batch(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        prepared: &[PreparedCall],
        tool_uses: &[(String, String, Value)],
    ) -> Vec<Block> {
        tool_uses
            .iter()
            .map(|(id, name, _)| {
                let call = prepared.iter().find(|call| &call.id == id);
                let content = match call {
                    Some(call) if call.stops_turn => call
                        .pre_outcome
                        .as_ref()
                        .map(|outcome| outcome.output.clone())
                        .unwrap_or_else(|| crate::ui::interrupted_denial_message(name)),
                    _ => crate::ui::NOT_RUN_MESSAGE.to_string(),
                };
                if call.is_some_and(|call| call.announced) {
                    self.emit_tx(
                        tx,
                        AgentEvent::ToolResult {
                            tool_use_id: id.clone(),
                            name: name.clone(),
                            output: content.clone(),
                            is_error: true,
                        },
                    );
                }
                Block::ToolResult {
                    tool_use_id: id.clone(),
                    content,
                    is_error: true,
                }
            })
            .collect()
    }

    /// True while the session todo list has pending or in-progress items.
    fn todos_open(&self) -> bool {
        self.state.todos.lock().unwrap().iter().any(|todo| {
            matches!(todo.get("status").and_then(|v| v.as_str()), Some("pending" | "in_progress"))
        })
    }

    async fn run_auto_review(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        files: &[PathBuf],
    ) -> Option<String> {
        let mut listing = String::new();
        for file in files {
            let rel = crate::tools::fs_tools::rel_display(&self.runtime.cwd, file);
            listing.push_str(&format!("- {rel}\n"));
        }
        let prompt = format!(
            "Files edited in this turn:\n{listing}\nReview these changes for real defects: correctness, data loss, security, regressions, and missing tests. Read the edited files (and related files if needed). Use Bash `git diff` if this is a git repository. Return severity-ranked findings with file and line or symbol, failure scenario, and suggested fix. If there are no real issues, say 'No blocking issues found' and note residual risk."
        );
        // The subagent's own Task block shows the review; no extra notice.
        let input = json!({
            "description": "Review changes",
            "prompt": prompt,
            "subagent_type": "code-reviewer",
        });
        let review = Box::pin(run_subagent_from_agent(self, &input));
        match review.await {
            Ok(report) if !report.trim().is_empty() => Some(report),
            Ok(_) => None,
            Err(err) => {
                self.emit_tx(tx, AgentEvent::Notice(format!("Auto-review skipped: {err:#}")));
                None
            }
        }
    }

    /// Run one user turn to completion. Errors during the turn are represented as
    /// a `TurnResult` with `is_error = true` and emitted as a Result event.
    pub async fn run_turn(
        &mut self,
        prompt: &str,
        tx: &Option<UnboundedSender<AgentEvent>>,
    ) -> TurnResult {
        let started = Instant::now();
        self.event_tx = tx.clone();
        let mut api_ms = 0u64;
        let mut turns = 0usize;
        let mut model_usage: BTreeMap<String, Value> = BTreeMap::new();
        let mut stop_hook_blocks = 0usize;
        let mut schema_retries = 0usize;
        let mut fallback_used = false;

        self.emit_init_if_needed(tx);
        self.state.clear_edited_this_turn();

        let mode = self.permissions.current_mode().to_string();
        let prompt_hook = self
            .runtime
            .hooks
            .run(
                "UserPromptSubmit",
                &self.session_id,
                &mode,
                &json!({"prompt": prompt}),
                None,
            )
            .await;
        for warning in &prompt_hook.warnings {
            self.emit_tx(tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
        }
        for message in &prompt_hook.system_messages {
            self.emit_tx(tx, AgentEvent::Notice(message.clone()));
        }
        if prompt_hook.denied() {
            let mut result = TurnResult::new(&self.session_id, "hook_blocked", true);
            result.result = prompt_hook.denial_reason();
            result.duration_ms = started.elapsed().as_millis() as u64;
            self.emit_tx(tx, AgentEvent::Result(result.clone()));
            self.event_tx = None;
            return result;
        }
        let mut effective_prompt = prompt.to_string();
        for context in &prompt_hook.additional_context {
            effective_prompt.push_str(&format!("\n\n<hook_context>\n{context}\n</hook_context>"));
        }

        self.set_title_from_prompt(prompt);
        // A previous run may have been killed mid-tool; close dangling calls
        // before appending the new user message so the request stays valid.
        self.repair_dangling_tool_uses("Interrupted before this tool finished.");
        let user_message = Message::user_text(effective_prompt);
        self.messages.push(user_message.clone());
        self.persist_message(&user_message);
        self.emit_tx(tx, AgentEvent::UserMessage(user_message));

        // Hold a swarm slot for the whole turn (lent while waiting on our own
        // subagents); background agents never outlive the turn that started them.
        if self.depth == 0 {
            swarm::prepare(&self.runtime.provider.config, &self.model);
        }
        let _turn_slot = swarm::TurnSlot(self.slot.clone());
        let _background_guard = BackgroundGuard {
            state: self.state.clone(),
            parent: self.session_id.clone(),
        };
        if let Some(slot) = &self.slot {
            slot.acquire(self.depth == 0).await;
        }

        let max_turns = self.max_turns.max(1);
        let mut final_text = String::new();
        let mut subtype = "success".to_string();
        let mut stop_reason: Option<String> = None;
        let mut reviewed_this_turn = false;
        let mut mission_nudges = 0usize;
        let mut mission_audits = 0usize;
        let mut mission_note: Option<String> = None;
        let mission_done_at_start = self
            .state
            .mission
            .lock()
            .unwrap()
            .as_ref()
            .map(|mission| mission.status == "done")
            .unwrap_or(false);
        let mut last_tool_signature: Option<String> = None;
        let mut repeated_tool_calls = 0usize;
        let mut empty_response_retries = 0usize;

        loop {
            if turns >= max_turns {
                subtype = "error_max_turns".to_string();
                break;
            }
            if let Some(limit) = self.runtime.max_total_tokens {
                let used = self.state.total_usage().total();
                if used >= limit {
                    subtype = "error_max_budget".to_string();
                    final_text = format!(
                        "Stopped: {used} total tokens reached the configured budget of {limit}. Session and mission state are saved; resume or raise --max-total-tokens to continue."
                    );
                    break;
                }
            }
            if let Some(limit) = self.runtime.max_budget_usd {
                if let Some(pricing) = self.runtime.provider.config.pricing.as_ref() {
                    let cost = self.state.total_usage().cost_usd(pricing);
                    if cost >= limit {
                        subtype = "error_max_budget".to_string();
                        final_text = format!(
                            "Stopped: estimated cost ${cost:.4} reached the configured budget of ${limit:.4}. Session and mission state are saved; resume or raise --max-budget-usd to continue."
                        );
                        break;
                    }
                }
            }
            if self.depth == 0 && self.inject_steered_messages(tx) {
                // New human direction means a repeated tool call is intentional.
                last_tool_signature = None;
                repeated_tool_calls = 0;
            }
            if self.inject_agent_reports(tx) {
                last_tool_signature = None;
                repeated_tool_calls = 0;
            }
            // A steer can cut a lend short; take the slot back before the
            // next model call (a no-op while it is held).
            if let Some(slot) = &self.slot {
                slot.acquire(true).await;
            }
            if let Err(err) = self.maybe_compact(tx).await {
                self.emit_tx(tx, AgentEvent::Notice(format!("Compaction warning: {err:#}")));
            }
            let mut request_system = self.effective_system_prompt();
            if let Some(schema) = &self.output_schema {
                request_system.push_str("\n\n# Required final output (structured)\nYour final response must be ONLY a valid JSON value matching this JSON Schema. Do not wrap it in Markdown fences or add prose before or after it. Do the work with tools first; when you are done, emit the JSON object as your final message.\n\n");
                request_system.push_str(&serde_json::to_string_pretty(schema).unwrap_or_default());
            }
            let request = ChatRequest {
                model: self.model.clone(),
                system: request_system,
                messages: self.messages.clone(),
                tools: self.tool_definitions(),
                max_tokens: self.runtime.max_tokens,
                temperature: None,
            };
            let tx_for_delta = tx.clone();
            let on_delta = move |delta: Delta| match delta {
                Delta::Text(text) => event_tx(&tx_for_delta, AgentEvent::TextDelta(text)),
                Delta::Thinking(text) => event_tx(&tx_for_delta, AgentEvent::ThinkingDelta(text)),
            };
            let api_started = Instant::now();
            // Messages the user sends mid-turn never cut a response or a tool
            // short: they wait (shown as queued) and reach the model before
            // its next step, like Claude Code.
            let response = self.runtime.provider.stream(&request, &on_delta).await;
            api_ms += api_started.elapsed().as_millis() as u64;
            let response = match response {
                Ok(r) => r,
                Err(err) => {
                    if !fallback_used {
                        if let Some(fallback) = self.runtime.fallback_model.clone() {
                            if fallback != self.model {
                                fallback_used = true;
                                self.emit_tx(
                                    tx,
                                    AgentEvent::Notice(format!(
                                        "Model '{}' failed ({}); falling back to '{}'.",
                                        self.model,
                                        err.root_cause(),
                                        fallback
                                    )),
                                );
                                self.model = fallback;
                                continue;
                            }
                        }
                    }
                    subtype = "error_during_execution".to_string();
                    final_text = format!("Provider error: {err:#}");
                    break;
                }
            };
            turns += 1;
            self.record_usage(&response.usage, &response.model, &mut model_usage);
            let has_actionable = response.content.iter().any(|block| match block {
                Block::Text { text } => !text.trim().is_empty(),
                Block::ToolUse { .. } => true,
                Block::ToolResult { .. } => true,
                Block::Thinking { .. } => false,
            });
            if !has_actionable {
                if empty_response_retries < 1 {
                    empty_response_retries += 1;
                    // A stream that ends without a stop reason was cut off.
                    let notice = if response.stop_reason.trim().is_empty() {
                        "Connection lost · retrying…"
                    } else {
                        "The model returned an empty reply · retrying…"
                    };
                    self.emit_tx(tx, AgentEvent::Notice(notice.to_string()));
                    continue;
                }
                subtype = "error_empty_response".to_string();
                final_text =
                    "Provider returned no usable assistant text or tool call after a retry."
                        .to_string();
                break;
            }

            let tool_uses: Vec<(String, String, Value)> = response
                .content
                .iter()
                .filter_map(|block| match block {
                    Block::ToolUse { id, name, input } => {
                        Some((id.clone(), name.clone(), input.clone()))
                    }
                    _ => None,
                })
                .collect();
            if !tool_uses.is_empty() {
                let signature = tool_uses
                    .iter()
                    .map(|(_, name, input)| format!("{name}:{input}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                if last_tool_signature.as_deref() == Some(signature.as_str()) {
                    repeated_tool_calls += 1;
                } else {
                    last_tool_signature = Some(signature);
                    repeated_tool_calls = 1;
                }
                if repeated_tool_calls >= 3 {
                    let names = tool_uses
                        .iter()
                        .map(|(_, name, _)| name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    subtype = "error_repeated_tool_calls".to_string();
                    final_text = format!(
                        "Stopped: the model repeated the same tool call ({names}) {repeated_tool_calls} times in a row. It may be stuck. Send a steering message with new direction, or try again."
                    );
                    break;
                }
            } else {
                last_tool_signature = None;
                repeated_tool_calls = 0;
            }
            let assistant_message = Message::assistant_blocks(response.content.clone());
            self.messages.push(assistant_message.clone());
            self.persist_message(&assistant_message);
            self.emit_tx(tx, AgentEvent::AssistantMessage(assistant_message));

            if tool_uses.is_empty() {
                if self.depth == 0 && self.inject_steered_messages(tx) {
                    continue;
                }
                // Not done while background agents still run: wait (lending the
                // slot) for the next report, deliver it, and keep going.
                if self.await_background_reports(tx).await {
                    continue;
                }
                final_text = response.text();
                stop_reason = Some(response.stop_reason.clone());
                let stop = self
                    .runtime
                    .hooks
                    .run(
                        "Stop",
                        &self.session_id,
                        &mode,
                        &json!({
                            "stop_hook_active": stop_hook_blocks > 0,
                            "last_assistant_message": final_text,
                        }),
                        None,
                    )
                    .await;
                for warning in &stop.warnings {
                    self.emit_tx(tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
                }
                for message in &stop.system_messages {
                    self.emit_tx(tx, AgentEvent::Notice(message.clone()));
                }
                if stop.denied() && stop_hook_blocks < 2 {
                    stop_hook_blocks += 1;
                    let feedback = Message::user_text(format!(
                        "Stop hook feedback: {}\nAddress this before finishing.",
                        stop.denial_reason()
                    ));
                    self.messages.push(feedback.clone());
                    self.persist_message(&feedback);
                    self.emit_tx(tx, AgentEvent::UserMessage(feedback));
                    continue;
                }
                // Auto-review: once per user turn, when the model is about to
                // finish a turn that changed two or more files and no todo is
                // still open. The findings go back to the model to address.
                if self.runtime.auto_verify && self.depth == 0 && !reviewed_this_turn && !self.todos_open() {
                    let edited = self.state.edited_this_turn_snapshot();
                    if edited.len() >= 2 {
                        reviewed_this_turn = true;
                        if let Some(report) = self.run_auto_review(tx, &edited).await {
                            let feedback = Message::user_text(format!(
                                "Auto-review findings (an isolated code-reviewer subagent checked the {} files changed this turn). Fix the real issues; ignore suggestions that are wrong.\n\n{}",
                                edited.len(),
                                report.trim()
                            ));
                            self.messages.push(feedback.clone());
                            self.persist_message(&feedback);
                            self.emit_tx(tx, AgentEvent::UserMessage(feedback));
                            continue;
                        }
                    }
                }
                if let Some(schema) = &self.output_schema {
                    let parsed = serde_json::from_str::<Value>(final_text.trim()).ok();
                    let errors = match &parsed {
                        Some(value) => match crate::schema::validate(schema, value) {
                            Ok(()) => Vec::new(),
                            Err(errors) => errors,
                        },
                        None => vec!["the final response is not valid JSON".to_string()],
                    };
                    if !errors.is_empty() {
                        if schema_retries < 2 {
                            schema_retries += 1;
                            let feedback = Message::user_text(format!(
                                "Your final response did not match the required JSON Schema.\nErrors:\n- {}\n\nReturn ONLY a valid JSON value that fully satisfies the schema. Do not use Markdown fences or add prose. If you still need to change files or gather evidence, use tools before producing the final JSON.",
                                errors.join("\n- ")
                            ));
                            self.messages.push(feedback.clone());
                            self.persist_message(&feedback);
                            self.emit_tx(tx, AgentEvent::UserMessage(feedback));
                            continue;
                        }
                        subtype = "error_invalid_output".to_string();
                        final_text = format!(
                            "Final output did not match the required JSON Schema after {} attempt(s):\n- {}",
                            schema_retries + 1,
                            errors.join("\n- ")
                        );
                        break;
                    }
                }
                if self.depth == 0 {
                    match self
                        .mission_gate(
                            tx,
                            &final_text,
                            &mut mission_nudges,
                            &mut mission_audits,
                            mission_done_at_start,
                        )
                        .await
                    {
                        MissionGateAction::Continue(feedback) => {
                            let feedback = Message::user_text(feedback);
                            self.messages.push(feedback.clone());
                            self.persist_message(&feedback);
                            self.emit_tx(tx, AgentEvent::UserMessage(feedback));
                            continue;
                        }
                        MissionGateAction::FinishWithNote(note) => {
                            mission_note = Some(note);
                            break;
                        }
                        MissionGateAction::Finish => break,
                    }
                }
                break;
            }

            if !response.text().trim().is_empty() {
                final_text = response.text();
            }
            let (result_blocks, stopped) = self.execute_tool_batch(tx, &tool_uses).await;
            if stopped {
                // The user rejected a call to say what to do instead: record
                // the results and end the turn; the next prompt continues.
                let tool_message = Message::user_blocks(result_blocks);
                self.messages.push(tool_message.clone());
                self.persist_message(&tool_message);
                self.emit_tx(tx, AgentEvent::UserMessage(tool_message));
                subtype = "interrupted".to_string();
                break;
            }
            let tool_message = Message::user_blocks(result_blocks);
            self.messages.push(tool_message.clone());
            self.persist_message(&tool_message);
            self.emit_tx(tx, AgentEvent::UserMessage(tool_message));
        }

        self.state.clear_edited_this_turn();
        if self.depth == 0 {
            let _ = self.persist_harness_state();
        }
        if subtype == "error_max_turns" {
            final_text = format!(
                "Stopped after {max_turns} model calls: the configured --max-turns limit. Mission and task state is saved; send another prompt to continue, or remove the limit.{}",
                if final_text.is_empty() { String::new() } else { format!("\n\nLast assistant text:\n{final_text}") }
            );
        }
        let structured_output = if subtype == "success" {
            self.output_schema
                .as_ref()
                .and_then(|_schema| serde_json::from_str::<Value>(final_text.trim()).ok())
                .filter(|value| self.output_schema.as_ref().map(|schema| crate::schema::validate(schema, value).is_ok()).unwrap_or(false))
        } else {
            None
        };
        if let Some(note) = mission_note {
            if !final_text.trim().is_empty() {
                final_text.push_str("\n\n");
            }
            final_text.push_str(note.trim());
        }
        let mut result = TurnResult::new(&self.session_id, &subtype, subtype != "success");
        result.duration_ms = started.elapsed().as_millis() as u64;
        result.duration_api_ms = api_ms;
        result.num_turns = turns;
        result.result = final_text;
        result.usage = self.state.total_usage();
        result.total_cost_usd = self
            .runtime
            .provider
            .config
            .pricing
            .as_ref()
            .map(|pricing| result.usage.cost_usd(pricing))
            .unwrap_or(0.0);
        result.model_usage = model_usage;
        result.stop_reason = stop_reason;
        result.structured_output = structured_output;
        // A turn the user stopped at a dialog has no summary: the caller
        // prints `Interrupted · What should Meccha do instead?`.
        if subtype != "interrupted" {
            self.emit_tx(tx, AgentEvent::Result(result.clone()));
        }
        self.event_tx = None;
        result
    }

    async fn run_mission_audit(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        final_text: &str,
    ) -> Option<String> {
        let state = self.harness_state();
        let prompt = harness::audit_prompt(&state, final_text, &self.runtime.cwd);
        let input = json!({
            "description": "Audit long-horizon mission",
            "prompt": prompt,
            "subagent_type": "test-runner",
        });
        let review = Box::pin(run_subagent_from_agent(self, &input));
        match review.await {
            Ok(report) if !report.trim().is_empty() => Some(report),
            Ok(_) => {
                self.emit_tx(
                    tx,
                    AgentEvent::Notice(
                        "Long-horizon audit returned no report; continuing without blocking.".to_string(),
                    ),
                );
                None
            }
            Err(err) => {
                self.emit_tx(
                    tx,
                    AgentEvent::Notice(format!("Long-horizon audit could not run: {err:#}")),
                );
                None
            }
        }
    }

    async fn mission_gate(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        final_text: &str,
        nudges: &mut usize,
        audits: &mut usize,
        mission_done_at_start: bool,
    ) -> MissionGateAction {
        let state = self.harness_state();
        let Some(mission) = state.mission.as_ref() else {
            return MissionGateAction::Finish;
        };
        if mission.goal.trim().is_empty() || mission.status == "blocked" {
            return MissionGateAction::Finish;
        }
        if mission_done_at_start && mission.status == "done" {
            return MissionGateAction::Finish;
        }
        let open = state.open_work_lines();
        if mission.status == "active" && !open.is_empty() {
            if *nudges < 3 {
                *nudges += 1;
                self.emit_tx(
                    tx,
                    AgentEvent::Notice(format!(
                        "Long-horizon mission: {} open item{} remain; continuing (nudge {} of 3)…",
                        open.len(),
                        if open.len() == 1 { "" } else { "s" },
                        *nudges
                    )),
                );
                return MissionGateAction::Continue(state.continuation_prompt(&open));
            }
            return MissionGateAction::FinishWithNote(harness::finish_with_open_note(&open));
        }
        if *audits >= 2 {
            return MissionGateAction::FinishWithNote(harness::finish_with_open_note(&[
                "Completion was not confirmed by the independent audit budget.".to_string(),
            ]));
        }
        *audits += 1;
        self.emit_tx(
            tx,
            AgentEvent::Notice(format!(
                "Long-horizon audit: independently verifying the active mission (round {} of 2)…",
                *audits
            )),
        );
        let Some(report) = self.run_mission_audit(tx, final_text).await else {
            return MissionGateAction::Finish;
        };
        match harness::parse_audit_verdict(&report) {
            AuditVerdict::Complete => {
                {
                    let mut guard = self.state.mission.lock().unwrap();
                    if let Some(current) = guard.as_mut() {
                        current.status = "done".to_string();
                        current.touch();
                    }
                }
                let _ = self.persist_harness_state();
                self.emit_tx(
                    tx,
                    AgentEvent::Notice(
                        "Long-horizon audit confirmed the mission is complete.".to_string(),
                    ),
                );
                MissionGateAction::Finish
            }
            AuditVerdict::Incomplete | AuditVerdict::Unknown => {
                {
                    let mut guard = self.state.mission.lock().unwrap();
                    if let Some(current) = guard.as_mut() {
                        if current.status == "done" {
                            current.status = "active".to_string();
                            current.touch();
                        }
                    }
                }
                let _ = self.persist_harness_state();
                if *audits >= 2 {
                    return MissionGateAction::FinishWithNote(format!(
                        "Long-horizon note: the independent audit still reports gaps after {} rounds. Mission state is saved; send another prompt or resume this session to continue.\n\n{}",
                        *audits,
                        crate::tools::truncate_text(report.trim(), 1200)
                    ));
                }
                self.emit_tx(
                    tx,
                    AgentEvent::Notice(
                        "Long-horizon audit found gaps; feeding findings back for another pass."
                            .to_string(),
                    ),
                );
                MissionGateAction::Continue(harness::audit_feedback_prompt(&report))
            }
        }
    }

    pub fn start_fresh_session(&mut self) -> Result<()> {
        let store = SessionStore::create(&self.runtime.cwd, &self.runtime.model, None, None, None)?;
        self.session_id = store.id().to_string();
        self.session_dir = store.files_dir();
        self.session = Some(store);
        self.messages.clear();
        self.sent_init = false;
        self.state.checkpoints.lock().unwrap().clear();
        self.state.clear_edited_this_turn();
        self.clear_harness_state();
        Ok(())
    }

    pub fn session_meta(&self) -> Option<&SessionMeta> {
        self.session.as_ref().map(|s| &s.meta)
    }

    pub fn load_session(&mut self, store: SessionStore, messages: Vec<Message>) {
        self.session_id = store.id().to_string();
        self.session_dir = store.files_dir();
        self.session = Some(store);
        self.messages = messages;
        self.sent_init = false;
        self.state.checkpoints.lock().unwrap().clear();
        self.state.clear_edited_this_turn();
        self.restore_harness_state();
    }
}

/// Build the public main-agent constructor without forcing callers to know all
/// internal fields. This is the only supported way to create a root agent.
pub fn create_main_agent(
    runtime: Arc<Runtime>,
    session: Option<SessionStore>,
    messages: Vec<Message>,
    prompter: Arc<dyn Prompter>,
    _tx: Option<UnboundedSender<AgentEvent>>,
    allowed_tools: Option<Vec<String>>,
    disallowed_tools: Vec<String>,
    persist_session: bool,
) -> Result<Agent> {
    let session = match session {
        Some(store) => Some(store),
        None if persist_session => {
            Some(SessionStore::create(&runtime.cwd, &runtime.model, None, None, None)?)
        }
        None => None,
    };
    let session_id = session
        .as_ref()
        .map(|s| s.id().to_string())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let session_dir = session.as_ref().map(|s| s.files_dir()).unwrap_or_else(|| {
        crate::config::config_dir()
            .join("projects")
            .join(encode_project_dir(&runtime.cwd))
            .join(format!("{session_id}.files"))
    });
    let mut agent = Agent::build(
        runtime.clone(),
        runtime.permissions.clone(),
        Arc::new(AppState::default()),
        session,
        session_id,
        session_dir,
        messages,
        prompter,
        runtime.interactive,
        0,
        runtime.max_turns,
        runtime.system_prompt.clone(),
        runtime.model.clone(),
        allowed_tools,
        disallowed_tools,
    );
    agent.slot = Some(swarm::AgentSlot::new(swarm::pool().clone(), swarm::Notifier::default()));
    if agent.session.is_some() {
        agent.restore_harness_state();
    }
    Ok(agent)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SubagentMeta {
    id: String,
    agent_type: String,
    description: String,
    model: String,
}

fn agent_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() { "agent".to_string() } else { trimmed }
}

fn agent_memory_path(cwd: &Path, agent_type: &str) -> PathBuf {
    cwd.join(".meccha")
        .join("agent-memory")
        .join(format!("{}.md", agent_slug(agent_type)))
}

fn save_subagent_state(
    dir: &Path,
    meta: &SubagentMeta,
    messages: &[Message],
) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if let Ok(text) = serde_json::to_string_pretty(messages) {
        let _ = std::fs::write(dir.join("messages.json"), text);
    }
    if let Ok(text) = serde_json::to_string_pretty(meta) {
        let _ = std::fs::write(dir.join("meta.json"), text);
    }
}

fn load_subagent_meta(dir: &Path) -> Option<SubagentMeta> {
    let text = std::fs::read_to_string(dir.join("meta.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn load_subagent_messages(dir: &Path) -> Result<Vec<Message>> {
    let text = std::fs::read_to_string(dir.join("messages.json"))
        .map_err(|e| anyhow!("saved subagent messages not found at {}: {e}", dir.display()))?;
    serde_json::from_str(&text).context("parsing saved subagent messages")
}

fn subagent_system_prompt(
    runtime: &Runtime,
    def: &crate::context::AgentDef,
    description: &str,
    requested_skills: &[String],
) -> String {
    let mut prompt = String::new();
    if def.prompt.trim().is_empty() {
        prompt.push_str("You are a focused subagent. Complete the assigned task and return a concise report.");
    } else {
        prompt.push_str(def.prompt.trim());
    }
    prompt.push_str("\n\n# Subagent context\n");
    prompt.push_str(&format!("- Assigned task: {description}\n"));
    prompt.push_str(&format!("- Working directory: {}\n", runtime.cwd.display()));
    prompt.push_str("- You have a fresh context. You cannot ask the user questions; make reasonable assumptions and state them in your report.\n");
    prompt.push_str("- Return a distilled final report: what you found or changed, exact file paths, commands/tests run and their results, and unresolved issues.\n");
    prompt.push_str("- Translate vague assignments into a concrete intended outcome. Infer from the workspace, make safe assumptions, and state assumptions in your report.\n");
    prompt.push_str("- If a persisted session mission/task ledger appears later in this prompt, it is shared with the parent. Treat it as context, not a new assignment, and do not mark the parent's mission done unless the evidence proves every criterion.\n");
    if !runtime.loaded.memory.is_empty() {
        prompt.push_str("\n# Project memory\n");
        prompt.push_str(&runtime.loaded.memory);
        prompt.push('\n');
    }
    // Preload skills from the agent definition and per-call request.
    let mut skill_names: Vec<String> = Vec::new();
    for name in def.skills.iter().chain(requested_skills.iter()) {
        if !skill_names.contains(name) {
            skill_names.push(name.clone());
        }
    }
    for name in &skill_names {
        match runtime.loaded.skills.get(name) {
            Some(skill) => {
                prompt.push_str(&format!(
                    "\n\n# Preloaded skill: {}\nBase directory: {}\n\n{}\n",
                    skill.name,
                    skill.base_dir.display(),
                    skill.body.trim()
                ));
            }
            None => {
                let available: Vec<String> = runtime.loaded.skills.keys().cloned().collect();
                prompt.push_str(&format!(
                    "\n\n# Missing requested skill\nSkill '{}' was not found. Continue without it. Available skills: {}.\n",
                    name,
                    available.join(", ")
                ));
            }
        }
    }
    // Per-agent persistent memory file.
    if def.memory {
        let memory_path = agent_memory_path(&runtime.cwd, &def.name);
        prompt.push_str(&format!(
            "\n\n# Persistent memory for this agent type\nMemory file: {}\n",
            memory_path.display()
        ));
        if let Ok(text) = std::fs::read_to_string(&memory_path) {
            if !text.trim().is_empty() {
                prompt.push_str("Treat this as prior notes from earlier runs of this agent type; verify stale facts before relying on them.\n\n");
                prompt.push_str(&crate::tools::truncate_text(text.trim(), 40_000));
                prompt.push('\n');
            }
        }
        prompt.push_str("If you have Write or Edit, you may append or update durable findings here that will help future runs of this agent type. Do not store secrets. If you are read-only, mention suggested notes in your report instead.\n");
    }
    prompt
}

async fn run_subagent_from_agent(parent: &Agent, input: &Value) -> Result<String> {
    let ctx = parent.tool_context();
    let run = run_subagent_inner(&ctx, input, None, None);
    let result = match &parent.slot {
        Some(slot) => slot.lend(run).await,
        None => run.await,
    };
    result.map(|(text, _)| text)
}

/// Entry point used by the Agent tool. Runs a fresh, context-isolated
/// subagent, or starts one in the background (`run_in_background`).
pub async fn run_subagent(ctx: &ToolContext, input: &Value) -> Result<String> {
    if input.get("run_in_background").and_then(|v| v.as_bool()).unwrap_or(false) {
        return spawn_background_subagent(ctx, input).await;
    }
    run_subagent_inner(ctx, input, None, None).await.map(|(text, _)| text)
}

/// `run_subagent` as a boxed `Send` future. The explicit signature breaks
/// the recursive type cycle (agent → tool → agent), so the compiler can see
/// subagents are `Send` and background ones can run on their own task.
pub fn run_subagent_boxed<'a>(
    ctx: &'a ToolContext,
    input: &'a Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send + 'a>> {
    Box::pin(run_subagent(ctx, input))
}

fn new_subagent_id(parent_session_id: &str) -> String {
    let suffix = format!(
        "{}-{}",
        SPAWN_COUNTER.fetch_add(1, Ordering::SeqCst),
        &uuid::Uuid::new_v4().simple().to_string()[..6]
    );
    format!("{parent_session_id}-sub-{suffix}")
}

/// What the Agent tool description says about concurrency right now.
fn swarm_concurrency_note() -> String {
    let snap = swarm::snapshot();
    let n = snap.stats.capacity;
    match snap.limit {
        swarm::Limit::Auto if !snap.remote && snap.measured.is_none() => {
            "Concurrency: the number of agents that work at once is measured automatically the first time you fan out; extra agents queue.".to_string()
        }
        _ => format!(
            "Concurrency: {n} agent{} work{} at once (you included); extra agents queue.",
            if n == 1 { "" } else { "s" },
            if n == 1 { "s" } else { "" }
        ),
    }
}

/// A background subagent's task: run it, then file its report.
fn background_task(
    task_ctx: ToolContext,
    task_input: Value,
    task_id: String,
    task_description: String,
    started_tx: tokio::sync::oneshot::Sender<()>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        let result = run_subagent_inner(&task_ctx, &task_input, Some(task_id.clone()), Some(started_tx)).await;
        let (status, text) = match result {
            Ok((text, false)) => ("done", text),
            Ok((text, true)) => ("error", text),
            Err(err) => ("error", format!("Subagent failed: {err:#}")),
        };
        task_ctx.state.background_agents.complete(AgentReport {
            id: task_id,
            parent: task_ctx.session_id.clone(),
            description: task_description,
            status: status.to_string(),
            text,
        });
    })
}

/// Start a subagent as a background task and return its id once it has
/// started (or its error if it could not start).
async fn spawn_background_subagent(ctx: &ToolContext, input: &Value) -> Result<String> {
    if ctx.depth >= 3 {
        return Err(anyhow!(
            "maximum subagent nesting depth (3) reached; finish this subtask and return to the parent"
        ));
    }
    let id = match input.get("resume").and_then(|v| v.as_str()).map(str::trim).filter(|v| !v.is_empty()) {
        Some(resume) => resume.to_string(),
        None => new_subagent_id(&ctx.session_id),
    };
    let description = input
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("background task")
        .to_string();
    let background = &ctx.state.background_agents;
    if background.is_running(&id) {
        return Err(anyhow!("agent {id} is already running in the background"));
    }
    background.register(&id, &ctx.session_id, &description);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let task_ctx = ctx.clone();
    let task_input = input.clone();
    let task_id = id.clone();
    let task_description = description.clone();
    let handle = tokio::spawn(background_task(task_ctx, task_input, task_id, task_description, started_tx));
    background.set_abort(&id, handle.abort_handle());
    if started_rx.await.is_err() {
        // It failed before starting: report that directly.
        let _ = handle.await;
        let ids = [id.clone()];
        let text = background
            .take_reports(&ctx.session_id, Some(&ids))
            .into_iter()
            .map(|report| report.text)
            .next()
            .unwrap_or_else(|| "the background agent did not start".to_string());
        return Err(anyhow!(text.trim_start_matches("Subagent failed: ").to_string()));
    }
    Ok(format!(
        "Started background agent {id} ({description}). It works on its own; its report will arrive as an <agent-report id=\"{id}\"> message. Keep working, call AgentWait to block until it finishes, or TaskStop to cancel it.\n\n[agent_id: {id}]"
    ))
}

/// The AgentWait tool: block until background agents finish, then return
/// their reports.
pub async fn agent_wait(ctx: &ToolContext, input: &Value) -> String {
    let background = &ctx.state.background_agents;
    let parent = ctx.session_id.clone();
    let requested: Option<Vec<String>> = match input.get("ids").or_else(|| input.get("id")) {
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
                .collect(),
        ),
        Some(Value::String(one)) if !one.trim().is_empty() => Some(vec![one.trim().to_string()]),
        _ => None,
    }
    .filter(|ids: &Vec<String>| !ids.is_empty());
    let targets: Vec<String> = match &requested {
        Some(ids) => ids.clone(),
        None => background.running(&parent).into_iter().map(|(id, _)| id).collect(),
    };
    if targets.is_empty() && !background.has_reports(&parent) {
        return "No background agents are running and no reports are waiting.".to_string();
    }
    let timeout = input
        .get("timeout_s")
        .and_then(|v| v.as_u64())
        .map(|s| std::time::Duration::from_secs(s.clamp(1, 3600)));
    let wait = background.wait_until(|bg| targets.iter().all(|id| !bg.is_running(id)));
    let timed_out = match timeout {
        Some(limit) => tokio::time::timeout(limit, wait).await.is_err(),
        None => {
            wait.await;
            false
        }
    };
    let reports = background.take_reports(&parent, requested.as_deref());
    let still: Vec<(String, String)> = background
        .running(&parent)
        .into_iter()
        .filter(|(id, _)| targets.contains(id))
        .collect();
    let mut out: Vec<String> = reports.iter().map(AgentReport::to_message_text).collect();
    if let Some(ids) = &requested {
        let unknown: Vec<&String> = ids
            .iter()
            .filter(|id| !reports.iter().any(|r| &r.id == *id) && !still.iter().any(|(s, _)| s == *id))
            .collect();
        if !unknown.is_empty() {
            out.push(format!(
                "No running background agent or unread report for: {}",
                unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    if !still.is_empty() {
        out.push(format!(
            "{}Still running: {}",
            if timed_out { "Timed out. " } else { "" },
            still
                .iter()
                .map(|(id, d)| format!("{id} ({d})"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if out.is_empty() {
        "All background agents have finished; their reports were already delivered.".to_string()
    } else {
        out.join("\n\n")
    }
}

/// Tell the UI a background agent was stopped by TaskStop.
pub fn announce_stopped_subagent(ctx: &ToolContext, id: &str, description: &str) {
    let record = ctx
        .state
        .subagents
        .lock()
        .unwrap()
        .iter()
        .find(|record| record.id == id)
        .cloned();
    ctx.state.abandon_subagent(id);
    if let Some(record) = record {
        emit_optional(
            &ctx.event_tx,
            AgentEvent::SubagentEnd {
                id: id.to_string(),
                agent_type: record.agent_type,
                description: description.to_string(),
                status: "stopped".to_string(),
                summary: "Stopped by TaskStop.".to_string(),
                duration_ms: 0,
                turns: record.turns,
                tool_calls: record.tool_calls,
            },
        );
    }
}

/// Stops a turn's background agents when the turn ends or is dropped.
struct BackgroundGuard {
    state: Arc<AppState>,
    parent: String,
}

impl Drop for BackgroundGuard {
    fn drop(&mut self) {
        self.state.background_agents.stop_children(&self.parent);
    }
}

fn emit_optional(tx: &Option<UnboundedSender<AgentEvent>>, event: AgentEvent) {
    if let Some(tx) = tx {
        let _ = tx.send(event);
    }
}

struct SubagentAbandonGuard {
    state: Arc<AppState>,
    id: String,
}

impl Drop for SubagentAbandonGuard {
    fn drop(&mut self) {
        // No-op once finish_subagent has set a final status.
        self.state.abandon_subagent(&self.id);
    }
}

fn trace_preview(text: &str, max: usize) -> String {
    let flat = text.replace('\r', "");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

/// Run one subagent to completion: (report for the parent, is_error).
/// `forced_id` names a fresh subagent (background spawns pick it up front);
/// `started` fires once `SubagentStart` was emitted.
async fn run_subagent_inner(
    ctx: &ToolContext,
    input: &Value,
    forced_id: Option<String>,
    started: Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<(String, bool)> {
    if ctx.depth >= 3 {
        return Err(anyhow!(
            "maximum subagent nesting depth (3) reached; finish this subtask and return to the parent"
        ));
    }
    let resume_id = input
        .get("resume")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    if let Some(id) = &resume_id {
        if id.len() > 160
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(anyhow!("invalid subagent resume id '{id}'"));
        }
    }
    let resuming = resume_id.is_some();
    let resume_dir = resume_id
        .as_ref()
        .map(|id| ctx.session_dir.join("subagents").join(id));
    let saved_meta = resume_dir.as_ref().and_then(|dir| load_subagent_meta(dir));
    let saved_messages = match &resume_dir {
        Some(dir) => Some(load_subagent_messages(dir)?),
        None => None,
    };
    let description = input
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| saved_meta.as_ref().map(|meta| meta.description.clone()))
        .unwrap_or_else(|| "delegated task".to_string());
    let prompt = match input.get("prompt").and_then(|v| v.as_str()) {
        Some(value) if !value.trim().is_empty() => value.to_string(),
        _ if resume_id.is_some() => {
            "Continue from where you stopped and finish the remaining work.".to_string()
        }
        _ => return Err(anyhow!("Agent tool requires 'prompt'.")),
    };
    let agent_type = input
        .get("subagent_type")
        .or_else(|| input.get("subagentType"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| saved_meta.as_ref().map(|meta| meta.agent_type.clone()))
        .unwrap_or_else(|| "general-purpose".to_string());
    let Some(def) = ctx.runtime.agents.get(&agent_type).cloned() else {
        let names: Vec<String> = ctx.runtime.agents.keys().cloned().collect();
        return Err(anyhow!(
            "unknown subagent type '{}'. Available: {}",
            agent_type,
            names.join(", ")
        ));
    };
    let parent_mode = ctx.permissions.current_mode();
    let child_mode = if parent_mode == PermissionMode::Plan {
        PermissionMode::Plan
    } else {
        def.permission_mode.unwrap_or(parent_mode)
    };
    let child_permissions = Arc::new(ctx.permissions.child(child_mode));
    let requested_model = input.get("model").and_then(|v| v.as_str()).or(def.model.as_deref());
    let model = ctx.runtime.model_for(requested_model);
    let requested_skills: Vec<String> = match input.get("skills") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
            .collect(),
        Some(Value::String(raw)) => raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    let output_schema = match input.get("output_schema") {
        Some(Value::Object(_)) => input.get("output_schema").cloned(),
        Some(Value::String(raw)) => {
            let text = std::fs::read_to_string(raw.trim())
                .with_context(|| format!("reading subagent output schema '{}'", raw.trim()))?;
            let schema: Value = serde_json::from_str(&text)
                .context("parsing subagent output_schema file")?;
            if !schema.is_object() {
                return Err(anyhow!("subagent output_schema must be a JSON Schema object"));
            }
            Some(schema)
        }
        Some(Value::Null) | None => None,
        Some(_) => {
            return Err(anyhow!(
                "Agent output_schema must be a JSON Schema object or a path to one"
            ))
        }
    };
    let requested_max_turns = input
        .get("max_turns")
        .and_then(|v| v.as_u64())
        .map(|v| v.max(1) as usize)
        .or_else(|| def.max_turns.map(|v| v.max(1)));
    // Subagents get the same budget as the session (unlimited unless the user
    // set one); a per-call or per-agent cap only ever narrows it.
    let child_max_turns = requested_max_turns
        .map(|value| value.min(ctx.runtime.max_turns.max(1)))
        .unwrap_or(ctx.runtime.max_turns.max(1));
    let (child_session_id, child_session_dir, child_messages) = if let Some(id) = resume_id {
        let dir = resume_dir.expect("resume dir exists");
        (id, dir, saved_messages.unwrap_or_default())
    } else {
        let id = forced_id.unwrap_or_else(|| new_subagent_id(&ctx.session_id));
        let dir = ctx.session_dir.join("subagents").join(&id);
        (id, dir, Vec::new())
    };
    let system_prompt = subagent_system_prompt(
        &ctx.runtime,
        &def,
        &description,
        &requested_skills,
    );

    let mode = parent_mode.to_string();
    let start_hook = ctx
        .runtime
        .hooks
        .run(
            "SubagentStart",
            &ctx.session_id,
            &mode,
            &json!({
                "agent_id": &child_session_id,
                "agent_type": &agent_type,
                "description": &description,
                "prompt": &prompt,
                "resumed": resuming,
            }),
            Some(agent_type.as_str()),
        )
        .await;
    for warning in &start_hook.warnings {
        emit_optional(&ctx.event_tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
    }
    if start_hook.denied() {
        return Err(anyhow!(
            "SubagentStart hook blocked the subagent: {}",
            start_hook.denial_reason()
        ));
    }
    let mut system_prompt = system_prompt;
    for context in &start_hook.additional_context {
        system_prompt.push_str(&format!("\n\n<hook_context>\n{context}\n</hook_context>"));
    }

    let started_at = chrono::Utc::now().to_rfc3339();
    if ctx.state.has_subagent(&child_session_id) {
        ctx.state
            .prepare_subagent_resume(&child_session_id, &agent_type, &description, &model);
        ctx.state.set_subagent_prompt(&child_session_id, &prompt);
    } else {
        ctx.state.start_subagent(SubagentRecord {
            id: child_session_id.clone(),
            agent_type: agent_type.clone(),
            description: description.clone(),
            model: model.clone(),
            parent_id: ctx.session_id.clone(),
            status: "running".to_string(),
            started_at,
            duration_ms: 0,
            turns: 0,
            tool_calls: 0,
            thinking: String::new(),
            report: String::new(),
            entries: Vec::new(),
            prompt: prompt.clone(),
            session_dir: child_session_dir.display().to_string(),
        });
    }
    // If this future is dropped (the turn was interrupted), the record must not
    // stay "running" forever.
    let _abandon_guard = SubagentAbandonGuard {
        state: ctx.state.clone(),
        id: child_session_id.clone(),
    };
    emit_optional(
        &ctx.event_tx,
        AgentEvent::SubagentStart {
            id: child_session_id.clone(),
            agent_type: agent_type.clone(),
            description: description.clone(),
            model: model.clone(),
            parent_id: ctx.session_id.clone(),
        },
    );
    if let Some(started) = started {
        let _ = started.send(());
    }

    let mut child = Agent::build(
        ctx.runtime.clone(),
        child_permissions,
        ctx.state.clone(),
        None,
        child_session_id.clone(),
        child_session_dir.clone(),
        child_messages,
        // Subagents ask through the same dialogs as the main agent (labeled
        // with their type); headless runs deny with a do-not-retry message.
        ctx.prompter.clone(),
        ctx.runtime.interactive,
        ctx.depth + 1,
        child_max_turns,
        system_prompt,
        model.clone(),
        def.tools.clone(),
        def.disallowed_tools.clone(),
    );
    child.output_schema = output_schema;
    child.agent_label = Some(agent_type.clone());
    child.slot = Some(swarm::AgentSlot::new(
        swarm::pool().clone(),
        swarm::Notifier::new(Some(child_session_id.clone()), ctx.event_tx.clone()),
    ));
    let (child_tx, mut child_rx) = unbounded_channel::<AgentEvent>();
    let state_forward = ctx.state.clone();
    let parent_tx_forward = ctx.event_tx.clone();
    let child_id_forward = child_session_id.clone();
    let agent_type_forward = agent_type.clone();
    let forward = tokio::spawn(async move {
        let mut last_was_text = false;
        let mut last_was_thinking = false;
        let mut tokens = StreamedTokens::default();
        while let Some(event) = child_rx.recv().await {
            if let AgentEvent::TextDelta(text) | AgentEvent::ThinkingDelta(text) = &event {
                if tokens.add(text) {
                    emit_optional(
                        &parent_tx_forward,
                        AgentEvent::SubagentTokens { id: child_id_forward.clone(), tokens: tokens.total },
                    );
                }
            }
            match event {
                // Scheduling and token counts of nested subagents go up to
                // the agent panel unchanged (they carry their own ids).
                event @ (AgentEvent::SubagentState { .. } | AgentEvent::SubagentTokens { .. }) => {
                    emit_optional(&parent_tx_forward, event);
                }
                AgentEvent::ThinkingDelta(text) => {
                    if !last_was_thinking {
                        state_forward.break_subagent_thinking(&child_id_forward);
                    }
                    last_was_thinking = true;
                    state_forward.append_subagent_thinking(&child_id_forward, &text);
                    emit_optional(
                        &parent_tx_forward,
                        AgentEvent::SubagentActivity {
                            id: child_id_forward.clone(),
                            agent_type: agent_type_forward.clone(),
                            kind: "thinking".to_string(),
                            name: None,
                            text,
                            is_error: false,
                        },
                    );
                }
                AgentEvent::TextDelta(text) => {
                    last_was_thinking = false;
                    state_forward.append_subagent_text(&child_id_forward, &text);
                    last_was_text = true;
                }
                AgentEvent::AssistantMessage(message) => {
                    if tokens.flush() {
                        emit_optional(
                            &parent_tx_forward,
                            AgentEvent::SubagentTokens { id: child_id_forward.clone(), tokens: tokens.total },
                        );
                    }
                    last_was_thinking = false;
                    let text = message.text();
                    if !text.trim().is_empty() && !last_was_text {
                        state_forward.append_subagent_text(&child_id_forward, &text);
                    }
                    last_was_text = false;
                }
                AgentEvent::ToolStart { name, input, .. } => {
                    last_was_text = false;
                    last_was_thinking = false;
                    let target = crate::render::activity_target(&name, &input);
                    let mut entry =
                        SubagentEntry::new("tool", Some(name.clone()), target.clone(), false);
                    entry.input = Some(input.clone());
                    state_forward.record_subagent_entry(&child_id_forward, entry);
                    state_forward.increment_subagent_tools(&child_id_forward);
                    emit_optional(
                        &parent_tx_forward,
                        AgentEvent::SubagentActivity {
                            id: child_id_forward.clone(),
                            agent_type: agent_type_forward.clone(),
                            kind: "tool_start".to_string(),
                            name: Some(name),
                            text: target,
                            is_error: false,
                        },
                    );
                }
                AgentEvent::ToolResult {
                    name,
                    output,
                    is_error,
                    ..
                } => {
                    last_was_thinking = false;
                    let preview = trace_preview(&output, 600);
                    state_forward.record_subagent_entry(
                        &child_id_forward,
                        SubagentEntry::new(
                            "tool_result",
                            Some(name.clone()),
                            trace_preview(&output, 200_000),
                            is_error,
                        ),
                    );
                    emit_optional(
                        &parent_tx_forward,
                        AgentEvent::SubagentActivity {
                            id: child_id_forward.clone(),
                            agent_type: agent_type_forward.clone(),
                            kind: "tool_result".to_string(),
                            name: Some(name),
                            text: preview,
                            is_error,
                        },
                    );
                }
                AgentEvent::Notice(message) => {
                    last_was_thinking = false;
                    state_forward.record_subagent_entry(
                        &child_id_forward,
                        SubagentEntry::new("notice", None, message.clone(), false),
                    );
                    emit_optional(
                        &parent_tx_forward,
                        AgentEvent::SubagentActivity {
                            id: child_id_forward.clone(),
                            agent_type: agent_type_forward.clone(),
                            kind: "notice".to_string(),
                            name: None,
                            text: message,
                            is_error: false,
                        },
                    );
                }
                _ => {}
            }
        }
    });
    let child_tx_opt = Some(child_tx);
    let turn = child.run_turn(&prompt, &child_tx_opt).await;
    child.event_tx = None;
    drop(child_tx_opt);
    let _ = forward.await;
    let meta = SubagentMeta {
        id: child_session_id.clone(),
        agent_type: agent_type.clone(),
        description: description.clone(),
        model: model.clone(),
    };
    save_subagent_state(&child_session_dir, &meta, &child.messages);
    let tool_calls = ctx
        .state
        .subagents
        .lock()
        .unwrap()
        .iter()
        .find(|record| record.id == child_session_id)
        .map(|record| record.tool_calls)
        .unwrap_or(0);
    let status = if turn.is_error { "error" } else { "done" };
    let report_for_record = if turn.result.trim().is_empty() {
        format!("Subagent '{}' finished without a text report.", agent_type)
    } else {
        turn.result.clone()
    };
    ctx.state.finish_subagent(
        &child_session_id,
        status,
        report_for_record.clone(),
        turn.duration_ms,
        turn.num_turns,
    );
    emit_optional(
        &ctx.event_tx,
        AgentEvent::SubagentEnd {
            id: child_session_id.clone(),
            agent_type: agent_type.clone(),
            description: description.clone(),
            status: status.to_string(),
            summary: report_for_record,
            duration_ms: turn.duration_ms,
            turns: turn.num_turns,
            tool_calls,
        },
    );

    let stop_hook = ctx
        .runtime
        .hooks
        .run(
            "SubagentStop",
            &ctx.session_id,
            &mode,
            &json!({
                "agent_id": &child_session_id,
                "agent_type": &agent_type,
                "description": &description,
                "last_assistant_message": &turn.result,
                "is_error": turn.is_error,
            }),
            Some(agent_type.as_str()),
        )
        .await;
    for warning in &stop_hook.warnings {
        emit_optional(&ctx.event_tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
    }
    for message in &stop_hook.system_messages {
        emit_optional(&ctx.event_tx, AgentEvent::Notice(message.clone()));
    }
    let resume_hint = format!("\n\n[agent_id: {}]", child_session_id);
    if turn.is_error {
        return Ok((
            format!(
                "Subagent '{}' ended with {}: {}{}",
                agent_type, turn.subtype, turn.result, resume_hint
            ),
            true,
        ));
    }
    if turn.result.trim().is_empty() {
        Ok((
            format!(
                "Subagent '{}' finished without a text report.{}",
                agent_type, resume_hint
            ),
            false,
        ))
    } else {
        Ok((format!("{}{}", turn.result, resume_hint), false))
    }
}

/// Estimated tokens a subagent streamed, reported at most every 250 ms.
/// Local servers send about one token per delta; chunkier streams are
/// estimated at four characters per token.
#[derive(Default)]
struct StreamedTokens {
    total: u64,
    reported: u64,
    last_report: Option<Instant>,
}

impl StreamedTokens {
    /// Count a delta; true when it is time to report.
    fn add(&mut self, text: &str) -> bool {
        self.total += ((text.chars().count() as u64) / 4).max(1);
        let due = self
            .last_report
            .map(|at| at.elapsed() >= std::time::Duration::from_millis(250))
            .unwrap_or(true);
        if due {
            self.mark();
        }
        due
    }

    /// True when there is an unreported count (end of a response).
    fn flush(&mut self) -> bool {
        let pending = self.total != self.reported;
        if pending {
            self.mark();
        }
        pending
    }

    fn mark(&mut self) {
        self.reported = self.total;
        self.last_report = Some(Instant::now());
    }
}

#[allow(dead_code)]
fn _keep(_: &ProviderClient, _: &ToolDef) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_tool_input_is_rejected_before_asking() {
        let bad = |name: &str, input: Value| invalid_tool_input(name, &input);
        assert_eq!(bad("Write", json!({"file_path": "", "content": "x"})).as_deref(), Some("`file_path` is empty"));
        assert_eq!(bad("Write", json!({"content": "x"})).as_deref(), Some("missing required field `file_path`"));
        assert_eq!(bad("Bash", json!({"command": "  "})).as_deref(), Some("`command` is empty"));
        assert_eq!(bad("Edit", json!({"file_path": 3, "old_string": "a", "new_string": "b"})).as_deref(), Some("`file_path` must be a string"));
        // Empty content and replacement strings are legitimate.
        assert_eq!(bad("Write", json!({"file_path": "a.txt", "content": ""})), None);
        assert_eq!(bad("Edit", json!({"file_path": "a", "old_string": "x", "new_string": ""})), None);
        assert_eq!(bad("mcp__x__y", json!({})), None);
    }

    #[test]
    fn rejected_calls_tell_the_model_to_wait() {
        let message = crate::ui::interrupted_denial_message("Bash");
        assert!(message.starts_with(crate::ui::USER_DENIED_PREFIX));
        assert!(message.contains("wait for the user's next message"));
    }

    #[test]
    fn token_estimate_grows_with_messages() {
        let one = estimate_tokens("system", &[Message::user_text("hello")]);
        let two = estimate_tokens("system", &[Message::user_text("hello"), Message::assistant_text("a longer reply")]);
        assert!(two > one);
    }

    #[test]
    fn parallel_read_only_batch_rules_and_agent_slugs() {
        assert!(tool_is_read_only_for_parallel("Read"));
        assert!(tool_is_read_only_for_parallel("Grep"));
        assert!(tool_is_read_only_for_parallel("WebSearch"));
        assert!(!tool_is_read_only_for_parallel("Edit"));
        assert!(!tool_is_read_only_for_parallel("Bash"));
        assert!(!tool_is_read_only_for_parallel("Agent"));
        assert!(!tool_is_read_only_for_parallel("mcp__demo__mutate"));
        assert_eq!(agent_slug("Security Auditor"), "security-auditor");
        assert_eq!(agent_slug("../evil"), "evil");
    }

    #[test]
    fn tool_scoping_matches_mcp_server_patterns() {
        assert!(tool_scope_matches("mcp__mock__*", "mcp__mock__echo"));
        assert!(tool_scope_matches("mcp__mock", "mcp__mock__echo"));
        assert!(tool_scope_matches("mcp__*", "mcp__other__x"));
        assert!(!tool_scope_matches("Read", "Write"));
        assert!(tool_is_available(&Some(vec!["Read".into(), "Grep".into()]), &[], "Grep"));
        assert!(!tool_is_available(&Some(vec!["Read".into()]), &[], "Write"));
        assert!(!tool_is_available(&None, &["Write".into(), "Edit".into()], "Edit"));
    }
}
