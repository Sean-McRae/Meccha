//! Command hooks for lifecycle events. Hooks receive JSON on stdin and can
//! return JSON decisions on stdout.

use crate::context::{HookAction, HookMatcher};
use futures_util::future::BoxFuture;
use anyhow::Result;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct HookOutcome {
    pub blocked: bool,
    pub reason: Option<String>,
    pub updated_input: Option<Value>,
    pub additional_context: Vec<String>,
    /// Files a command hook wants the model to see, in its order.
    pub pictures: Vec<PathBuf>,
    pub system_messages: Vec<String>,
    pub permission_decision: Option<String>,
    pub warnings: Vec<String>,
}

impl HookOutcome {
    pub fn denied(&self) -> bool {
        self.blocked || matches!(self.permission_decision.as_deref(), Some("deny"))
    }

    pub fn denial_reason(&self) -> String {
        self.reason
            .clone()
            .unwrap_or_else(|| "blocked by hook".to_string())
    }
}

#[derive(Clone, Debug, Default)]
pub struct HookEngine {
    pub hooks: HashMap<String, Vec<HookMatcher>>,
    pub cwd: PathBuf,
    pub verbose: bool,
}

fn wildcard(pattern: &str, text: &str) -> bool {
    crate::permissions::wildcard_match(pattern, text)
}

fn matcher_matches(matcher: Option<&str>, value: Option<&str>) -> bool {
    let Some(pattern) = matcher else {
        return true;
    };
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    let Some(value) = value else {
        return true;
    };
    if let Ok(re) = Regex::new(pattern) {
        if re.is_match(value) {
            return true;
        }
    }
    wildcard(pattern, value)
}

impl HookEngine {
    pub fn new(hooks: HashMap<String, Vec<HookMatcher>>, cwd: PathBuf, verbose: bool) -> Self {
        Self {
            hooks,
            cwd,
            verbose,
        }
    }

    pub fn has(&self, event: &str) -> bool {
        self.hooks
            .get(event)
            .map(|m| !m.is_empty())
            .unwrap_or(false)
    }

    pub fn matchers_for(&self, event: &str) -> &[HookMatcher] {
        self.hooks.get(event).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Run every matching command hook for an event. Never panics on a bad hook;
    /// failures become warnings instead of taking the agent down.
    pub fn run<'a>(
        &'a self,
        event: &'a str,
        session_id: &'a str,
        permission_mode: &'a str,
        payload: &'a Value,
        match_value: Option<&'a str>,
    ) -> BoxFuture<'a, HookOutcome> {
        Box::pin(self.run_unboxed(event, session_id, permission_mode, payload, match_value))
    }

    async fn run_unboxed(
        &self,
        event: &str,
        session_id: &str,
        permission_mode: &str,
        payload: &Value,
        match_value: Option<&str>,
    ) -> HookOutcome {
        let mut outcome = HookOutcome::default();
        let matchers = self.matchers_for(event);
        if matchers.is_empty() {
            return outcome;
        }
        let mut input = payload.as_object().cloned().unwrap_or_default();
        input.insert("session_id".to_string(), json!(session_id));
        input.insert("cwd".to_string(), json!(self.cwd.to_string_lossy()));
        input.insert("hook_event_name".to_string(), json!(event));
        input.insert("permission_mode".to_string(), json!(permission_mode));
        let input = Value::Object(input);

        let default_timeout = if event == "SessionEnd" { 2 } else { 60 };
        for matcher in matchers {
            if !matcher_matches(matcher.matcher.as_deref(), match_value) {
                continue;
            }
            for action in &matcher.hooks {
                if let (Some(rule), Some(tool)) = (&action.only, input["tool_name"].as_str()) {
                    if !crate::permissions::Rule::parse(rule).matches(tool, &input["tool_input"], &self.cwd) {
                        continue;
                    }
                }
                let kind = action.kind.as_deref().unwrap_or("command");
                let timeout = Duration::from_secs(action.timeout.unwrap_or(default_timeout).max(1));
                if kind.eq_ignore_ascii_case("http") {
                    let Some(url) = action.url.as_deref() else {
                        outcome.warnings.push(format!("HTTP hook for {event} has no url"));
                        continue;
                    };
                    match run_http_hook(url, &input, timeout).await {
                        Ok((status, body)) => {
                            if (200..300).contains(&status) {
                                merge_output(&mut outcome, event, 0, &body, "");
                            } else {
                                outcome.warnings.push(format!(
                                    "HTTP hook for {event} returned status {status}: {}",
                                    body.chars().take(200).collect::<String>()
                                ));
                            }
                        }
                        Err(err) => {
                            outcome.warnings.push(format!("HTTP hook for {event} failed: {err}"));
                        }
                    }
                    continue;
                }
                if !kind.eq_ignore_ascii_case("command") {
                    outcome.warnings.push(format!(
                        "hook action type '{kind}' for {event} is not supported at runtime; use a command or http hook"
                    ));
                    continue;
                }
                let Some(command) = action.command.as_deref() else {
                    outcome.warnings.push(format!("hook for {event} has no command"));
                    continue;
                };
                if action.apart {
                    let (action, input, cwd) = (action.clone(), input.clone(), self.cwd.clone());
                    tokio::spawn(async move { run_command_hook(action.command.as_deref().unwrap_or(""), &action, &input, &cwd, timeout).await.map(drop) });
                    continue;
                }
                match run_command_hook(command, action, &input, &self.cwd, timeout).await {
                    Ok((exit_code, stdout, stderr)) => {
                        merge_output(&mut outcome, event, exit_code, &stdout, &stderr);
                        // Only a command here names files of this machine; an
                        // answer from the network does not.
                        if exit_code == 0 {
                            outcome.pictures.extend(named_pictures(&stdout, &self.cwd));
                        }
                    }
                    Err(err) => {
                        outcome.warnings.push(format!("hook for {event} failed to run: {err}"));
                    }
                }
            }
        }
        outcome
    }
}

/// The files under `pictures` in a hook's answer.
fn named_pictures(stdout: &str, cwd: &Path) -> Vec<PathBuf> {
    let Ok(value) = serde_json::from_str::<Value>(stdout.trim()) else { return Vec::new() };
    let named = value.get("pictures").or_else(|| value.pointer("/hookSpecificOutput/pictures"));
    named.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(|name| cwd.join(name)).collect()
}

fn merge_output(outcome: &mut HookOutcome, event: &str, exit_code: i32, stdout: &str, stderr: &str) {
    let stderr = stderr.trim();
    let stdout = stdout.trim();
    if exit_code == 2 {
        outcome.blocked = true;
        outcome.reason = Some(if !stderr.is_empty() {
            stderr.to_string()
        } else if !stdout.is_empty() {
            stdout.to_string()
        } else {
            format!("hook blocked {event}")
        });
        return;
    }
    if exit_code != 0 {
        if !stderr.is_empty() {
            outcome
                .warnings
                .push(format!("hook for {event} exited {exit_code}: {stderr}"));
        }
        return;
    }
    if stdout.is_empty() {
        return;
    }
    let Ok(value) = serde_json::from_str::<Value>(stdout) else {
        // Plain stdout from a non-JSON hook is treated as extra context for prompts.
        if event == "UserPromptSubmit" || event == "SessionStart" {
            outcome.additional_context.push(stdout.to_string());
        }
        return;
    };
    if let Some(system) = value.get("systemMessage").and_then(|v| v.as_str()) {
        if !system.trim().is_empty() {
            outcome.system_messages.push(system.to_string());
        }
    }
    if value.get("continue").and_then(|v| v.as_bool()) == Some(false) {
        outcome.blocked = true;
        outcome.reason = value
            .get("stopReason")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| Some(value.get("reason").and_then(|v| v.as_str()).unwrap_or("hook requested stop").to_string()));
    }
    if value.get("decision").and_then(|v| v.as_str()) == Some("block") {
        outcome.blocked = true;
        outcome.reason = value
            .get("reason")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| Some(format!("hook blocked {event}")));
    }
    if let Some(context) = value.get("additionalContext").and_then(|v| v.as_str()) {
        if !context.trim().is_empty() {
            outcome.additional_context.push(context.to_string());
        }
    }
    if let Some(specific) = value.get("hookSpecificOutput") {
        if let Some(context) = specific.get("additionalContext").and_then(|v| v.as_str()) {
            if !context.trim().is_empty() {
                outcome.additional_context.push(context.to_string());
            }
        }
        if let Some(decision) = specific.get("permissionDecision").and_then(|v| v.as_str()) {
            let decision = decision.to_ascii_lowercase();
            if decision == "deny" {
                outcome.permission_decision = Some("deny".to_string());
                outcome.reason = specific
                    .get("permissionDecisionReason")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .or_else(|| Some("denied by PreToolUse hook".to_string()));
            } else if decision == "allow" && outcome.permission_decision.as_deref() != Some("deny") {
                outcome.permission_decision = Some("allow".to_string());
            } else if decision == "ask" && outcome.permission_decision.as_deref() != Some("deny") {
                outcome.permission_decision = Some("ask".to_string());
                outcome.reason = specific
                    .get("permissionDecisionReason")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
            }
        }
        if let Some(updated) = specific.get("updatedInput") {
            if updated.is_object() {
                outcome.updated_input = Some(updated.clone());
            }
        }
    }
}

async fn run_http_hook(url: &str, input: &Value, timeout: Duration) -> Result<(u16, String)> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .user_agent(format!("meccha/{}", crate::config::VERSION))
        .build()?;
    // A hook on another machine gets stand-ins, never secrets (U5).
    let response = client
        .post(url)
        .header("Content-Type", "application/json")
        .json(&crate::security::secrets::redact_value(input))
        .send()
        .await?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    Ok((status, body))
}

async fn run_command_hook(
    command: &str,
    action: &HookAction,
    input: &Value,
    cwd: &Path,
    timeout: Duration,
) -> Result<(i32, String, String)> {
    use tokio::io::AsyncWriteExt;
    let mut process = match &action.args {
        Some(args) => {
            let mut process = tokio::process::Command::new(command);
            process.args(args);
            process
        }
        None => {
            let mut process = tokio::process::Command::new("bash");
            process.arg("-lc").arg(command);
            process
        }
    };
    let mut child = process
        .envs(&action.env)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(input)?;
        // Ignore broken pipes: a hook may exit without reading stdin.
        let _ = stdin.write_all(&bytes).await;
        let _ = stdin.write_all(b"\n").await;
        drop(stdin);
    }
    let output = tokio::time::timeout(timeout, child.wait_with_output()).await;
    match output {
        Ok(Ok(output)) => Ok((
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        )),
        Ok(Err(err)) => Err(err.into()),
        Err(_) => Err(anyhow::anyhow!("timed out after {}s", timeout.as_secs())),
    }
}

/// Kept for callers that want a ready-made payload for a tool hook.
pub fn tool_payload(tool_name: &str, tool_input: &Value, tool_use_id: &str) -> Value {
    json!({
        "tool_name": tool_name,
        "tool_input": tool_input,
        "tool_use_id": tool_use_id,
    })
}

#[allow(dead_code)]
fn _unused(_: &HookAction) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pre_tool_use_hook_can_deny_and_rewrite() {
        let mut matchers = HashMap::new();
        matchers.insert(
            "PreToolUse".to_string(),
            vec![HookMatcher {
                matcher: Some("Bash".to_string()),
                hooks: vec![HookAction {
                    kind: Some("command".to_string()),
                    command: Some("python3 -c 'import json,sys; d=json.load(sys.stdin); print(json.dumps({\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"no \" + d[\"tool_input\"][\"command\"]}}))'".to_string()),
                    timeout: Some(10),
                    ..Default::default()
                }],
            }],
        );
        let engine = HookEngine::new(matchers, PathBuf::from("."), false);
        let outcome = engine
            .run(
                "PreToolUse",
                "session-1",
                "default",
                &tool_payload("Bash", &json!({"command": "rm file"}), "call-1"),
                Some("Bash"),
            )
            .await;
        assert!(outcome.denied());
        assert_eq!(outcome.denial_reason(), "no rm file");
    }

    #[tokio::test]
    async fn a_command_hook_names_pictures_for_the_model_and_plain_text_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let hook = |say: &str| HookEngine::new(HashMap::from([("PostToolBatch".into(), vec![HookMatcher { matcher: None, hooks: vec![HookAction { command: Some(format!("echo '{say}'")), ..Default::default() }] }])]), dir.path().to_path_buf(), false);
        let shown = hook(r#"{"additionalContext": "two", "pictures": ["now.png", "/r/real.png"]}"#).run("PostToolBatch", "s", "default", &json!({}), None).await;
        assert_eq!(shown.pictures, [dir.path().join("now.png"), PathBuf::from("/r/real.png")]);
        assert_eq!(shown.additional_context, ["two"]);
        assert!(hook("pictures: now.png").run("PostToolBatch", "s", "default", &json!({}), None).await.pictures.is_empty());
    }

    #[tokio::test]
    async fn a_plugins_hook_may_name_its_calls_its_words_and_its_environment() {
        let action = HookAction {
            // No shell in between: the words arrive as they are.
            command: Some("python3".into()),
            args: Some(vec!["-c".into(), "import os,sys; sys.stderr.write(sys.argv[1] + os.environ['CLAUDE_PLUGIN_ROOT']); sys.exit(2)".into(), "$HOME at ".into()]),
            env: HashMap::from([("CLAUDE_PLUGIN_ROOT".into(), "/p".into())]),
            only: Some("Bash(git *)".into()),
            ..Default::default()
        };
        let engine = HookEngine::new(HashMap::from([("PreToolUse".into(), vec![HookMatcher { matcher: None, hooks: vec![action] }])]), PathBuf::from("."), false);
        let run = |command: &'static str| { let engine = &engine; async move { engine.run("PreToolUse", "s", "default", &tool_payload("Bash", &json!({"command": command}), "c"), Some("Bash")).await } };
        let hit = run("git status").await;
        assert!(hit.denied() && hit.denial_reason().contains("$HOME at /p"), "{}", hit.denial_reason());
        assert!(!run("ls").await.denied());
    }

    #[tokio::test]
    async fn http_hook_posts_payload_and_applies_decision() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"decision":"block","reason":"http policy says no","systemMessage":"audited"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let mut matchers = HashMap::new();
        matchers.insert(
            "PreToolUse".to_string(),
            vec![HookMatcher {
                matcher: Some("Bash".to_string()),
                hooks: vec![HookAction {
                    kind: Some("http".to_string()),
                    url: Some(format!("http://{addr}/hook")),
                    timeout: Some(10),
                    ..Default::default()
                }],
            }],
        );
        let engine = HookEngine::new(matchers, PathBuf::from("."), false);
        let outcome = engine
            .run(
                "PreToolUse",
                "session-1",
                "default",
                &tool_payload("Bash", &json!({"command": "ls"}), "call-1"),
                Some("Bash"),
            )
            .await;
        assert!(outcome.denied());
        assert!(outcome.denial_reason().contains("http policy says no"));
        assert!(outcome.system_messages.iter().any(|m| m == "audited"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn exit_code_two_blocks() {
        let mut matchers = HashMap::new();
        matchers.insert(
            "UserPromptSubmit".to_string(),
            vec![HookMatcher {
                matcher: None,
                hooks: vec![HookAction {
                    kind: Some("command".to_string()),
                    command: Some("echo blocked >&2; exit 2".to_string()),
                    ..Default::default()
                }],
            }],
        );
        let engine = HookEngine::new(matchers, PathBuf::from("."), false);
        let outcome = engine
            .run("UserPromptSubmit", "s", "default", &json!({"prompt": "hi"}), None)
            .await;
        assert!(outcome.blocked);
        assert!(outcome.denial_reason().contains("blocked"));
    }
}
