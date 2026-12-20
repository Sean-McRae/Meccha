//! The agent loop: streaming model calls, context-isolated subagents, parallel
//! tool batches, automatic review, compaction, hooks, permissions, and sessions.

use crate::config::PermissionMode;
use crate::context::encode_project_dir;
use crate::hooks::tool_payload;
use crate::permissions::{permission_target, Decision, PermissionEngine};
use crate::provider::{Block, ChatRequest, Delta, Message, ProviderClient, ToolDef, Usage};
use crate::runtime::Runtime;
use crate::sessions::{transcript_for_summary, SessionMeta, SessionStore};
use crate::tools::{
    builtin_tool_defs, execute_tool, AppState, SubagentEntry, SubagentRecord, ToolContext,
    ToolOutcome,
};
use crate::ui::{DenyPrompter, PermissionChoice, Prompter};
use anyhow::{anyhow, Result};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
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
    Result(TurnResult),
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
    sent_init: bool,
    event_tx: Option<UnboundedSender<AgentEvent>>,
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
        defs.extend(self.runtime.mcp.tool_defs());
        // Agent is not available to read-only built-in subagents because their
        // allow-lists do not include it.
        defs.into_iter()
            .filter(|def| tool_is_available(&self.allowed_tools, &self.disallowed_tools, &def.name))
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

    fn persist_message(&mut self, message: &Message) {
        if let Some(session) = &mut self.session {
            let _ = session.append_message(message);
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
        let estimated = estimate_tokens(&self.system_prompt, &self.messages);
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
        let request = ChatRequest {
            model: self.model.clone(),
            system: "You compress long coding-agent conversations into high-signal handoff summaries. Preserve: the user's goals and constraints, decisions made, files created/edited with exact paths, important code facts, commands and test results (pass/fail), unresolved bugs, and the next concrete steps. Do not invent anything. Output concise Markdown with sections: Goal, Current state, Files, Verification, Open issues, Next steps.".to_string(),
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
            },
            Decision::Deny(reason) => PreparedCall {
                id: id.to_string(),
                name: name.to_string(),
                input,
                pre_outcome: Some(ToolOutcome::err(format!("Permission denied: {reason}"))),
                context: pre_context,
            },
            Decision::Ask(reason) => {
                if !self.interactive && self.prompter.ask_permission(name, &input, &reason) == PermissionChoice::Deny {
                    // Headless prompter always denies; use a precise message.
                    let target = permission_target(name, &input);
                    let label = if target.is_empty() { name.to_string() } else { format!("{name}({target})") };
                    return PreparedCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        input,
                        pre_outcome: Some(ToolOutcome::err(format!(
                            "Permission needed for {label} ({reason}), but interactive approval is unavailable. Pass --allowedTools, set a permission rule, or use --permission-mode bypassPermissions."
                        ))),
                        context: pre_context,
                    };
                }
                if self.interactive {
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
                }
                event_tx(tx, AgentEvent::PromptActive(true));
                let choice = self.prompter.ask_permission(name, &input, &reason);
                event_tx(tx, AgentEvent::PromptActive(false));
                match choice {
                    PermissionChoice::Allow => PreparedCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        input,
                        pre_outcome: None,
                        context: pre_context,
                    },
                    PermissionChoice::AllowAlways => {
                        self.permissions.remember_session(name, &input);
                        PreparedCall {
                            id: id.to_string(),
                            name: name.to_string(),
                            input,
                            pre_outcome: None,
                            context: pre_context,
                        }
                    }
                    PermissionChoice::Deny => PreparedCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        input,
                        pre_outcome: Some(ToolOutcome::err(format!(
                            "Permission denied for {name}.",
                        ))),
                        context: pre_context,
                    },
                }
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

    async fn execute_tool_batch(
        &self,
        tx: &Option<UnboundedSender<AgentEvent>>,
        tool_uses: &[(String, String, Value)],
    ) -> Vec<Block> {
        let ctx = self.tool_context();
        let mut prepared = Vec::with_capacity(tool_uses.len());
        for (id, name, input) in tool_uses {
            prepared.push(self.prepare_tool_call(tx, id, name, input).await);
        }
        for call in &prepared {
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
            && ready_indices
                .iter()
                .any(|index| prepared[*index].name == "Agent");
        let mut outcomes: Vec<Option<ToolOutcome>> = (0..prepared.len()).map(|_| None).collect();
        if parallel {
            let futures = ready_indices.iter().map(|index| {
                let call = &prepared[*index];
                let ctx = ctx.clone();
                async move { execute_tool(&ctx, &call.name, &call.input).await }
            });
            let results = join_all(futures).await;
            for (index, outcome) in ready_indices.iter().zip(results) {
                outcomes[*index] = Some(outcome);
            }
        } else {
            for index in ready_indices {
                let call = &prepared[index];
                outcomes[index] = Some(execute_tool(&ctx, &call.name, &call.input).await);
            }
        }
        let mut result_blocks = Vec::with_capacity(prepared.len());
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
        result_blocks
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
        self.emit_tx(
            tx,
            AgentEvent::Notice(format!(
                "Auto-review: {} files changed; running an isolated code-reviewer subagent…",
                files.len()
            )),
        );
        let input = json!({
            "description": "Review edited files",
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
        let user_message = Message::user_text(effective_prompt);
        self.messages.push(user_message.clone());
        self.persist_message(&user_message);
        self.emit_tx(tx, AgentEvent::UserMessage(user_message));

        let max_turns = self.max_turns.max(1);
        let mut final_text = String::new();
        let mut subtype = "success".to_string();
        let mut stop_reason: Option<String> = None;
        let mut reviewed_this_turn = false;

        loop {
            if turns >= max_turns {
                subtype = "error_max_turns".to_string();
                break;
            }
            if let Err(err) = self.maybe_compact(tx).await {
                self.emit_tx(tx, AgentEvent::Notice(format!("Compaction warning: {err:#}")));
            }
            let request = ChatRequest {
                model: self.model.clone(),
                system: self.system_prompt.clone(),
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
            let response = self.runtime.provider.stream(&request, &on_delta).await;
            api_ms += api_started.elapsed().as_millis() as u64;
            let response = match response {
                Ok(r) => r,
                Err(err) => {
                    subtype = "error_during_execution".to_string();
                    final_text = format!("Provider error: {err:#}");
                    break;
                }
            };
            turns += 1;
            self.record_usage(&response.usage, &response.model, &mut model_usage);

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
            let assistant_message = Message::assistant_blocks(response.content.clone());
            self.messages.push(assistant_message.clone());
            self.persist_message(&assistant_message);
            self.emit_tx(tx, AgentEvent::AssistantMessage(assistant_message));

            if tool_uses.is_empty() {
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
                break;
            }

            if !response.text().trim().is_empty() {
                final_text = response.text();
            }
            let result_blocks = self.execute_tool_batch(tx, &tool_uses).await;
            let mut user_content = result_blocks;
            if self.runtime.auto_verify && self.depth == 0 && !reviewed_this_turn {
                let edited = self.state.edited_this_turn_snapshot();
                if edited.len() >= 2 {
                    reviewed_this_turn = true;
                    self.state.clear_edited_this_turn();
                    if let Some(report) = self.run_auto_review(tx, &edited).await {
                        user_content.push(Block::Text {
                            text: format!(
                                "<auto_verify>\nAn isolated code-reviewer subagent reviewed the multi-file edits in this turn. Treat these as review findings to address if real; do not blindly follow incorrect suggestions.\n\n{report}\n</auto_verify>"
                            ),
                        });
                    }
                }
            }
            let tool_message = Message::user_blocks(user_content);
            self.messages.push(tool_message.clone());
            self.persist_message(&tool_message);
            self.emit_tx(tx, AgentEvent::UserMessage(tool_message));
        }

        self.state.clear_edited_this_turn();
        if subtype == "error_max_turns" {
            final_text = format!(
                "Reached the maximum of {max_turns} model turns before the task finished. Continue with a higher --max-turns or resume the session.{}",
                if final_text.is_empty() { String::new() } else { format!("\n\nLast assistant text:\n{final_text}") }
            );
        }
        let mut result = TurnResult::new(&self.session_id, &subtype, subtype != "success");
        result.duration_ms = started.elapsed().as_millis() as u64;
        result.duration_api_ms = api_ms;
        result.num_turns = turns;
        result.result = final_text;
        result.usage = self.state.total_usage();
        result.model_usage = model_usage;
        result.stop_reason = stop_reason;
        self.emit_tx(tx, AgentEvent::Result(result.clone()));
        self.event_tx = None;
        result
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
    Ok(Agent::build(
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
    ))
}

fn subagent_system_prompt(runtime: &Runtime, def: &crate::context::AgentDef, description: &str) -> String {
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
    if !runtime.loaded.memory.is_empty() {
        prompt.push_str("\n# Project memory\n");
        prompt.push_str(&runtime.loaded.memory);
        prompt.push('\n');
    }
    prompt
}

async fn run_subagent_from_agent(parent: &Agent, input: &Value) -> Result<String> {
    let ctx = parent.tool_context();
    run_subagent_inner(&ctx, input).await
}

/// Entry point used by the Agent tool. Runs a fresh, context-isolated subagent.
pub async fn run_subagent(ctx: &ToolContext, input: &Value) -> Result<String> {
    run_subagent_inner(ctx, input).await
}

fn emit_optional(tx: &Option<UnboundedSender<AgentEvent>>, event: AgentEvent) {
    if let Some(tx) = tx {
        let _ = tx.send(event);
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

async fn run_subagent_inner(ctx: &ToolContext, input: &Value) -> Result<String> {
    if ctx.depth >= 3 {
        return Err(anyhow!(
            "maximum subagent nesting depth (3) reached; finish this subtask and return to the parent"
        ));
    }
    let description = input
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("delegated task")
        .to_string();
    let prompt = input
        .get("prompt")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Agent tool requires 'prompt'."))?;
    let agent_type = input
        .get("subagent_type")
        .or_else(|| input.get("subagentType"))
        .and_then(|v| v.as_str())
        .unwrap_or("general-purpose");
    let Some(def) = ctx.runtime.agents.get(agent_type).cloned() else {
        let names: Vec<String> = ctx.runtime.agents.keys().cloned().collect();
        return Err(anyhow!(
            "unknown subagent type '{agent_type}'. Available: {}",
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
    let suffix = format!(
        "{}-{}",
        SPAWN_COUNTER.fetch_add(1, Ordering::SeqCst),
        &uuid::Uuid::new_v4().simple().to_string()[..6]
    );
    let child_session_id = format!("{}-sub-{suffix}", ctx.session_id);
    let child_session_dir = ctx.session_dir.join("subagents").join(&child_session_id);
    let system_prompt = subagent_system_prompt(&ctx.runtime, &def, &description);

    let mode = parent_mode.to_string();
    let start_hook = ctx
        .runtime
        .hooks
        .run(
            "SubagentStart",
            &ctx.session_id,
            &mode,
            &json!({
                "agent_id": child_session_id,
                "agent_type": agent_type,
                "description": description,
                "prompt": prompt,
            }),
            Some(agent_type),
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

    let child_max_turns = ctx.runtime.max_turns.clamp(8, 30);
    let started_at = chrono::Utc::now().to_rfc3339();
    ctx.state.start_subagent(SubagentRecord {
        id: child_session_id.clone(),
        agent_type: agent_type.to_string(),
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
    });
    emit_optional(
        &ctx.event_tx,
        AgentEvent::SubagentStart {
            id: child_session_id.clone(),
            agent_type: agent_type.to_string(),
            description: description.clone(),
            model: model.clone(),
            parent_id: ctx.session_id.clone(),
        },
    );

    let mut child = Agent::build(
        ctx.runtime.clone(),
        child_permissions,
        ctx.state.clone(),
        None,
        child_session_id.clone(),
        child_session_dir,
        Vec::new(),
        Arc::new(DenyPrompter),
        false,
        ctx.depth + 1,
        child_max_turns,
        system_prompt,
        model,
        def.tools.clone(),
        def.disallowed_tools.clone(),
    );
    let (child_tx, mut child_rx) = unbounded_channel::<AgentEvent>();
    let state_forward = ctx.state.clone();
    let parent_tx_forward = ctx.event_tx.clone();
    let child_id_forward = child_session_id.clone();
    let agent_type_forward = agent_type.to_string();
    let forward = tokio::spawn(async move {
        let mut last_was_text = false;
        let mut last_was_thinking = false;
        while let Some(event) = child_rx.recv().await {
            match event {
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
                    let target = permission_target(&name, &input);
                    state_forward.record_subagent_entry(
                        &child_id_forward,
                        SubagentEntry {
                            kind: "tool".to_string(),
                            name: Some(name.clone()),
                            text: target.clone(),
                            is_error: false,
                        },
                    );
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
                        SubagentEntry {
                            kind: "tool_result".to_string(),
                            name: Some(name.clone()),
                            text: preview.clone(),
                            is_error,
                        },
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
                        SubagentEntry {
                            kind: "notice".to_string(),
                            name: None,
                            text: message.clone(),
                            is_error: false,
                        },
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
    let turn = child.run_turn(prompt, &child_tx_opt).await;
    child.event_tx = None;
    drop(child_tx_opt);
    let _ = forward.await;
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
            agent_type: agent_type.to_string(),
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
                "agent_id": child_session_id,
                "agent_type": agent_type,
                "description": description,
                "last_assistant_message": turn.result,
                "is_error": turn.is_error,
            }),
            Some(agent_type),
        )
        .await;
    for warning in &stop_hook.warnings {
        emit_optional(&ctx.event_tx, AgentEvent::Notice(format!("Hook warning: {warning}")));
    }
    for message in &stop_hook.system_messages {
        emit_optional(&ctx.event_tx, AgentEvent::Notice(message.clone()));
    }
    if turn.is_error {
        return Ok(format!(
            "Subagent '{}' ended with {}: {}",
            agent_type, turn.subtype, turn.result
        ));
    }
    if turn.result.trim().is_empty() {
        Ok(format!("Subagent '{}' finished without a text report.", agent_type))
    } else {
        Ok(turn.result)
    }
}

#[allow(dead_code)]
fn _keep(_: &ProviderClient, _: &ToolDef) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_estimate_grows_with_messages() {
        let one = estimate_tokens("system", &[Message::user_text("hello")]);
        let two = estimate_tokens("system", &[Message::user_text("hello"), Message::assistant_text("a longer reply")]);
        assert!(two > one);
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
