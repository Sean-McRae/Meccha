use anyhow::{anyhow, Context as _, Result};
use clap::Parser;
use meccha::agent::{create_main_agent, estimate_tokens, Agent, AgentEvent, TurnResult};
use meccha::cli::{
    Cli, CliCommand, ConfigAction, EvolveArgs, McpAction, SessionsAction, SetProviderArgs,
};
use meccha::config::{
    config_dir, config_file, load_app_config, resolve_provider, resolve_user_path, save_app_config,
    AppConfigFile, PermissionMode, ProviderOverrides, ResolvedProvider, VERSION,
};
use meccha::context::{
    build_system_prompt, load_context, LoadOptions, PromptContext, SettingSources,
};
use meccha::evolve::{propose_skill, record_lesson, save_skill};
use meccha::hooks::HookEngine;
use meccha::interactive::{run_repl, term_color_enabled, InteractivePrompter};
use meccha::mcp::McpManager;
use meccha::permissions::PermissionEngine;
use meccha::provider::{ChatRequest, Message, ProviderClient, ToolDef};
use meccha::render::{render_events, InputFormat, OutputFormat, RenderOptions};
use meccha::runtime::{resolved_provider_summary, Runtime};
use meccha::sessions::{export_markdown, list_sessions, SessionStore};
use meccha::ui::{DenyPrompter, Prompter};
use meccha::tools::AppState;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc::unbounded_channel;

struct Prepared {
    runtime: Arc<Runtime>,
    session: Option<SessionStore>,
    messages: Vec<Message>,
    resolved: ResolvedProvider,
    allowed_patterns: Vec<String>,
    disallowed_patterns: Vec<String>,
    tools_patterns: Option<Vec<String>>,
    startup_messages: Vec<String>,
    persist: bool,
}

fn split_tool_patterns(values: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in values {
        let mut current = String::new();
        let mut depth = 0i32;
        for ch in raw.chars() {
            match ch {
                '(' => {
                    depth += 1;
                    current.push(ch);
                }
                ')' => {
                    depth -= 1;
                    current.push(ch);
                }
                ',' | ' ' | '\t' | '\n' if depth <= 0 => {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_string());
                    }
                    current.clear();
                }
                _ => current.push(ch),
            }
        }
        let trimmed = current.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    out
}

async fn prepare(cli: &Cli, start_session: bool) -> Result<Prepared> {
    let process_cwd = std::env::current_dir().context("getting current directory")?;
    let raw_cwd = match &cli.cwd {
        Some(path) => {
            if path.is_absolute() {
                path.clone()
            } else {
                process_cwd.join(path)
            }
        }
        None => process_cwd.clone(),
    };
    let cwd = std::fs::canonicalize(&raw_cwd).unwrap_or(raw_cwd);
    if !cwd.is_dir() {
        return Err(anyhow!("working directory does not exist: {}", cwd.display()));
    }
    // Auxiliary CLI paths are relative to the directory the user invoked
    // Meccha from, not to --cwd (which only sets the agent's workspace).
    let add_dirs: Vec<PathBuf> = cli
        .add_dirs
        .iter()
        .map(|p| resolve_user_path(&p.to_string_lossy(), &process_cwd))
        .filter(|p| p.is_dir())
        .collect();
    let plugin_dirs: Vec<PathBuf> = cli
        .plugin_dirs
        .iter()
        .map(|p| resolve_user_path(&p.to_string_lossy(), &process_cwd))
        .collect();

    let overrides = ProviderOverrides {
        protocol: cli.protocol,
        base_url: cli.base_url.clone(),
        api_key: cli.api_key.clone(),
        model: cli.model.clone(),
        small_model: cli.small_model.clone(),
        max_tokens: cli.max_tokens,
    };
    let resolved = resolve_provider(&overrides)?;
    let app: AppConfigFile = load_app_config().unwrap_or_default();

    let stdin_is_tty = std::io::stdin().is_terminal();
    let interactive = !cli.print
        && cli.prompt.is_empty()
        && cli.input_format == InputFormat::Text
        && stdin_is_tty;

    let mut sources = match &cli.setting_sources {
        Some(value) => SettingSources::parse(value)?,
        None => SettingSources::default(),
    };
    if cli.bare {
        sources = SettingSources {
            user: false,
            project: false,
            local: false,
        };
    }
    let mut loaded = load_context(&LoadOptions {
        cwd: cwd.clone(),
        add_dirs: add_dirs.clone(),
        sources,
        settings_override: cli.settings.clone(),
        agents_json: cli.agents.clone(),
        plugin_dirs,
        mcp_configs: cli.mcp_configs.clone(),
        bare: cli.bare,
    });
    let mcp = Arc::new(McpManager::connect_all(&loaded.mcp_servers, &cwd).await);
    loaded.warnings.extend(mcp.warnings.clone());

    let model = cli
        .model
        .clone()
        .or_else(|| loaded.settings.model.clone())
        .unwrap_or_else(|| resolved.config.model.clone());
    let small_model = cli
        .small_model
        .clone()
        .or_else(|| resolved.config.small_model.clone());
    let max_tokens = cli.max_tokens.unwrap_or(resolved.config.max_tokens).max(1);
    let auto_verify = if cli.no_auto_verify {
        false
    } else if cli.auto_verify {
        true
    } else {
        loaded
            .settings
            .auto_verify
            .or(app.auto_verify)
            .unwrap_or(true)
    };
    let mode = if cli.dangerously_skip_permissions {
        PermissionMode::BypassPermissions
    } else {
        cli.permission_mode
            .or(loaded.settings.permissions.default_mode)
            .or(app.permission_mode)
            .unwrap_or(PermissionMode::Default)
    };
    let allowed_patterns = split_tool_patterns(&cli.allowed_tools);
    let disallowed_patterns = split_tool_patterns(&cli.disallowed_tools);
    let tools_patterns = cli
        .tools
        .as_ref()
        .map(|raw| split_tool_patterns(std::slice::from_ref(raw)));
    let max_turns = cli
        .max_turns
        .or(app.max_turns)
        .unwrap_or(120)
        .clamp(1, 500);

    if cli.max_budget_usd.is_some()
        && !resolved
            .config
            .pricing
            .as_ref()
            .map(|p| p.configured())
            .unwrap_or(false)
    {
        return Err(anyhow!(
            "--max-budget-usd requires provider.pricing in config.json (input_per_million, output_per_million, cache_read_per_million, cache_creation_per_million). Meccha does not invent prices."
        ));
    }
    let permissions = Arc::new(PermissionEngine::new(
        cwd.clone(),
        add_dirs.clone(),
        mode,
        interactive,
        &loaded.settings.permissions,
        &allowed_patterns,
        &disallowed_patterns,
    ));
    let hooks = Arc::new(HookEngine::new(
        loaded.settings.hooks.clone(),
        cwd.clone(),
        cli.verbose,
    ));

    let persist = !cli.no_persist;
    let resume_mode = cli.continue_session || cli.resume.is_some();
    let mut session: Option<SessionStore> = None;
    let mut messages: Vec<Message> = Vec::new();
    let mut startup_messages: Vec<String> = Vec::new();
    let mut hook_context: Option<String> = None;

    // Only agent sessions allocate transcripts and run SessionStart hooks.
    // Inspection/management subcommands (doctor, sessions, config, ...) must
    // never create empty sessions.
    if start_session {
        if cli.continue_session && cli.resume.is_some() {
            return Err(anyhow!("use either --continue or --resume, not both"));
        }
        if cli.fork_session && cli.resume.is_none() && !cli.continue_session {
            return Err(anyhow!("--fork-session requires --resume or --continue"));
        }
        let mut session_id_hint: Option<String> = None;
        if resume_mode {
            let (base_store, base_messages) = if cli.continue_session {
                SessionStore::latest(&cwd)?
                    .ok_or_else(|| anyhow!("No previous session found in this directory."))?
            } else {
                let requested = cli.resume.as_deref().unwrap_or("");
                if requested.trim().is_empty() {
                    SessionStore::latest(&cwd)?
                        .ok_or_else(|| anyhow!("No previous session found in this directory."))?
                } else {
                    SessionStore::open(&cwd, requested.trim())?
                }
            };
            session_id_hint = Some(base_store.id().to_string());
            messages = base_messages;
            if cli.fork_session {
                if persist {
                    let mut store = base_store.fork_from(&cwd, &messages, cli.session_id.clone())?;
                    if let Some(name) = &cli.name {
                        store.set_title(name)?;
                    }
                    session_id_hint = Some(store.id().to_string());
                    session = Some(store);
                }
            } else if persist {
                if cli.session_id.is_some() {
                    return Err(anyhow!(
                        "cannot combine --session-id with --resume without --fork-session"
                    ));
                }
                session = Some(base_store);
            }
        } else if persist {
            session = Some(SessionStore::create(
                &cwd,
                &model,
                cli.session_id.clone(),
                cli.name.clone(),
                None,
            )?);
        }
        let session_id = session
            .as_ref()
            .map(|s| s.id().to_string())
            .or(session_id_hint)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let start_source = if resume_mode { "resume" } else { "startup" };
        let session_start = hooks
            .run(
                "SessionStart",
                &session_id,
                &mode.to_string(),
                &json!({"source": start_source}),
                None,
            )
            .await;
        startup_messages.extend(session_start.system_messages.clone());
        for warning in &session_start.warnings {
            startup_messages.push(format!("Hook warning: {warning}"));
        }
        if session_start.denied() {
            startup_messages.push(format!(
                "SessionStart hook reported: {}",
                session_start.denial_reason()
            ));
        }
        if !session_start.additional_context.is_empty() {
            hook_context = Some(session_start.additional_context.join("\n\n"));
        }
    }
    let system_prompt = build_system_prompt(&PromptContext {
        loaded: &loaded,
        cwd: &cwd,
        model: &model,
        base_system_prompt: cli.system_prompt.as_deref(),
        append_system_prompt: cli.append_system_prompt.as_deref(),
        auto_verify,
        memory_extra: hook_context.as_deref(),
    });
    let agents = loaded.agents.clone();
    let provider = ProviderClient::new(resolved.config.clone())?;
    let runtime = Arc::new(Runtime {
        provider,
        provider_source: resolved.source.clone(),
        server_version: None,
        model: model.clone(),
        small_model,
        fallback_model: cli.fallback_model.clone().or(app.fallback_model.clone()),
        max_tokens,
        context_window: resolved.config.context_window,
        cwd: cwd.clone(),
        config_dir: config_dir(),
        loaded,
        system_prompt,
        permissions: permissions.clone(),
        hooks,
        mcp,
        agents,
        auto_verify,
        verbose: cli.verbose,
        interactive,
        max_turns,
        max_total_tokens: cli.max_total_tokens,
        max_budget_usd: cli.max_budget_usd,
        app_config: app,
        session_start_context: hook_context,
        add_dirs,
        initial_permission_mode: mode,
    });

    Ok(Prepared {
        runtime,
        session,
        messages,
        resolved,
        allowed_patterns,
        disallowed_patterns,
        tools_patterns,
        startup_messages,
        persist,
    })
}

fn print_json(value: &Value) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        println!("{text}");
    }
}

fn print_session_list(cwd: &Path, all: bool, json_out: bool) -> Result<()> {
    let sessions = list_sessions(if all { None } else { Some(cwd) })?;
    if json_out {
        print_json(&serde_json::to_value(&sessions)?);
        return Ok(());
    }
    if sessions.is_empty() {
        println!("No saved sessions found.");
        return Ok(());
    }
    println!("{:<38} {:<26} {:>5}  {}", "ID", "UPDATED", "MSGS", "TITLE");
    for info in sessions {
        let title: String = info.title.chars().take(60).collect();
        println!(
            "{:<38} {:<26} {:>5}  {}",
            info.id, info.updated_at, info.message_count, title
        );
    }
    Ok(())
}

fn run_sessions(action: SessionsAction, cwd: &Path) -> Result<()> {
    match action {
        SessionsAction::List { json, all } => print_session_list(cwd, all, json),
        SessionsAction::Show { id, json } => {
            let (store, messages) = match id {
                Some(id) => SessionStore::open(cwd, &id)?,
                None => SessionStore::latest(cwd)?
                    .ok_or_else(|| anyhow!("No saved session found for this directory."))?,
            };
            if json {
                print_json(&json!({"meta": store.meta, "messages": messages}));
            } else {
                print!("{}", export_markdown(&messages, Some(&store.meta)));
            }
            Ok(())
        }
        SessionsAction::Export { id, output } => {
            let (store, messages) = match id {
                Some(id) => SessionStore::open(cwd, &id)?,
                None => SessionStore::latest(cwd)?
                    .ok_or_else(|| anyhow!("No saved session found for this directory."))?,
            };
            let path = output.unwrap_or_else(|| {
                cwd.join(format!(
                    "meccha-session-{}.md",
                    &store.id().chars().take(8).collect::<String>()
                ))
            });
            std::fs::write(&path, export_markdown(&messages, Some(&store.meta)))?;
            println!("Exported session {} to {}.", store.id(), path.display());
            Ok(())
        }
    }
}

fn run_config(action: ConfigAction, prepared: Option<&Prepared>) -> Result<()> {
    match action {
        ConfigAction::Path => {
            println!("{}", config_file().display());
            Ok(())
        }
        ConfigAction::Show { json } => {
            let app = load_app_config().unwrap_or_default();
            let provider = prepared
                .map(|p| resolved_provider_summary(&p.resolved))
                .unwrap_or(Value::Null);
            if json {
                print_json(&json!({
                    "config_file": config_file().display().to_string(),
                    "config_dir": config_dir().display().to_string(),
                    "provider": provider,
                    "app": app,
                }));
            } else {
                println!("Config file: {}", config_file().display());
                println!("Config dir:  {}", config_dir().display());
                println!(
                    "Provider:    {}",
                    serde_json::to_string_pretty(&provider).unwrap_or_default()
                );
                println!(
                    "Auto-review: {}",
                    app.auto_verify
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "default (on)".to_string())
                );
                println!(
                    "Max turns:   {}",
                    app.max_turns.map(|v| v.to_string()).unwrap_or_else(|| "default (120)".to_string())
                );
            }
            Ok(())
        }
        ConfigAction::SetProvider(args) => set_provider(args),
    }
}

fn set_provider(args: SetProviderArgs) -> Result<()> {
    let mut app = load_app_config().unwrap_or_default();
    let mut provider = app.provider.take().unwrap_or_default();
    if let Some(protocol) = args.protocol {
        provider.protocol = protocol;
    }
    if let Some(base_url) = args.base_url {
        provider.base_url = base_url.trim_end_matches('/').to_string();
    }
    if let Some(model) = args.model {
        provider.model = model;
    }
    if let Some(small) = args.small_model {
        provider.small_model = if small.trim().is_empty() { None } else { Some(small) };
    }
    if let Some(auth) = args.auth {
        let auth = auth.trim().to_ascii_lowercase();
        if !matches!(auth.as_str(), "none" | "bearer" | "x-api-key") {
            return Err(anyhow!("--auth must be none, bearer, or x-api-key"));
        }
        provider.auth = Some(auth.clone());
        if auth == "none" {
            provider.api_key = None;
            provider.api_key_env = None;
        }
    }
    if let Some(env_name) = args.api_key_env {
        if env_name.trim().is_empty() {
            provider.api_key_env = None;
        } else {
            provider.api_key_env = Some(env_name.trim().to_string());
            provider.api_key = None;
        }
    }
    if let Some(key) = args.api_key {
        provider.api_key = if key.trim().is_empty() { None } else { Some(key) };
        provider.api_key_env = None;
    }
    if let Some(max_tokens) = args.max_tokens {
        if max_tokens == 0 {
            return Err(anyhow!("--max-tokens must be greater than 0"));
        }
        provider.max_tokens = max_tokens;
    }
    if let Some(context_window) = args.context_window {
        if context_window == 0 {
            return Err(anyhow!("--context-window must be greater than 0"));
        }
        provider.context_window = context_window;
    }
    if provider.base_url.trim().is_empty() {
        return Err(anyhow!("provider base URL cannot be empty"));
    }
    if provider.model.trim().is_empty() {
        return Err(anyhow!("provider model cannot be empty"));
    }
    if provider.auth.as_deref() == Some("none") {
        provider.api_key = None;
        provider.api_key_env = None;
    }
    app.provider = Some(provider);
    save_app_config(&app)?;
    println!("Saved provider configuration to {}.", config_file().display());
    if let Some(provider) = &app.provider {
        println!("{}", serde_json::to_string_pretty(&provider.public_summary())?);
    }
    Ok(())
}

async fn run_doctor(prepared: &Prepared, full: bool, json_out: bool) -> Result<bool> {
    let runtime = &prepared.runtime;
    let provider = &runtime.provider;
    let mut warnings: Vec<String> = runtime.loaded.warnings.clone();
    let mut model_list_ok = false;
    let mut models: Vec<meccha::provider::ModelInfo> = Vec::new();
    let mut server_version: Option<String> = None;
    let mut model_error: Option<String> = None;
    let started = Instant::now();
    match provider.list_models().await {
        Ok(list) => {
            model_list_ok = true;
            models = list.models;
            server_version = list.server_version;
        }
        Err(err) => model_error = Some(format!("{err:#}")),
    }
    let mut chat_ok: Option<bool> = None;
    let mut tool_call_ok: Option<bool> = None;
    let mut chat_reply: Option<String> = None;
    let mut tool_reply: Option<Value> = None;
    if full && model_list_ok {
        let request = ChatRequest {
            model: runtime.model.clone(),
            system: String::new(),
            messages: vec![Message::user_text("Reply with exactly MECCHA_OK")],
            tools: vec![],
            max_tokens: 48,
            temperature: None,
        };
        match provider.complete(&request).await {
            Ok(response) => {
                let text = response.text();
                chat_ok = Some(text.contains("MECCHA_OK"));
                chat_reply = Some(text.chars().take(300).collect());
            }
            Err(err) => {
                chat_ok = Some(false);
                chat_reply = Some(format!("{err:#}"));
            }
        }
        let tool = ToolDef::new(
            "ping",
            "Ping the test tool with an integer value.",
            json!({
                "type": "object",
                "properties": {"value": {"type": "integer", "description": "Value to echo."}},
                "required": ["value"]
            }),
        );
        let request = ChatRequest {
            model: runtime.model.clone(),
            system: "You are a tool-use smoke test. When asked to call a tool, call it and do not answer with prose.".to_string(),
            messages: vec![Message::user_text(
                "Call the ping tool with value 7. Do not reply with text.",
            )],
            tools: vec![tool],
            max_tokens: 128,
            temperature: None,
        };
        match provider.complete(&request).await {
            Ok(response) => {
                let mut found = false;
                for block in &response.content {
                    if let meccha::provider::Block::ToolUse { name, input, .. } = block {
                        if name == "ping" && input.get("value").and_then(|v| v.as_i64()) == Some(7) {
                            found = true;
                        }
                        tool_reply = Some(json!({"name": name, "input": input}));
                    }
                }
                tool_call_ok = Some(found);
            }
            Err(err) => {
                tool_call_ok = Some(false);
                tool_reply = Some(json!({"error": format!("{err:#}")}));
            }
        }
    }
    for warning in &runtime.mcp.warnings {
        if !warnings.contains(warning) {
            warnings.push(warning.clone());
        }
    }
    let mcp_statuses = runtime.mcp.statuses();
    let mcp_ok = runtime.mcp.warnings.is_empty();
    let ok = model_list_ok
        && (!full || (chat_ok == Some(true) && tool_call_ok == Some(true)))
        && mcp_ok;
    let report = json!({
        "ok": ok,
        "version": VERSION,
        "platform": format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        "cwd": runtime.cwd.display().to_string(),
        "config_dir": config_dir().display().to_string(),
        "provider": resolved_provider_summary(&prepared.resolved),
        "endpoint": provider.endpoint(),
        "model": runtime.model,
        "small_model": runtime.small_model,
        "model_list_ok": model_list_ok,
        "model_error": model_error,
        "models": models,
        "server_version": server_version,
        "chat_ok": chat_ok,
        "chat_reply": chat_reply,
        "tool_call_ok": tool_call_ok,
        "tool_reply": tool_reply,
        "latency_ms": started.elapsed().as_millis() as u64,
        "mcp_ok": mcp_ok,
        "mcp_servers": mcp_statuses,
        "mcp_configured": runtime.loaded.mcp_servers.len(),
        "config_files": runtime.loaded.setting_files,
        "memory_files": runtime.loaded.memory_files,
        "skills": runtime.loaded.skills.len(),
        "commands": runtime.loaded.commands.len(),
        "agents": runtime.loaded.agents.len(),
        "auto_verify": runtime.auto_verify,
        "permission_mode": runtime.permissions.current_mode().to_string(),
        "context_estimate_tokens": estimate_tokens(&runtime.system_prompt, &[]),
        "system_prompt_chars": runtime.system_prompt.len(),
        "warnings": warnings,
    });
    if json_out {
        print_json(&report);
    } else {
        let mark = |good: bool| if good { "✓" } else { "✗" };
        println!("Meccha doctor\n");
        println!("  version: {}", VERSION);
        println!("  platform: {}", report["platform"].as_str().unwrap_or(""));
        println!("  working dir: {}", runtime.cwd.display());
        println!("  config dir: {}", config_dir().display());
        println!("\nProvider ({})", prepared.resolved.source);
        println!("  protocol: {}", runtime.provider.config.protocol);
        println!("  endpoint: {}", provider.endpoint());
        println!(
            "  model: {} (small: {})",
            runtime.model,
            runtime.small_model.as_deref().unwrap_or("same")
        );
        println!(
            "  auth: {}",
            if runtime.provider.config.resolved_api_key().is_some() {
                "configured"
            } else {
                "keyless"
            }
        );
        if let Some(version) = &server_version {
            println!("  server version: {version}");
        }
        println!(
            "  {} model list reachable{}",
            mark(model_list_ok),
            model_error
                .as_ref()
                .map(|e| format!(" — {e}"))
                .unwrap_or_default()
        );
        for model in &models {
            let details = match (model.context_window, model.max_output) {
                (Some(c), Some(m)) => format!(" (context {c}, max output {m})"),
                _ => String::new(),
            };
            println!("      - {}{}", model.id, details);
        }
        if let Some(ok) = chat_ok {
            println!(
                "  {} chat completion{}",
                mark(ok),
                chat_reply
                    .as_ref()
                    .map(|r| format!(" — {}", r.replace('\n', " ").chars().take(120).collect::<String>()))
                    .unwrap_or_default()
            );
        }
        if let Some(ok) = tool_call_ok {
            println!(
                "  {} tool call emitted{}",
                mark(ok),
                tool_reply
                    .as_ref()
                    .map(|r| format!(" — {}", r.to_string().chars().take(160).collect::<String>()))
                    .unwrap_or_default()
            );
        }
        println!("\nContext");
        println!(
            "  {} memory files, {} skills, {} commands, {} agents",
            runtime.loaded.memory_files.len(),
            runtime.loaded.skills.len(),
            runtime.loaded.commands.len(),
            runtime.loaded.agents.len()
        );
        println!(
            "  permission mode: {}, auto-review: {}",
            runtime.permissions.current_mode(),
            if runtime.auto_verify { "on" } else { "off" }
        );
        if !mcp_statuses.is_empty() || runtime.loaded.mcp_servers.len() > 0 {
            println!("\nMCP");
            if mcp_statuses.is_empty() {
                println!("  ✗ no configured MCP servers connected");
            }
            for status in &mcp_statuses {
                println!(
                    "  ✓ {} — {} tools{}",
                    status.name,
                    status.tools,
                    status.error.as_ref().map(|e| format!(" — {e}")).unwrap_or_default()
                );
            }
        }
        if !warnings.is_empty() {
            println!("\nWarnings");
            for warning in &warnings {
                println!("  ! {warning}");
            }
        }
        println!("\n{} provider ready", mark(ok));
        if !full {
            println!("Run with --full to test chat and tool calls.");
        }
    }
    Ok(ok)
}

async fn run_mcp_list(prepared: &Prepared, json_out: bool) -> Result<()> {
    let statuses = prepared.runtime.mcp.statuses();
    let tools: Vec<Value> = prepared
        .runtime
        .mcp
        .tool_defs()
        .into_iter()
        .map(|tool| json!({"name": tool.name, "description": tool.description}))
        .collect();
    if json_out {
        print_json(&json!({"servers": statuses, "tools": tools, "warnings": prepared.runtime.mcp.warnings}));
    } else {
        if statuses.is_empty() {
            println!("No MCP servers connected.");
        }
        for status in statuses {
            println!(
                "{} [{}] — {} tools{}",
                status.name,
                status.status,
                status.tools,
                status.error.map(|e| format!(" — {e}")).unwrap_or_default()
            );
        }
        if !tools.is_empty() {
            println!("\nTools:");
            for tool in tools {
                println!("  {} — {}", tool["name"].as_str().unwrap_or(""), tool["description"].as_str().unwrap_or(""));
            }
        }
        for warning in &prepared.runtime.mcp.warnings {
            eprintln!("warning: {warning}");
        }
    }
    Ok(())
}

fn run_init(cwd: &Path) -> Result<()> {
    let path = cwd.join("MECCHA.md");
    if path.exists() {
        println!("{} already exists; leaving it unchanged.", path.display());
        return Ok(());
    }
    let content = "# Project guide for Meccha\n\n## Overview\nDescribe what this project does and who uses it.\n\n## Architecture\n- Key directories:\n- Important modules:\n\n## Commands\n- Build:\n- Test:\n- Lint / format:\n\n## Conventions\n- Style and naming rules:\n- Generated files that must not be edited:\n\n## Gotchas\n- Environment or setup constraints:\n";
    std::fs::write(&path, content)?;
    println!("Created {}. Fill it in, or run `/init` inside Meccha for an AI-written guide.", path.display());
    Ok(())
}

async fn run_evolve(prepared: &Prepared, args: EvolveArgs) -> Result<()> {
    let cwd = &prepared.runtime.cwd;
    if let Some(lesson) = args.lesson {
        let entry = record_lesson(cwd, &lesson)?;
        println!(
            "Recorded lesson at {}: {}",
            entry.created_at,
            entry.lesson
        );
        println!("It will load into project memory in future sessions.");
        return Ok(());
    }
    let (store, messages) = match &args.from_session {
        Some(id) if !id.eq_ignore_ascii_case("latest") => SessionStore::open(cwd, id.trim())?,
        _ => SessionStore::latest(cwd)?
            .ok_or_else(|| anyhow!("No saved session found for this directory."))?,
    };
    println!("Learning from session {} ({} messages)…", store.id(), messages.len());
    let (name, markdown) = propose_skill(&prepared.runtime, &messages, args.name.as_deref()).await?;
    if args.apply {
        let path = save_skill(cwd, &name, &markdown)?;
        println!("Saved skill '{}' to {}.", name, path.display());
    } else {
        println!("--- proposed skill: {name} ---\n{markdown}\n--- end skill ---");
        println!("Preview only. Re-run with --apply to save it under .meccha/skills/{name}/SKILL.md.");
    }
    Ok(())
}

fn is_meccha_source(dir: &Path) -> bool {
    match std::fs::read_to_string(dir.join("Cargo.toml")) {
        Ok(text) => text
            .lines()
            .any(|line| line.trim().replace(' ', "") == "name=\"meccha\""),
        Err(_) => false,
    }
}

fn find_update_source(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Some(dir) = std::env::var_os("MECCHA_SOURCE") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }
    let built_from = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if is_meccha_source(&built_from) {
        return Ok(built_from);
    }
    if let Ok(cwd) = std::env::current_dir() {
        if is_meccha_source(&cwd) {
            return Ok(cwd);
        }
    }
    Err(anyhow!(
        "cannot find the Meccha source tree. Re-run with --source <DIR> or set MECCHA_SOURCE."
    ))
}

fn run_update(source: Option<PathBuf>) -> Result<i32> {
    let src = find_update_source(source)?;
    let manifest = src.join("Cargo.toml");
    if !is_meccha_source(&src) {
        return Err(anyhow!(
            "{} is not a Meccha source tree (missing or wrong Cargo.toml)",
            src.display()
        ));
    }
    println!("Updating Meccha from {}", src.display());
    let status = std::process::Command::new("cargo")
        .arg("build")
        .arg("--release")
        .arg("--manifest-path")
        .arg(&manifest)
        .status()
        .context("running cargo (is the Rust toolchain installed?)")?;
    if !status.success() {
        return Err(anyhow!("cargo build --release failed ({status})"));
    }
    let built_name = if cfg!(windows) { "meccha.exe" } else { "meccha" };
    let built = src.join("target").join("release").join(built_name);
    if !built.is_file() {
        return Err(anyhow!(
            "build finished but {} was not found",
            built.display()
        ));
    }
    let installed = std::env::current_exe().context("locating the running Meccha binary")?;
    if installed == built {
        println!("Meccha is already running from the build output: {}", built.display());
        return Ok(0);
    }
    let installed_dir = installed
        .parent()
        .ok_or_else(|| anyhow!("cannot find the install directory for {}", installed.display()))?;
    // Stage the new binary next to the installed one, then rename it over.
    // On Unix the running process keeps the old inode, so replacing is safe.
    let staged = installed_dir.join(format!(".meccha-update-{}", std::process::id()));
    std::fs::copy(&built, &staged)
        .with_context(|| format!("copying {} to {}", built.display(), staged.display()))?;
    if let Err(err) = std::fs::rename(&staged, &installed) {
        let _ = std::fs::remove_file(&staged);
        return Err(anyhow!(
            "could not replace {}: {err}. Close other Meccha instances and retry, or run `cargo install --path {} --force`.",
            installed.display(),
            src.display()
        ));
    }
    println!("Updated {}", installed.display());
    if let Ok(out) = std::process::Command::new(&installed).arg("version").output() {
        if out.status.success() {
            let version = String::from_utf8_lossy(&out.stdout);
            let version = version.trim();
            if !version.is_empty() {
                println!("{version}");
            }
        }
    }
    Ok(0)
}

fn apply_main_agent_option(agent: &mut Agent, cli: &Cli) -> Result<()> {
    if let Some(name) = &cli.agent {
        let def = agent
            .runtime
            .agents
            .get(name)
            .cloned()
            .ok_or_else(|| {
                let names: Vec<String> = agent.runtime.agents.keys().cloned().collect();
                anyhow!(
                    "unknown --agent '{}'. Available agents: {}",
                    name,
                    names.join(", ")
                )
            })?;
        if let Some(tools) = def.tools {
            agent.allowed_tools = Some(tools);
        }
        agent.disallowed_tools.extend(def.disallowed_tools.clone());
        if !def.prompt.trim().is_empty() {
            agent.system_prompt = format!("{}\n\n{}", def.prompt.trim(), agent.system_prompt);
        }
        if cli.permission_mode.is_none() && !cli.dangerously_skip_permissions {
            if let Some(mode) = def.permission_mode {
                agent.permissions.set_mode(mode);
            }
        }
    }
    Ok(())
}

async fn run_session_end(agent: &Agent, reason: &str, verbose: bool) {
    let outcome = agent
        .runtime
        .hooks
        .run(
            "SessionEnd",
            &agent.session_id,
            &agent.permissions.current_mode().to_string(),
            &json!({"reason": reason}),
            None,
        )
        .await;
    for message in &outcome.system_messages {
        eprintln!("{message}");
    }
    if verbose {
        for warning in &outcome.warnings {
            eprintln!("Hook warning: {warning}");
        }
    }
}

async fn run_headless_turn(agent: &mut Agent, prompt: &str, opts: RenderOptions) -> TurnResult {
    let (tx, rx) = unbounded_channel();
    let renderer = tokio::spawn(render_events(rx, opts));
    let maybe_tx = Some(tx);
    let result = agent.run_turn(prompt, &maybe_tx).await;
    drop(maybe_tx);
    let _ = renderer.await;
    result
}

fn extract_stream_prompt(value: &Value) -> Option<String> {
    if let Some(prompt) = value.get("prompt").and_then(|v| v.as_str()) {
        return Some(prompt.to_string());
    }
    let message = value.get("message").unwrap_or(value);
    let content = message.get("content")?;
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                match block {
                    Value::String(text) => parts.push(text.clone()),
                    Value::Object(_) => {
                        if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                            parts.push(text.to_string());
                        }
                    }
                    _ => {}
                }
            }
            let joined = parts.join("\n").trim().to_string();
            if joined.is_empty() {
                None
            } else {
                Some(joined)
            }
        }
        _ => None,
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let code = match run(cli).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("meccha: {err:#}");
            1
        }
    };
    std::process::exit(code);
}

async fn run(mut cli: Cli) -> Result<i32> {
    let command = cli.command.take();
    if let Some(CliCommand::Update { source }) = &command {
        return run_update(source.clone());
    }
    let start_session = command.is_none();
    let prepared = prepare(&cli, start_session).await?;
    let cwd = prepared.runtime.cwd.clone();

    if let Some(command) = command {
        return match command {
            CliCommand::Version => {
                println!("meccha {VERSION} ({}/{})", std::env::consts::OS, std::env::consts::ARCH);
                Ok(0)
            }
            CliCommand::Sessions { action } => {
                run_sessions(action, &cwd)?;
                Ok(0)
            }
            CliCommand::Config { action } => {
                let show_prepared = matches!(action, ConfigAction::Show { .. });
                run_config(action, if show_prepared { Some(&prepared) } else { None })?;
                Ok(0)
            }
            CliCommand::Doctor { json, full } => {
                let ok = run_doctor(&prepared, full, json).await?;
                Ok(if ok { 0 } else { 1 })
            }
            CliCommand::Mcp { action } => {
                match action {
                    McpAction::List { json } => run_mcp_list(&prepared, json).await?,
                }
                Ok(0)
            }
            CliCommand::Skills { json } => {
                let skills: Vec<Value> = prepared
                    .runtime
                    .loaded
                    .skills
                    .values()
                    .map(|s| {
                        json!({
                            "name": s.name,
                            "description": s.description,
                            "path": s.path.display().to_string(),
                            "base_dir": s.base_dir.display().to_string(),
                            "allowed_tools": s.allowed_tools,
                        })
                    })
                    .collect();
                if json {
                    print_json(&serde_json::to_value(&skills)?);
                } else if skills.is_empty() {
                    println!("No skills found. Add .meccha/skills/<name>/SKILL.md, or run `meccha evolve --apply` after a session.");
                } else {
                    for skill in &skills {
                        println!(
                            "{} — {}\n  {}",
                            skill["name"].as_str().unwrap_or(""),
                            skill["description"].as_str().unwrap_or(""),
                            skill["path"].as_str().unwrap_or("")
                        );
                    }
                }
                Ok(0)
            }
            CliCommand::Agents { json } => {
                let agents: Vec<Value> = prepared
                    .runtime
                    .loaded
                    .agents
                    .values()
                    .map(|a| {
                        json!({
                            "name": a.name,
                            "description": a.description,
                            "builtin": a.builtin,
                            "tools": a.tools,
                            "model": a.model,
                        })
                    })
                    .collect();
                if json {
                    print_json(&serde_json::to_value(&agents)?);
                } else {
                    for agent in &agents {
                        println!(
                            "{} [{}] — {}",
                            agent["name"].as_str().unwrap_or(""),
                            if agent["builtin"].as_bool().unwrap_or(false) { "built-in" } else { "custom" },
                            agent["description"].as_str().unwrap_or("")
                        );
                    }
                }
                Ok(0)
            }
            CliCommand::Init => {
                run_init(&cwd)?;
                Ok(0)
            }
            CliCommand::Evolve(args) => {
                run_evolve(&prepared, args).await?;
                Ok(0)
            }
            CliCommand::Update { .. } => Ok(0),
        };
    }

    let interactive = prepared.runtime.interactive;
    let prompter: Arc<dyn Prompter> = if interactive {
        Arc::new(InteractivePrompter::new(term_color_enabled(cli.no_color)))
    } else {
        Arc::new(DenyPrompter)
    };
    let Prepared {
        runtime,
        session,
        messages,
        resolved: _resolved,
        allowed_patterns: _allowed_patterns,
        disallowed_patterns,
        tools_patterns,
        startup_messages,
        persist,
    } = prepared;

    let mut agent = create_main_agent(
        runtime.clone(),
        session,
        messages,
        prompter,
        None,
        tools_patterns,
        disallowed_patterns,
        persist,
    )?;
    apply_main_agent_option(&mut agent, &cli)?;
    if let Some(raw) = &cli.json_schema {
        let text = if raw.trim_start().starts_with('{') {
            raw.clone()
        } else {
            std::fs::read_to_string(raw.trim())
                .with_context(|| format!("reading JSON schema file '{}'", raw.trim()))?
        };
        let schema: Value = serde_json::from_str(&text)
            .with_context(|| "parsing --json-schema (expected JSON object or path to JSON)")?;
        if !schema.is_object() {
            return Err(anyhow!("--json-schema must be a JSON Schema object"));
        }
        agent.output_schema = Some(schema);
    }

    if interactive {
        for message in &startup_messages {
            println!("· {message}");
        }
        for warning in &runtime.loaded.warnings {
            if warning.starts_with("MCP") || warning.starts_with("ignored") {
                println!("warning: {warning}");
            }
        }
        let color = term_color_enabled(cli.no_color);
        run_repl(agent, cli.verbose, color).await?;
        return Ok(0);
    }

    let render_opts = RenderOptions {
        format: cli.output_format,
        include_partial: cli.include_partial,
        verbose: cli.verbose,
        interactive: false,
        color: false,
        cwd: runtime.cwd.clone(),
    };
    if cli.verbose && cli.output_format == OutputFormat::Text {
        for message in &startup_messages {
            eprintln!("· {message}");
        }
    }

    if cli.input_format == InputFormat::StreamJson {
        if !cli.prompt.is_empty() {
            return Err(anyhow!(
                "pass either a prompt argument or --input-format stream-json, not both"
            ));
        }
        let stdin = tokio::io::stdin();
        let mut lines = BufReader::new(stdin).lines();
        let mut exit_code = 0;
        while let Some(line) = lines.next_line().await? {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let prompt = match serde_json::from_str::<Value>(line) {
                Ok(value) => {
                    let kind = value.get("type").and_then(|v| v.as_str()).unwrap_or("user");
                    if !matches!(kind, "user" | "prompt") {
                        eprintln!("meccha: ignoring stream input type '{kind}'");
                        continue;
                    }
                    match extract_stream_prompt(&value) {
                        Some(prompt) => prompt,
                        None => {
                            eprintln!("meccha: stream input message had no text content");
                            continue;
                        }
                    }
                }
                Err(_) => line.to_string(),
            };
            let result = run_headless_turn(&mut agent, &prompt, render_opts.clone()).await;
            if result.is_error {
                exit_code = 1;
                break;
            }
        }
        run_session_end(&agent, if exit_code == 0 { "exit" } else { "error" }, cli.verbose).await;
        return Ok(exit_code);
    }

    let prompt = if !cli.prompt.is_empty() {
        cli.prompt.join(" ")
    } else if std::io::stdin().is_terminal() {
        return Err(anyhow!(
            "no prompt provided. Pass a prompt, pipe text on stdin, or omit -p for interactive mode."
        ));
    } else {
        let mut buffer = String::new();
        std::io::stdin().read_to_string(&mut buffer)?;
        buffer.trim().to_string()
    };
    if prompt.trim().is_empty() {
        return Err(anyhow!("prompt is empty"));
    }
    let result = run_headless_turn(&mut agent, &prompt, render_opts).await;
    let is_error = result.is_error;
    run_session_end(&agent, if is_error { "error" } else { "exit" }, cli.verbose).await;
    Ok(if is_error { 1 } else { 0 })
}

// Keep imported event type in the public binary surface for tests/tools that
// build the crate with warnings denied.
#[allow(dead_code)]
fn _event_type(_: AgentEvent, _: AppState, _: BTreeMap<String, Value>, _: AtomicU64) {}
