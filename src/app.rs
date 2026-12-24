//! The program: what `main` runs. It lives in the library so its async code
//! is compiled once here, not again in the binary after every edit.

use anyhow::{anyhow, Context as _, Result};

use crate::agent::{create_main_agent, estimate_tokens, Agent, AgentEvent, TurnResult};
use crate::cli_out;
use crate::cli::{
    Cli, CliCommand, ConfigAction, DaemonAction, EvolveArgs, McpAction, SessionsAction, SetProviderArgs,
};
use crate::config::{
    config_dir, config_file, load_app_config, resolve_provider, resolve_user_path, save_app_config,
    AppConfigFile, PermissionMode, ProviderOverrides, ResolvedProvider, VERSION,
};
use crate::context::{
    build_system_prompt, load_context, LoadOptions, PromptContext, SettingSources,
};
use crate::evolve::{propose_skill, record_lesson};
use crate::hooks::HookEngine;
use crate::interactive::{run_repl, term_color_enabled, InteractivePrompter};
use crate::mcp::McpManager;
use crate::permissions::PermissionEngine;
use crate::provider::{ChatRequest, Message, ProviderClient, ToolDef};
use crate::render::{render_events, InputFormat, OutputFormat, RenderOptions};
use crate::runtime::{resolved_provider_summary, Runtime};
use crate::sessions::{export_markdown, list_sessions, SessionStore};
use crate::ui::{DenyPrompter, Prompter};
use crate::theme;
use crate::tools::AppState;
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

async fn prepare(cli: &Cli, start_session: bool, probe_model: bool) -> Result<Prepared> {
    let process_cwd = std::env::current_dir().context("getting current directory")?;
    let cwd = resolve_cwd(cli)?;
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

    let mut resolved = resolve_provider(&provider_overrides(cli))?;
    if let Some(effort) = &cli.effort {
        let Some(level) = crate::models::Effort::parse(effort) else {
            return Err(anyhow!("--effort takes off, low, medium, high or max, not '{effort}'"));
        };
        // As a profile patch: it outranks MECCHA_EFFORT and the config file.
        let mut patch = resolved.config.profile.take().filter(|p| p.is_object()).unwrap_or_else(|| json!({}));
        patch["effort"]["default"] = json!(level.as_str());
        resolved.config.profile = Some(patch);
    }
    crate::render::set_key_env(resolved.config.key_env_name());
    let app: AppConfigFile = load_app_config().unwrap_or_default();

    let interactive = runs_interactive(cli);
    // The security layer: the user's own settings, the secret registry,
    // the canary and the audit log (see `security`).
    crate::security::init(&crate::config::config_dir());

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
    let trust = decide_trust(cli, &cwd, interactive && start_session);
    let mut loaded = load_context(&LoadOptions {
        cwd: cwd.clone(),
        add_dirs: add_dirs.clone(),
        sources,
        settings_override: cli.settings.clone(),
        agents_json: cli.agents.clone(),
        plugin_dirs,
        mcp_configs: cli.mcp_configs.clone(),
        bare: cli.bare,
        trust,
    });
    if !loaded.restricted.is_empty() {
        // The remedy names the command that works where the user is: the
        // slash command in a session, `meccha trust` (this folder) outside.
        let remedy = if interactive { "/security trust".to_string() } else { "meccha trust".to_string() };
        loaded.warnings.push(format!("Restricted folder: its {} are ignored until you trust it · {remedy}", join_list(&loaded.restricted)));
    }
    loaded.warnings.extend(app.problems());
    // Which subagent types only read, from their resolved definitions.
    crate::permissions::set_read_only_agents(&cwd, &loaded.agents.values().cloned().collect::<Vec<_>>());
    let model = cli
        .model
        .clone()
        .or_else(|| loaded.settings.model.clone())
        .unwrap_or_else(|| resolved.config.model.clone());
    let provider = ProviderClient::new(resolved.config.clone())?;
    // The passive model probe (model list, server props; cached a few
    // minutes) runs while MCP servers connect.
    let (mcp, _) = tokio::join!(McpManager::connect_all(&loaded.mcp_servers, &cwd), async {
        if probe_model {
            crate::models::session::probe(&provider, &model).await;
        }
    });
    let mcp = Arc::new(mcp);
    loaded.warnings.extend(mcp.warnings.clone());
    let small_model = cli
        .small_model
        .clone()
        .or_else(|| resolved.config.small_model.clone());
    let explicit_max_tokens = cli.max_tokens.or(Some(resolved.config.max_tokens)).filter(|m| *m > 0);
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
    let parallel_limit = match &cli.max_parallel_agents {
        Some(raw) => crate::swarm::Limit::parse(raw)
            .ok_or_else(|| anyhow!("--max-parallel-agents takes a number (1 or more) or 'auto', not '{raw}'"))?,
        None => app
            .max_parallel_agents
            .as_ref()
            .and_then(crate::swarm::Limit::from_value)
            .unwrap_or(crate::swarm::Limit::Auto),
    };
    crate::swarm::set_limit(parallel_limit);
    // No step limit by default: agents work until the task is done, however
    // long that takes. `--max-turns` / `max_turns` is an opt-in cap.
    let max_turns = cli
        .max_turns
        .or(app.max_turns)
        .map(|n| n.max(1))
        .unwrap_or(usize::MAX);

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
    let sandbox = crate::tools::sandbox::configure(&permissions, &loaded.settings.sandbox, &cwd, &add_dirs);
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
    if matches!(sandbox, crate::tools::sandbox::Resolved::Unavailable(_)) {
        startup_messages.push(crate::tools::sandbox::status_line(&sandbox));
    }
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
                    .ok_or_else(|| anyhow!("no previous session in this directory"))?
            } else {
                let requested = cli.resume.as_deref().unwrap_or("");
                if requested.trim().is_empty() {
                    SessionStore::latest(&cwd)?
                        .ok_or_else(|| anyhow!("no previous session in this directory"))?
                } else {
                    open_session(&cwd, requested.trim())?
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
        crate::permissions::init_scratch_dir(&session_id);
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
    let mut tool_defs = crate::tools::builtin_tool_defs();
    tool_defs.extend(mcp.tool_defs());
    let start = crate::models::session::plan(&provider, &model, explicit_max_tokens, &system_prompt, &tool_defs, &loaded.settings.tools);
    let system_prompt = start.system_prompt;
    let runtime = Arc::new(Runtime {
        provider,
        provider_source: resolved.source.clone(),
        server_version: start.server_version,
        model: model.clone(),
        small_model,
        fallback_model: cli.fallback_model.clone().or(app.fallback_model.clone()),
        max_tokens: start.max_tokens,
        context_window: start.plan.window,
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
        unattended: !interactive,
        max_turns,
        max_total_tokens: cli.max_total_tokens,
        max_budget_usd: cli.max_budget_usd,
        app_config: app,
        session_start_context: hook_context,
        add_dirs,
        initial_permission_mode: mode,
        plan: start.plan,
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

/// The REPL runs when both ends are a terminal and nothing asked for a
/// one-shot run: `meccha` and `meccha "first prompt"` open a session (the
/// prompt becomes its first turn); `-p`, piped stdin, redirected stdout, or
/// stream-json input answer once and exit.
/// Whether this folder's own control files take effect (U1): the user's
/// `--trust-project`, their answer in the trust dialog, or the trust store.
fn decide_trust(cli: &Cli, cwd: &Path, can_ask: bool) -> Option<bool> {
    use crate::security::trust;
    if cli.bare {
        return Some(true);
    }
    let config = crate::config::config_dir();
    if cli.trust_project {
        let _ = trust::trust(&config, cwd);
        return Some(true);
    }
    let state = trust::state(&config, cwd);
    if !state.restricted() || !can_ask {
        return None;
    }
    let color = cli_out::stdout_color(cli.no_color);
    match trust::ask(cwd, &state, color) {
        Some(true) => {
            if let Err(err) = trust::trust(&config, cwd) {
                eprintln!("could not record trust: {err}");
            }
            Some(true)
        }
        Some(false) => Some(false),
        None => None,
    }
}

/// `meccha trust [DIR] [--revoke] [--list]`.
fn run_trust(cli: &Cli, dir: Option<PathBuf>, revoke: bool, list: bool, color: bool) -> Result<i32> {
    use crate::security::trust;
    let config = crate::config::config_dir();
    if list {
        let store = trust::load(&config);
        if store.folders.is_empty() {
            println!("{}", cli_out::muted("  No trusted folders", color));
        }
        if !store.folders.is_empty() {
            let rows: Vec<Vec<String>> = store
                .folders
                .iter()
                .map(|(folder, entry)| {
                    let when = chrono::DateTime::parse_from_rfc3339(&entry.trusted_at)
                        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                        .unwrap_or_default();
                    vec![when, theme::short_path(Path::new(folder))]
                })
                .collect();
            print!("{}", cli_out::table(&["TRUSTED", "FOLDER"], &rows, &[false, false], color));
        }
        return Ok(0);
    }
    let dir = match dir {
        Some(dir) => resolve_user_path(&dir.to_string_lossy(), &std::env::current_dir()?),
        None => resolve_cwd(cli)?,
    };
    if !dir.is_dir() {
        return Err(anyhow!("{} is not a folder", dir.display()));
    }
    // Whether a folder's own settings, hooks and servers run is the user's
    // decision, not that of an agent working in it.
    crate::security::daemon_guard::refuse_from_agent("trust a folder").map_err(|e| anyhow!(e))?;
    if revoke {
        let removed = trust::revoke(&config, &dir)?;
        let line = if removed { format!("Stopped trusting {}", dir.display()) } else { format!("{} was not trusted", dir.display()) };
        print!("{}", cli_out::check_row(cli_out::Check::Ok, &line, None, "", color));
        return Ok(0);
    }
    trust::trust(&config, &dir)?;
    crate::security::audit::record("trusted", "trust", &dir.display().to_string(), "");
    let files = trust::ignored_summary(&dir);
    print!("{}", cli_out::check_row(cli_out::Check::Ok, &format!("Trusted {}", dir.display()), None, &format!("{} file{} of its own", files.len(), if files.len() == 1 { "" } else { "s" }), color));
    print!("{}", cli_out::follow_up("Its settings, hooks, MCP servers and agents load from now on · a change to them asks again", 4, color));
    Ok(0)
}

/// `meccha audit [--verify] [-n N] [--json]`.
fn run_audit(verify: bool, lines: usize, json_out: bool, color: bool) -> Result<i32> {
    use crate::security::audit;
    let dir = crate::config::config_dir().join("audit");
    if verify {
        return match audit::verify(&dir) {
            Ok(count) => {
                print!("{}", cli_out::check_row(cli_out::Check::Ok, "Audit log intact", None, &format!("{count} events"), color));
                Ok(0)
            }
            Err(problem) => {
                print!("{}", cli_out::check_row(cli_out::Check::Fail, "Audit log was changed", None, &problem, color));
                Ok(1)
            }
        };
    }
    let records = audit::recent(&dir, lines);
    if json_out {
        print_json(&Value::Array(records));
        return Ok(0);
    }
    if records.is_empty() {
        println!("{}", cli_out::muted("  No security events yet", color));
    }
    for record in records {
        let (when, what) = audit::line(&record);
        // One line each on a terminal, whole when piped.
        let what = cli_out::layout_width().map_or(what.clone(), |w| theme::truncate_visible(&what, w.saturating_sub(18)));
        println!("  {}  {what}", cli_out::muted(&when, color));
    }
    Ok(0)
}

fn runs_interactive(cli: &Cli) -> bool {
    !cli.print
        && cli.input_format == InputFormat::Text
        && std::io::stdin().is_terminal()
        && (cli.prompt.is_empty() || std::io::stdout().is_terminal())
}

fn print_json(value: &Value) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        println!("{text}");
    }
}

/// Resolve the agent working directory from `--cwd` without the heavier
/// runtime preparation (no provider, MCP, or hooks).
fn resolve_cwd(cli: &Cli) -> Result<PathBuf> {
    let process_cwd = std::env::current_dir().context("getting current directory")?;
    let raw = match &cli.cwd {
        Some(path) if path.is_absolute() => path.clone(),
        Some(path) => process_cwd.join(path),
        None => process_cwd,
    };
    let cwd = std::fs::canonicalize(&raw).unwrap_or(raw);
    if !cwd.is_dir() {
        return Err(anyhow!("working directory does not exist: {}", cwd.display()));
    }
    Ok(cwd)
}

/// Open a session by full id or by a unique id prefix (as shown by
/// `meccha sessions list`).
fn open_session(cwd: &Path, id: &str) -> Result<(SessionStore, Vec<Message>)> {
    let id = id.trim();
    match SessionStore::open(cwd, id) {
        Ok(found) => Ok(found),
        Err(err) => {
            let local = list_sessions(Some(cwd)).unwrap_or_default();
            let mut matches: Vec<String> = local
                .iter()
                .filter(|s| s.id.starts_with(id))
                .map(|s| s.id.clone())
                .collect();
            if matches.is_empty() {
                matches = list_sessions(None)
                    .unwrap_or_default()
                    .iter()
                    .filter(|s| s.id.starts_with(id))
                    .map(|s| s.id.clone())
                    .collect();
            }
            matches.dedup();
            match matches.len() {
                1 if id.len() >= 4 => SessionStore::open(cwd, &matches[0]),
                0 | 1 => Err(err),
                n => Err(anyhow!("session id '{id}' is ambiguous ({n} sessions match); use more characters")),
            }
        }
    }
}

fn short_id(id: &str) -> String {
    // UUIDs are unique in their first 8 characters for any realistic history;
    // shorter custom ids are shown whole.
    if id.len() > 12 && id.chars().nth(8) == Some('-') {
        id.chars().take(8).collect()
    } else {
        id.to_string()
    }
}

fn print_session_list(cwd: &Path, all: bool, json_out: bool, color: bool) -> Result<()> {
    let sessions = list_sessions(if all { None } else { Some(cwd) })?;
    if json_out {
        print_json(&serde_json::to_value(&sessions)?);
        return Ok(());
    }
    if sessions.is_empty() {
        if all {
            println!("  No saved sessions");
        } else {
            println!("  No saved sessions in this directory");
            print!("{}", cli_out::follow_up("Use --all to list every directory", 2, color));
        }
        return Ok(());
    }
    let now = chrono::Utc::now();
    let dir_w = if all { 28 } else { 0 };
    let title_room = cli_out::layout_width()
        .map(|term| term.saturating_sub(2 + 10 + 2 + 9 + 2 + 5 + 2 + if all { dir_w + 2 } else { 0 }).max(16))
        .unwrap_or(usize::MAX);
    let mut rows = Vec::new();
    for info in &sessions {
        let title = if info.title.trim().is_empty() { "(untitled)".to_string() } else { info.title.split_whitespace().collect::<Vec<_>>().join(" ") };
        let mut row = vec![
            short_id(&info.id),
            cli_out::muted(&cli_out::relative_time(&info.updated_at, now), color),
            info.message_count.to_string(),
        ];
        if all {
            let dir = theme::short_path(Path::new(&info.cwd));
            row.push(cli_out::muted(&theme::fit_path(&dir, dir_w), color));
        }
        row.push(theme::truncate_visible(&title, title_room));
        rows.push(row);
    }
    let (headers, right): (Vec<&str>, Vec<bool>) = if all {
        (vec!["ID", "UPDATED", "MSGS", "DIRECTORY", "TITLE"], vec![false, false, true, false, false])
    } else {
        (vec!["ID", "UPDATED", "MSGS", "TITLE"], vec![false, false, true, false])
    };
    print!("{}", cli_out::table(&headers, &rows, &right, color));
    print!(
        "{}",
        cli_out::follow_up(&format!("Resume with `meccha -r <id>` · {} session{}", sessions.len(), if sessions.len() == 1 { "" } else { "s" }), 2, color)
    );
    Ok(())
}

fn latest_or(cwd: &Path, id: Option<String>) -> Result<(SessionStore, Vec<Message>)> {
    match id {
        Some(id) => open_session(cwd, &id),
        None => SessionStore::latest(cwd)?
            .ok_or_else(|| anyhow!("no saved session in this directory")),
    }
}

fn run_sessions(action: SessionsAction, cwd: &Path, color: bool) -> Result<()> {
    match action {
        SessionsAction::List { json, all } => print_session_list(cwd, all, json, color),
        SessionsAction::Show { id, json } => {
            let (store, messages) = latest_or(cwd, id)?;
            if json {
                print_json(&json!({"meta": store.meta, "messages": messages}));
            } else {
                print!("{}", export_markdown(&messages, Some(&store.meta)));
            }
            Ok(())
        }
        SessionsAction::Export { id, output } => {
            let (store, messages) = latest_or(cwd, id)?;
            let path = output.unwrap_or_else(|| crate::sessions::default_export_path(&store.meta));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
            }
            std::fs::write(&path, export_markdown(&messages, Some(&store.meta)))
                .with_context(|| format!("writing {}", path.display()))?;
            print!(
                "{}",
                theme::status_ok(
                    &format!("Exported session {} to {}", short_id(store.id()), theme::display_path(&path.display().to_string(), cwd)),
                    color
                )
            );
            Ok(())
        }
    }
}

fn provider_rows(summary: &Value) -> Vec<(&'static str, String)> {
    let s = |k: &str| summary.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let n = |k: &str| match summary.get(k) {
        Some(Value::Number(v)) => v.as_u64().map(|v| theme::format_number(v as usize)).unwrap_or_else(|| v.to_string()),
        Some(Value::String(v)) if !v.is_empty() => v.clone(),
        _ => "—".to_string(),
    };
    let auth = match s("auth").as_str() {
        "configured" => "API key set".to_string(),
        _ => "none".to_string(),
    };
    vec![
        ("protocol", s("protocol")),
        ("base url", s("base_url")),
        ("model", crate::setup::shown_model(&s("model")).unwrap_or("not set").to_string()),
        ("small model", summary.get("small_model").and_then(|v| v.as_str()).unwrap_or("same as model").to_string()),
        ("auth", auth),
        ("max tokens", n("max_tokens")),
        ("context", n("context_window")),
        ("pricing", if summary.get("pricing").map(|p| p.is_null()).unwrap_or(true) { "not set".to_string() } else { "set".to_string() }),
    ]
}

fn source_label(source: &str) -> &str {
    match source {
        "config" => "from config file",
        "env" => "from environment",
        "cli" => "from command line",
        "built-in" => "built-in default",
        other => other,
    }
}

fn run_config(action: ConfigAction, cli: &Cli, color: bool) -> Result<()> {
    match action {
        ConfigAction::Path => {
            println!("{}", config_file().display());
            Ok(())
        }
        ConfigAction::Show { json } => {
            let parsed = load_app_config();
            let app = parsed.as_ref().cloned().unwrap_or_default();
            let resolved = resolve_provider(&provider_overrides(cli))?;
            let provider = resolved_provider_summary(&resolved);
            if json {
                print_json(&json!({
                    "config_file": config_file().display().to_string(),
                    "config_dir": config_dir().display().to_string(),
                    "provider": provider,
                    "app": app,
                }));
                return Ok(());
            }
            if let Err(err) = &parsed {
                print!("{}", theme::status_warn(&format!("{err:#}"), color));
                println!();
            }
            println!(
                "  {}  {}",
                theme::paint_bold(theme::TEXT, "Provider", color),
                cli_out::muted(source_label(&resolved.source), color)
            );
            // The same words as `doctor`: "no API key" is not "none".
            let mut rows = provider_rows(&provider);
            if let Some(row) = rows.iter_mut().find(|(key, _)| *key == "auth") {
                row.1 = crate::setup::auth_status(&resolved.config, &resolved.source).1;
            }
            print!("{}", theme::kv_rows(&rows, color));
            if let Some(problem) = crate::setup::provider_problem(&resolved.config, &resolved.source) {
                print!("{}", theme::status_warn(&format!("{} · {}", problem.summary(), problem.next_step()), color));
            }
            println!();
            print!("{}", cli_out::title("Defaults", color));
            let default = |v: Option<String>, d: &str| {
                v.unwrap_or_else(|| {
                    if d == "default" {
                        d.to_string()
                    } else {
                        format!("{d} {}", cli_out::muted("(default)", color))
                    }
                })
            };
            print!(
                "{}",
                theme::kv_rows(
                    &[
                        ("permissions", default(app.permission_mode.map(|m| m.to_string()), "default")),
                        ("auto-review", default(app.auto_verify.map(|v| if v { "on".into() } else { "off".into() }), "on")),
                        ("max turns", default(app.max_turns.map(|v| v.to_string()), "unlimited")),
                        (
                            "parallel agents",
                            default(
                                app.max_parallel_agents
                                    .as_ref()
                                    .and_then(crate::swarm::Limit::from_value)
                                    .map(|limit| limit.label()),
                                "auto",
                            ),
                        ),
                        ("fallback", default(app.fallback_model.clone(), "none")),
                        ("theme", default(app.theme.clone(), "default")),
                    ],
                    color
                )
            );
            println!();
            println!(
                "  {}  {}",
                cli_out::muted("Config file", color),
                fit_for_kv(&theme::short_path(&config_file()))
            );
            Ok(())
        }
        ConfigAction::SetProvider(args) => set_provider(args, color),
    }
}

fn set_provider(args: SetProviderArgs, color: bool) -> Result<()> {
    // Never overwrite a config file we cannot parse: that would silently drop
    // the user's other settings.
    let mut app = load_app_config().context("refusing to overwrite the existing config")?;
    let mut provider = app.provider.take().unwrap_or_default();
    let previous_url = provider.base_url.clone();
    let names_key = args.api_key.is_some() || args.api_key_env.is_some();
    if let Some(protocol) = args.protocol {
        provider.protocol = protocol;
    }
    if let Some(base_url) = args.base_url {
        crate::config::check_base_url(&base_url)?;
        provider.base_url = base_url.trim().trim_end_matches('/').to_string();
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
    // The key saved for one server never follows to another.
    let forgot_key = !names_key && provider.auth.as_deref() != Some("none") && provider.forget_key_of(&previous_url);
    app.provider = Some(provider);
    save_app_config(&app)?;
    print!(
        "{}",
        theme::status_ok(&format!("Saved provider to {}", theme::short_path(&config_file())), color)
    );
    if let Some(provider) = &app.provider {
        println!(
            "{}",
            cli_out::muted(
                &format!(
                    "    {} · {} · {} · check it with `meccha doctor`",
                    provider.protocol, provider.base_url, provider.model
                ),
                color
            )
        );
    }
    if forgot_key {
        println!("{}", cli_out::muted("    No key goes to this server: the one configured before was for another. Set its own with --api-key-env <VAR>", color));
    }
    Ok(())
}

fn provider_overrides(cli: &Cli) -> ProviderOverrides {
    ProviderOverrides {
        protocol: cli.protocol,
        base_url: cli.base_url.clone(),
        api_key: cli.api_key.clone(),
        model: cli.model.clone(),
        small_model: cli.small_model.clone(),
        max_tokens: cli.max_tokens,
    }
}

/// Fit a path value beside a `kv_rows` key column on a terminal.
fn fit_for_kv(path: &str) -> String {
    match cli_out::layout_width() {
        Some(width) => theme::fit_path(path, width.saturating_sub(16).max(20)),
        None => path.to_string(),
    }
}

/// Split `MCP server 'name' unavailable: reason` into (name, reason).
fn mcp_failure(warning: &str) -> Option<(String, String)> {
    let rest = warning.strip_prefix("MCP server '")?;
    let (name, reason) = rest.split_once("' unavailable: ")?;
    Some((name.to_string(), reason.to_string()))
}

async fn run_doctor(prepared: &Prepared, full: bool, json_out: bool, color: bool) -> Result<bool> {
    let runtime = &prepared.runtime;
    let provider = &runtime.provider;
    let live = color && !json_out;
    let mut warnings: Vec<String> = runtime.loaded.warnings.clone();
    let mut model_list_ok = false;
    let mut models: Vec<crate::provider::ModelInfo> = Vec::new();
    let mut server_version: Option<String> = None;
    let mut model_error: Option<String> = None;
    let started = Instant::now();

    if !json_out {
        println!(
            "  {} {}",
            theme::paint_bold(theme::TEXT, "Doctor", color),
            cli_out::muted(&format!("· Meccha v{VERSION} · {}/{}", std::env::consts::OS, std::env::consts::ARCH), color)
        );
        println!();
        let small = runtime.small_model.as_deref().filter(|s| *s != runtime.model);
        let model = match small {
            Some(small) => format!("{} {}", runtime.model, cli_out::muted(&format!("· small {small}"), color)),
            None => crate::setup::shown_model(&runtime.model).unwrap_or("not set").to_string(),
        };
        print!(
            "{}",
            theme::kv_rows(
                &[
                    (
                        "provider",
                        format!(
                            "{} {}",
                            provider.config.protocol,
                            cli_out::muted(&format!("· {}", source_label(&prepared.resolved.source)), color)
                        ),
                    ),
                    ("endpoint", provider.endpoint()),
                    ("model", model),
                    ("auth", {
                        let (ok, text) = crate::setup::auth_status(&provider.config, &prepared.resolved.source);
                        if ok { text } else { theme::paint_hex(theme::ERROR, &text, color) }
                    }),
                    ("config", fit_for_kv(&theme::short_path(&config_file()))),
                    ("directory", fit_for_kv(&theme::short_path(&runtime.cwd))),
                ],
                color
            )
        );
        println!();
    }

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut row = |state: cli_out::Check, label: &str, ms: Option<u64>, detail: &str| {
        match state {
            cli_out::Check::Ok => passed += 1,
            cli_out::Check::Fail => failed += 1,
            _ => {}
        }
        if !json_out {
            print!("{}", cli_out::check_row(state, label, ms, detail, color));
        }
    };

    // Config file parses
    let config_error = load_app_config().err().map(|e| format!("{e:#}"));
    if let Some(err) = &config_error {
        row(cli_out::Check::Warn, "Config file", None, "could not be parsed; using defaults");
        if !json_out {
            print!("{}", cli_out::check_detail(err, true, color));
        }
    }

    // A provider that cannot work (nothing configured, no key for a hosted
    // API) fails here with the next step, before any network round trip.
    let problem = crate::setup::provider_problem(&provider.config, &prepared.resolved.source);
    if let Some(problem) = &problem {
        row(cli_out::Check::Fail, "Provider", None, &problem.summary());
        if !json_out {
            print!("{}", cli_out::check_detail(&problem.next_step(), false, color));
        }
        model_error = Some(problem.summary());
    } else {
        // Provider reachable / model list
        let spin = cli_out::Spinner::start("Connecting to provider", live);
        let t = Instant::now();
        let list_result = provider.list_models().await;
        let list_ms = t.elapsed().as_millis() as u64;
        spin.stop();
        match list_result {
            Ok(list) => {
                model_list_ok = true;
                models = list.models;
                server_version = list.server_version;
            }
            Err(err) => model_error = Some(format!("{err:#}")),
        }
        if model_list_ok {
            let detail = server_version.as_ref().map(|v| format!("server {v}")).unwrap_or_default();
            row(cli_out::Check::Ok, "Provider reachable", Some(list_ms), &detail);
            if !models.is_empty() {
                let listed = models.iter().any(|m| m.id == runtime.model);
                let names: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
                if listed {
                    let info = models.iter().find(|m| m.id == runtime.model);
                    let detail = match info.and_then(|m| m.context_window) {
                        Some(ctx) => format!("{} · {} context", runtime.model, theme::format_tokens(ctx as usize)),
                        None => runtime.model.clone(),
                    };
                    row(cli_out::Check::Ok, "Model available", None, &detail);
                } else {
                    row(cli_out::Check::Warn, "Model available", None, &format!("'{}' is not listed", runtime.model));
                    if !json_out {
                        print!("{}", cli_out::check_detail(&format!("Provider lists: {}", names.join(", ")), false, color));
                    }
                }
            }
        } else {
            let raw = model_error.clone().unwrap_or_default();
            row(cli_out::Check::Fail, "Provider reachable", Some(list_ms), "");
            if !json_out {
                print!("{}", cli_out::check_detail(&crate::render::friendly_error(&raw), true, color));
                print!("{}", cli_out::check_detail(&crate::setup::provider_hint(&raw, &prepared.resolved.source, &prepared.resolved.config), false, color));
            }
        }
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
        let spin = cli_out::Spinner::start("Sending a chat completion", live);
        let t = Instant::now();
        let chat_result = provider.complete(&request).await;
        let chat_ms = t.elapsed().as_millis() as u64;
        spin.stop();
        let mut chat_problem: Option<(String, bool)> = None;
        match chat_result {
            Ok(response) => {
                let text = response.text();
                chat_ok = Some(text.contains("MECCHA_OK"));
                chat_reply = Some(text.chars().take(300).collect());
                if chat_ok != Some(true) {
                    let shown = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    chat_problem = Some((format!("Unexpected reply: {}", if shown.is_empty() { "(empty)".to_string() } else { shown }), false));
                }
            }
            Err(err) => {
                chat_ok = Some(false);
                let text = format!("{err:#}");
                chat_reply = Some(text.clone());
                chat_problem = Some((crate::render::friendly_error(&text), true));
            }
        }
        if chat_ok == Some(true) {
            row(cli_out::Check::Ok, "Chat completion", Some(chat_ms), "");
        } else {
            row(cli_out::Check::Fail, "Chat completion", Some(chat_ms), "");
            if let (Some((msg, _)), false) = (&chat_problem, json_out) {
                print!("{}", cli_out::check_detail(msg, true, color));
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
        let spin = cli_out::Spinner::start("Requesting a tool call", live);
        let t = Instant::now();
        let tool_result = provider.complete(&request).await;
        let tool_ms = t.elapsed().as_millis() as u64;
        spin.stop();
        let mut tool_problem: Option<String> = None;
        match tool_result {
            Ok(response) => {
                let mut found = false;
                for block in &response.content {
                    if let crate::provider::Block::ToolUse { name, input, .. } = block {
                        if name == "ping" && input.get("value").and_then(|v| v.as_i64()) == Some(7) {
                            found = true;
                        }
                        tool_reply = Some(json!({"name": name, "input": input}));
                    }
                }
                tool_call_ok = Some(found);
                if !found {
                    tool_problem = Some(match &tool_reply {
                        Some(reply) => format!("Wrong call: {reply}"),
                        None => "The model answered without calling the tool".to_string(),
                    });
                }
            }
            Err(err) => {
                tool_call_ok = Some(false);
                let text = format!("{err:#}");
                tool_problem = Some(crate::render::friendly_error(&text));
                tool_reply = Some(json!({"error": text}));
            }
        }
        if tool_call_ok == Some(true) {
            row(cli_out::Check::Ok, "Tool call", Some(tool_ms), "ping(7)");
        } else {
            row(cli_out::Check::Fail, "Tool call", Some(tool_ms), "");
            if let (Some(msg), false) = (&tool_problem, json_out) {
                print!("{}", cli_out::check_detail(msg, true, color));
                print!(
                    "{}",
                    cli_out::check_detail("Meccha needs tool calls to read, edit, and run commands; try another model", false, color)
                );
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
    for status in &mcp_statuses {
        let good = status.error.is_none();
        let detail = format!("{} tool{}", status.tools, if status.tools == 1 { "" } else { "s" });
        row(
            if good { cli_out::Check::Ok } else { cli_out::Check::Fail },
            &format!("MCP {}", status.name),
            None,
            &if good { detail } else { status.status.clone() },
        );
        if let (Some(err), false) = (&status.error, json_out) {
            print!("{}", cli_out::check_detail(err, true, color));
        }
    }
    for warning in &runtime.mcp.warnings {
        if let Some((name, reason)) = mcp_failure(warning) {
            row(cli_out::Check::Fail, &format!("MCP {name}"), None, "not connected");
            if !json_out {
                print!("{}", cli_out::check_detail(&reason, true, color));
            }
        }
    }
    let ok = model_list_ok
        && (!full || (chat_ok == Some(true) && tool_call_ok == Some(true)))
        && mcp_ok;
    let total_ms = started.elapsed().as_millis() as u64;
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
        "latency_ms": total_ms,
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
        return Ok(ok);
    }
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let context = format!(
        "{} · {} · {} · {}",
        plural(runtime.loaded.memory_files.len(), "memory file"),
        plural(runtime.loaded.skills.len(), "skill"),
        plural(runtime.loaded.commands.len(), "command"),
        plural(runtime.loaded.agents.len(), "agent"),
    );
    print!("{}", cli_out::check_row(cli_out::Check::Info, "Context", None, &context, color));
    print!(
        "{}",
        cli_out::check_row(
            cli_out::Check::Info,
            "Permissions",
            None,
            &format!(
                "{} · auto-review {}",
                runtime.permissions.current_mode(),
                if runtime.auto_verify { "on" } else { "off" }
            ),
            color
        )
    );
    for warning in &warnings {
        let already_shown = mcp_failure(warning).is_some()
            || mcp_statuses.iter().any(|s| s.error.as_deref().map(|e| warning.contains(e)).unwrap_or(false));
        if !already_shown {
            print!("{}", theme::status_warn(warning, color));
        }
    }
    println!();
    if ok {
        print!(
            "{}",
            theme::status_ok(
                &format!(
                    "Ready {}",
                    cli_out::muted(&format!("· {} passed · {}", plural(passed, "check"), theme::format_duration(total_ms)), color)
                ),
                color
            )
        );
        if !full {
            print!("{}", cli_out::follow_up("Run `meccha doctor --full` to also test chat and tool calls", 4, color));
        }
    } else {
        print!(
            "{}",
            theme::status_err(&format!("Not ready · {} failed", plural(failed.max(1), "check")), color)
        );
    }
    Ok(ok)
}

/// `meccha doctor --model`: the resolved model profile with the source of
/// each setting, the probe, the tier, and what earlier sessions observed;
/// `--probe` adds short live tests, `--reset-ledger` forgets observations.
async fn run_doctor_model(prepared: &Prepared, probe: bool, reset_ledger: bool, json_out: bool, color: bool) -> Result<bool> {
    let runtime = &prepared.runtime;
    let provider = &runtime.provider;
    if reset_ledger {
        let removed = crate::models::ledger::reset(provider.models.base_url(), Some(&runtime.model));
        if !json_out {
            println!("  {}", cli_out::muted(&format!("Forgot {removed} ledger file{} for {}", if removed == 1 { "" } else { "s" }, runtime.model), color));
        }
    }
    let (rows, mut report) = crate::models::doctor::report(runtime);
    let ok = provider.models.probe_report().map(|p| p.listed).unwrap_or(true);
    let mut findings = Vec::new();
    if probe {
        let spin = cli_out::Spinner::start("Probing the model (a few short requests)", color && !json_out);
        findings = crate::models::doctor::probe(provider, &runtime.model).await;
        spin.stop();
        report["live"] = json!(findings);
    }
    if json_out {
        print_json(&report);
        return Ok(ok);
    }
    println!(
        "  {} {}",
        theme::paint_bold(theme::TEXT, "Model", color),
        cli_out::muted(&format!("· {} · {}", runtime.model, provider.endpoint()), color)
    );
    println!();
    let shown: Vec<(&str, String)> = rows.iter().map(|(k, v)| (*k, v.clone())).collect();
    print!("{}", cli_out::kv_rows(&shown, color));
    if !findings.is_empty() {
        println!();
        for finding in &findings {
            let state = if finding.ok { cli_out::Check::Ok } else { cli_out::Check::Warn };
            print!("{}", cli_out::check_row(state, finding.name, None, &finding.detail, color));
        }
    } else if !probe {
        println!();
        print!("{}", cli_out::follow_up("Run `meccha doctor --model --probe` to also test parallel calls, reasoning and escapes live", 4, color));
    }
    Ok(ok)
}

async fn run_mcp_list(prepared: &Prepared, json_out: bool, color: bool) -> Result<()> {
    let statuses = prepared.runtime.mcp.statuses();
    let tool_defs = prepared.runtime.mcp.tool_defs();
    let tools: Vec<Value> = tool_defs
        .iter()
        .map(|tool| json!({"name": tool.name, "description": tool.description}))
        .collect();
    if json_out {
        print_json(&json!({"servers": statuses, "tools": tools, "warnings": prepared.runtime.mcp.warnings}));
        return Ok(());
    }
    let failures: Vec<(String, String)> = prepared.runtime.mcp.warnings.iter().filter_map(|w| mcp_failure(w)).collect();
    if statuses.is_empty() && failures.is_empty() {
        println!("  No MCP servers configured");
        let global = theme::short_path(&config_dir().join("mcp.json"));
        print!(
            "{}",
            cli_out::follow_up(&format!("Add servers to .meccha/mcp.json or {global}, or pass --mcp-config <FILE>"), 2, color)
        );
    }
    for (i, status) in statuses.iter().enumerate() {
        if i > 0 {
            println!();
        }
        let count = format!("{} tool{}", status.tools, if status.tools == 1 { "" } else { "s" });
        let line = format!("{} {}", theme::paint_bold(theme::TEXT, &status.name, color), cli_out::muted(&format!("· {count}"), color));
        match &status.error {
            None => print!("{}", theme::status_ok(&line, color)),
            Some(err) => {
                print!("{}", theme::status_err(&status.name, color));
                print!("{}", cli_out::check_detail(err, true, color));
            }
        }
        let prefix = format!("mcp__{}__", status.name);
        let tag = format!("[MCP server: {}] ", status.name);
        let rows: Vec<(String, String)> = tool_defs
            .iter()
            .filter(|t| t.name.starts_with(&prefix))
            .map(|t| (t.name.trim_start_matches(&prefix).to_string(), t.description.trim_start_matches(&tag).to_string()))
            .collect();
        print!("{}", cli_out::name_list(&rows, color));
    }
    for (name, reason) in &failures {
        if !statuses.is_empty() {
            println!();
        }
        print!(
            "{}",
            theme::status_err(&format!("{name} {}", cli_out::muted("· not connected", color)), color)
        );
        print!("{}", cli_out::check_detail(&reason, true, color));
    }
    let stderr_color = crate::render::stderr_color_enabled(!color);
    for warning in &prepared.runtime.mcp.warnings {
        if mcp_failure(warning).is_none() {
            eprint!("{}", theme::status_warn(warning, stderr_color));
        }
    }
    Ok(())
}

fn run_init(cwd: &Path, color: bool) -> Result<()> {
    let path = cwd.join("MECCHA.md");
    if path.exists() {
        println!("  {} MECCHA.md already exists (left unchanged)", cli_out::muted(theme::glyph::DOT, color));
        return Ok(());
    }
    let content = "# Project guide for Meccha\n\n## Overview\nDescribe what this project does and who uses it.\n\n## Architecture\n- Key directories:\n- Important modules:\n\n## Commands\n- Build:\n- Test:\n- Lint / format:\n\n## Conventions\n- Style and naming rules:\n- Generated files that must not be edited:\n\n## Gotchas\n- Environment or setup constraints:\n";
    std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    print!("{}", theme::status_ok("Created MECCHA.md", color));
    print!("{}", cli_out::follow_up("Fill it in, or run /init inside Meccha for an AI-written guide", 4, color));
    Ok(())
}

async fn run_evolve(prepared: &Prepared, args: EvolveArgs, color: bool) -> Result<()> {
    let cwd = &prepared.runtime.cwd;
    if let Some(lesson) = args.lesson {
        // A lesson is followed as the user's own words.
        crate::security::daemon_guard::refuse_from_agent("record a lesson").map_err(|e| anyhow!(e))?;
        let entry = record_lesson(cwd, &lesson)?;
        print!("{}", theme::status_ok(&format!("Lesson recorded: {}", entry.lesson), color));
        print!("{}", cli_out::follow_up("Loads into project memory in future sessions", 4, color));
        return Ok(());
    }
    let (store, messages) = match &args.from_session {
        Some(id) if !id.eq_ignore_ascii_case("latest") => open_session(cwd, id)?,
        _ => SessionStore::latest(cwd)?
            .ok_or_else(|| anyhow!("no saved session in this directory"))?,
    };
    let evidence = crate::memory::skills::session_evidence(cwd, store.id());
    if evidence.is_empty() {
        return Err(anyhow!(
            "session {} has no verified outcome to learn from (a failing command that later passed); nothing to make a skill of",
            short_id(store.id())
        ));
    }
    let label = format!(
        "Learning from session {} ({} messages)",
        short_id(store.id()),
        messages.len()
    );
    let spin = cli_out::Spinner::start(&label, color);
    let t = Instant::now();
    let result = propose_skill(&prepared.runtime, &messages, args.name.as_deref()).await;
    spin.stop();
    let (name, markdown) = result?;
    let took = theme::format_duration(t.elapsed().as_millis() as u64);
    if args.apply {
        let trust = crate::memory::skills::session_trust(cwd, store.id());
        let path = crate::memory::skills::propose(cwd, &name, &markdown, &evidence, trust)?;
        print!(
            "{}",
            theme::status_ok(
                &format!("Proposed skill {name} in {} {}", theme::display_path(&path.display().to_string(), cwd), cli_out::muted(&format!("· {took}"), color)),
                color
            )
        );
        println!("{}", cli_out::muted(&format!("    Adopt it with /memory adopt {name} (it rests on {})", evidence.join(", ")), color));
    } else {
        print!("{}", theme::status_ok(&format!("Proposed skill {name} {}", cli_out::muted(&format!("· {took}"), color)), color));
        print!("{}", cli_out::rule(color));
        let wrap_at = cli_out::layout_width().map(|w| w.saturating_sub(3).max(20));
        for line in markdown.trim_end().lines() {
            match wrap_at {
                Some(width) if theme::str_width(line) > width => {
                    for part in theme::wrap_plain(line, width) {
                        println!("  {part}");
                    }
                }
                _ => println!("  {line}"),
            }
        }
        print!("{}", cli_out::rule(color));
        print!(
            "{}",
            cli_out::follow_up(&format!("Preview only · re-run with `--name {name} --apply` to propose it (then /memory adopt {name})"), 2, color)
        );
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

/// What a source update is about to build: `branch ux-overhaul @ 1c4563a`,
/// plus the tag when HEAD is on one and a note for uncommitted changes.
/// `None` when the directory is not a git checkout.
fn git_checkout_summary(dir: &Path) -> Option<String> {
    let git = |args: &[&str]| -> Option<String> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let commit = git(&["rev-parse", "--short", "HEAD"])?;
    let branch = git(&["symbolic-ref", "--short", "-q", "HEAD"]).filter(|b| !b.is_empty());
    let tag = git(&["describe", "--tags", "--exact-match", "HEAD"]).filter(|t| !t.is_empty());
    let mut text = match (branch, tag) {
        (Some(branch), Some(tag)) => format!("branch {branch} @ {commit}, tag {tag}"),
        (Some(branch), None) => format!("branch {branch} @ {commit}"),
        (None, Some(tag)) => format!("tag {tag} @ {commit}"),
        (None, None) => format!("detached HEAD @ {commit}"),
    };
    if git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty()) {
        text.push_str(" + uncommitted changes");
    }
    Some(text)
}

/// `meccha update`: download the latest release, or with `--source [DIR]`
/// build a checkout.
async fn run_update(source: Option<Option<PathBuf>>, no_color: bool, color: bool) -> Result<i32> {
    match source {
        Some(dir) => run_source_update(dir, color).await,
        None => run_download_update(no_color, color).await,
    }
}

async fn run_download_update(no_color: bool, color: bool) -> Result<i32> {
    use crate::update::{format_bytes, update_from_release, Outcome, UpdateError, UpdateEvent, UpdateRequest};
    let started = Instant::now();
    let request = UpdateRequest::for_running_binary()?;
    let mut spin = Some(cli_out::Spinner::start("Checking for updates", color));
    let mut line = cli_out::ProgressLine::new(color);
    let mut label = String::new();
    let result = update_from_release(&request, &mut |event| {
        if let Some(spin) = spin.take() {
            spin.stop();
        }
        match event {
            UpdateEvent::Downloading { version, asset, size } => {
                label = format!("Downloading meccha {version}");
                if !color {
                    let size = size.map(|s| format!(" ({})", format_bytes(s))).unwrap_or_default();
                    println!("  Downloading {asset}{size}");
                }
            }
            UpdateEvent::Progress { done, total } => {
                let amount = match total {
                    Some(total) if total > 0 => format!(
                        "{} / {} ({}%)",
                        format_bytes(done),
                        format_bytes(total),
                        (done.min(total) * 100 / total)
                    ),
                    _ => format_bytes(done),
                };
                line.draw(&label, &amount, total == Some(done));
            }
            UpdateEvent::Fallback { asset, reason } => {
                line.clear();
                print!("{}", theme::status_warn(&format!("{asset} can't be used here: {reason}; trying the next build"), color));
            }
        }
    })
    .await;
    if let Some(spin) = spin.take() {
        spin.stop();
    }
    line.clear();
    let took = cli_out::muted(&format!("(downloaded in {})", theme::format_duration(started.elapsed().as_millis() as u64)), color);
    match result {
        Ok(Outcome::UpToDate { current }) => {
            print!("{}", theme::status_ok(&format!("meccha {current} is already the latest release"), color));
            Ok(0)
        }
        Ok(Outcome::Ahead { current, latest }) => {
            print!(
                "{}",
                theme::status_ok(&format!("meccha {current} is newer than the latest release ({latest}); nothing to update"), color)
            );
            Ok(0)
        }
        Ok(Outcome::Installed { from, to, installed, .. }) => {
            let change = format!("Updated meccha {from} {} {to}", theme::glyph::ARROW);
            print!(
                "{}",
                theme::status_ok(&format!("{change} {took} {}", cli_out::muted(&fit_for_kv(&theme::short_path(&installed)), color)), color)
            );
            Ok(0)
        }
        Err(err) => {
            let source_helps = !matches!(&err, UpdateError::Failed(_));
            let mut text = match &err {
                UpdateError::Failed(_) => format!("Update failed: {err}"),
                _ => err.to_string(),
            };
            if source_helps {
                text.push_str(" · build from source with `meccha update --source`");
            }
            eprint!("{}", theme::status_err(&text, crate::render::stderr_color_enabled(no_color)));
            Ok(1)
        }
    }
}

async fn run_source_update(source: Option<PathBuf>, color: bool) -> Result<i32> {
    let src = find_update_source(source)?;
    let manifest = src.join("Cargo.toml");
    if !is_meccha_source(&src) {
        return Err(anyhow!(
            "{} is not a Meccha source tree (missing or wrong Cargo.toml)",
            src.display()
        ));
    }
    // Say exactly what is being built: the checkout as it is, whatever
    // branch it is on, not necessarily a release.
    let checkout = git_checkout_summary(&src).map(|c| format!(" · {c}")).unwrap_or_default();
    print!(
        "{}",
        theme::status_note(&format!("Building meccha from {}{checkout}", theme::short_path(&src)), color)
    );
    // With a terminal, cargo runs quietly under a spinner (errors still
    // print); without one, cargo's own progress lines pass through.
    let t = Instant::now();
    let mut cargo = std::process::Command::new("cargo");
    cargo.arg("build").arg("--release").arg("--manifest-path").arg(&manifest);
    if color {
        cargo.arg("--quiet");
    }
    let spin = cli_out::Spinner::start_timed("Building with cargo build --release", color);
    let status = tokio::task::block_in_place(|| cargo.status());
    spin.stop();
    let status = status.context("running cargo (is the Rust toolchain installed?)")?;
    if !status.success() {
        return Err(anyhow!(
            "cargo build --release failed ({status}); fix the errors above and run `meccha update --source` again"
        ));
    }
    let built_name = if cfg!(windows) { "meccha.exe" } else { "meccha" };
    let built = src.join("target").join("release").join(built_name);
    if !built.is_file() {
        return Err(anyhow!(
            "build finished but {} was not found",
            built.display()
        ));
    }
    print!(
        "{}",
        theme::status_ok(&format!("Built in {}", theme::format_duration(t.elapsed().as_millis() as u64)), color)
    );
    let installed = crate::update::installed_binary()?;
    let new_version = crate::update::probe_version(&built).await.unwrap_or_else(|_| "?".to_string());
    if std::fs::canonicalize(&built).unwrap_or_else(|_| built.clone()) == installed {
        print!(
            "{}",
            theme::status_ok(&format!("meccha {new_version} is running from the build output {}", cli_out::muted(&theme::short_path(&built), color)), color)
        );
        return Ok(0);
    }
    // Stage the new binary next to the installed one, then rename it over
    // (on Windows the running binary is moved aside first).
    crate::update::remove_moved_aside(&installed);
    let staged = crate::update::copy_staged(&installed, &built)?;
    if let Err(err) = crate::update::swap_in(&staged, &installed) {
        return Err(anyhow!(
            "could not replace {}: {err}. Close other Meccha instances and retry, or run `cargo install --path {} --force`.",
            installed.display(),
            src.display()
        ));
    }
    let version = crate::update::probe_version(&installed).await.unwrap_or(new_version);
    let change = if version == VERSION {
        format!("Reinstalled meccha {version}")
    } else {
        format!("Updated meccha {VERSION} {} {version}", theme::glyph::ARROW)
    };
    print!(
        "{}",
        theme::status_ok(&format!("{change} {}", cli_out::muted(&fit_for_kv(&theme::short_path(&installed)), color)), color)
    );
    Ok(0)
}

// ── Daemon ──────────────────────────────────────────────────────────────

fn hours_text(h: f64) -> String {
    if h < 1.0 {
        format!("{:.0}m", h * 60.0)
    } else {
        format!("{h:.1}h")
    }
}

fn daemon_status_text(status: &Value, color: bool) -> String {
    let mut out = String::new();
    let slots = &status["slots"];
    out.push_str(&cli_out::check_row(
        cli_out::Check::Ok,
        "Daemon running",
        None,
        &format!(
            "pid {} · {} of {} slots in use · {} agent{} in memory",
            status["pid"], slots["in_use"], slots["capacity"], status["live_agents"], if status["live_agents"].as_u64() == Some(1) { "" } else { "s" }
        ),
        color,
    ));
    let missions = status["missions"].as_array().cloned().unwrap_or_default();
    if missions.is_empty() {
        out.push_str(&cli_out::muted("  No missions · start one with `meccha mission \"<goal>\"`\n", color));
        return out;
    }
    out.push('\n');
    let rows: Vec<Vec<String>> = missions
        .iter()
        .rev()
        .map(|m| {
            let mut detail = String::new();
            if let Some(w) = m["waits"].as_array().and_then(|w| w.first()).and_then(Value::as_str) {
                detail = format!("wakes {w}");
            }
            if let Some(a) = m["attention"].as_str() {
                detail = a.to_string();
            }
            if m["held"].as_u64().unwrap_or(0) > 0 {
                detail = format!("{} held for you · {detail}", m["held"]);
            }
            vec![
                m["id"].as_str().unwrap_or("").chars().take(8).collect(),
                m["status"].as_str().unwrap_or("").to_string(),
                hours_text(m["spend"]["hours"].as_f64().unwrap_or(0.0)),
                cli_out::first_sentence(m["goal"].as_str().unwrap_or("")),
                detail,
            ]
        })
        .collect();
    out.push_str(&cli_out::table(&["ID", "STATUS", "WORKED", "GOAL", "DETAIL"], &rows, &[false, false, true, false, false], color));
    out
}

/// A mission id from a unique prefix.
fn resolve_mission_id(state_dir: &Path, prefix: &str) -> Result<String> {
    let status = crate::daemon::client::request(state_dir, &json!({"op": "status"}))?;
    let ids: Vec<String> = status["missions"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let matches: Vec<&String> = ids.iter().filter(|id| id.starts_with(prefix)).collect();
    match matches.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Ok(prefix.to_string()), // an agent id, or the daemon says it is unknown
        _ => Err(anyhow!("'{prefix}' matches {} missions · give more of the id", matches.len())),
    }
}

async fn run_daemon(action: DaemonAction, color: bool) -> Result<i32> {
    use crate::daemon::client;
    let state_dir = crate::daemon::state_dir();
    let not_running = || anyhow!("the daemon is not running");
    match action {
        DaemonAction::Serve => crate::daemon::server::serve().await,
        DaemonAction::Supervise => client::supervise().await,
        DaemonAction::Start => {
            let (_, started) = tokio::task::spawn_blocking(move || client::start(&state_dir)).await??;
            let line = if started { "Daemon started" } else { "Daemon already running" };
            print!("{}", cli_out::check_row(cli_out::Check::Ok, line, None, "", color));
            print!("{}", cli_out::follow_up("It keeps running after this terminal closes · meccha daemon status", 4, color));
            Ok(0)
        }
        DaemonAction::Stop => {
            if tokio::task::spawn_blocking(move || client::stop(&state_dir)).await?? {
                print!("{}", cli_out::check_row(cli_out::Check::Ok, "Daemon stopped", None, "", color));
                print!("{}", cli_out::follow_up("Running missions resume when it starts again", 4, color));
            } else {
                print!("{}", cli_out::check_row(cli_out::Check::Info, "The daemon was not running", None, "", color));
            }
            Ok(0)
        }
        DaemonAction::Status { json } => {
            let status = match client::request(&state_dir, &json!({"op": "status"})) {
                Ok(status) => status,
                Err(_) if json => {
                    print_json(&json!({"running": false}));
                    return Ok(1);
                }
                Err(_) => {
                    print!("{}", cli_out::check_row(cli_out::Check::Info, "Daemon not running", None, "", color));
                    print!("{}", cli_out::follow_up("Start it with `meccha daemon start`", 4, color));
                    return Ok(1);
                }
            };
            if json {
                print_json(&status);
            } else {
                print!("{}", daemon_status_text(&status, color));
            }
            Ok(0)
        }
        DaemonAction::Steer { id, text } => {
            let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
            client::steer(&state_dir, &id, &text.join(" "))?;
            print!("{}", cli_out::check_row(cli_out::Check::Ok, "Sent", None, &id.chars().take(8).collect::<String>(), color));
            Ok(0)
        }
        DaemonAction::Cancel { id } => {
            let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
            client::stop_agent(&state_dir, &id)?;
            print!("{}", cli_out::check_row(cli_out::Check::Ok, "Mission stopped", None, &id.chars().take(8).collect::<String>(), color));
            Ok(0)
        }
        DaemonAction::Resume { id } if id == "all" => {
            let count = client::all_missions(&state_dir, false).map_err(|_| not_running())?;
            let line = if count == 0 { "Nothing was paused".to_string() } else { format!("Resumed {count} mission{}", if count == 1 { "" } else { "s" }) };
            print!("{}", cli_out::check_row(cli_out::Check::Ok, &line, None, "", color));
            Ok(0)
        }
        DaemonAction::Resume { id } => {
            let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
            client::request(&state_dir, &json!({"op": "resume", "id": id}))?;
            print!("{}", cli_out::check_row(cli_out::Check::Ok, "Mission resumed", None, &id.chars().take(8).collect::<String>(), color));
            Ok(0)
        }
        // `freeze` is `pause` for every mission, under the name people reach
        // for in a hurry.
        DaemonAction::Freeze => Box::pin(run_daemon(DaemonAction::Pause { id: None }, color)).await,
        DaemonAction::Pause { id } => match id.filter(|id| id != "all") {
            None => {
                let count = client::all_missions(&state_dir, true).map_err(|_| not_running())?;
                let line = if count == 0 { "Nothing to pause".to_string() } else { format!("Paused {count} mission{}", if count == 1 { "" } else { "s" }) };
                print!("{}", cli_out::check_row(cli_out::Check::Ok, &line, None, "", color));
                if count > 0 {
                    print!("{}", cli_out::follow_up("meccha daemon resume all continues them", 4, color));
                }
                Ok(0)
            }
            Some(id) => {
                let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
                client::request(&state_dir, &json!({"op": "pause", "id": id}))?;
                print!("{}", cli_out::check_row(cli_out::Check::Ok, "Mission paused", None, &id.chars().take(8).collect::<String>(), color));
                print!("{}", cli_out::follow_up(&format!("meccha daemon resume {} continues it", id.chars().take(8).collect::<String>()), 4, color));
                Ok(0)
            }
        },
    }
}

/// `meccha inbox | answer | approve | deny`: what needs you, answered from
/// any shell (or a phone running one). The daemon's missions, and whatever
/// a session in this project asked.
fn run_inbox(command: CliCommand, cwd: &Path, color: bool) -> Result<i32> {
    use crate::attention::Kind;
    use crate::daemon::client;
    let state_dir = crate::daemon::state_dir();
    let store = crate::talk::store_for(cwd);
    let running = client::attention(&state_dir);
    let daemon = running.is_ok();
    let mut items = running.unwrap_or_default();
    let mine = crate::attention::project_items(&store, &cwd.display().to_string());
    // A daemon mission's question is on its project's Talk too.
    items.extend(mine.into_iter().filter(|m| !items.iter().any(|i| i.kind == m.kind && i.local_id == m.local_id && i.since == m.since)).collect::<Vec<_>>());
    crate::attention::sort(&mut items);
    let short = |id: &str| id.chars().take(8).collect::<String>();
    match command {
        CliCommand::Inbox { json } => {
            if json {
                print_json(&json!({"running": daemon, "items": items}));
            } else {
                print!("{}", inbox_text(&items, chrono::Utc::now(), color));
            }
            Ok(0)
        }
        CliCommand::Answer { words } => {
            let (mission, question, answer) = answer_words(&words)?;
            let item = waiting_item(&items, Kind::Question, mission, question)?;
            let answer = item.chosen(&answer);
            if item.mission.is_empty() {
                let thread = crate::talk::question_thread(&store, &item.local_id, &item.since).ok_or_else(|| anyhow!("no question {question} waits for you here"))?;
                let post = crate::talk::Post {
                    author: crate::talk::YOU.into(),
                    text: answer.clone(),
                    reply_to: Some(thread),
                    data: Some(crate::talk::Data::Answer { question: item.local_id.clone(), answer: answer.clone() }),
                    ..Default::default()
                };
                crate::talk::cli::call(&store, crate::talk::cli::Op::Post { post: Box::new(post) }, Some(&state_dir))?;
            } else {
                client::request(&state_dir, &json!({"op": "answer", "id": item.mission, "q": item.local_id, "text": answer}))?;
            }
            let to = if item.mission.is_empty() { item.agent.clone() } else { short(&item.mission) };
            print!("{}", cli_out::check_row(cli_out::Check::Ok, &format!("Answered {}", item.local_id), None, &format!("{to} · {answer}"), color));
            Ok(0)
        }
        CliCommand::Approve { ref ids } | CliCommand::Deny { ref ids } => {
            let approve = matches!(command, CliCommand::Approve { .. });
            let (mission, held) = match ids.as_slice() {
                [held] => (None, held.as_str()),
                [mission, held, ..] => (Some(mission.as_str()), held.as_str()),
                [] => return Err(anyhow!("name the held action · meccha inbox lists them")),
            };
            let item = waiting_item(&items, Kind::Held, mission, held)?;
            let decision = if approve { "approve" } else { "deny" };
            if item.mission.is_empty() {
                let msg = crate::talk::held_message(&store, &item.local_id).ok_or_else(|| anyhow!("no action {held} is held for you here"))?;
                crate::talk::cli::call(&store, crate::talk::cli::Op::Press { who: crate::talk::YOU.into(), msg: msg.id, action: decision.into() }, Some(&state_dir))?;
            } else {
                client::request(&state_dir, &json!({"op": "held", "id": item.mission, "h": item.local_id, "decision": decision}))?;
            }
            let line = format!("{} {}", if approve { "Approved" } else { "Denied" }, item.local_id);
            let detail = if approve { "it runs once, at the mission's next step" } else { "it will not run" };
            print!("{}", cli_out::check_row(cli_out::Check::Ok, &line, None, detail, color));
            print!("{}", cli_out::follow_up(&item.title, 4, color));
            Ok(0)
        }
        _ => Ok(0),
    }
}

/// `[MISSION] Q3 <answer…>` apart: the first word that is a question id
/// (among the first two) splits it.
fn answer_words(words: &[String]) -> Result<(Option<&str>, &str, String)> {
    let is_question = |w: &String| w.strip_prefix(['Q', 'q']).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let (mission, rest) = match words {
        [q, rest @ ..] if is_question(q) => (None, (q, rest)),
        [m, q, rest @ ..] if is_question(q) => (Some(m.as_str()), (q, rest)),
        _ => return Err(anyhow!("name the question first: meccha answer Q3 <answer> · meccha inbox lists them")),
    };
    let answer = rest.1.join(" ");
    if answer.trim().is_empty() {
        return Err(anyhow!("an answer needs text: an option label or your own words"));
    }
    Ok((mission, rest.0, answer))
}

/// The one waiting item of `kind` that `raw` names, in `mission` (an id or
/// the start of one) when given.
fn waiting_item<'a>(items: &'a [crate::attention::Item], kind: crate::attention::Kind, mission: Option<&str>, raw: &str) -> Result<&'a crate::attention::Item> {
    let there: Vec<&crate::attention::Item> = items.iter().filter(|i| i.kind == kind && mission.is_none_or(|m| i.mission.starts_with(m))).collect();
    let mut found: Vec<&crate::attention::Item> = there.iter().copied().filter(|i| i.local_id.eq_ignore_ascii_case(raw)).collect();
    if found.is_empty() {
        if let Some(id) = crate::daemon::held::named(there.iter().map(|i| i.local_id.as_str()), raw).filter(|_| kind == crate::attention::Kind::Held) {
            found = there.into_iter().filter(|i| i.local_id == id).collect();
        }
    }
    let what = if kind == crate::attention::Kind::Question { "question" } else { "held action" };
    match found.as_slice() {
        [one] => Ok(one),
        [] => {
            let place = mission.map(|m| format!(" in mission {m}")).unwrap_or_default();
            Err(anyhow!("no {what} {raw} waits for you{place} · meccha inbox lists what does"))
        }
        many => {
            let ids: Vec<String> = many.iter().map(|i| if i.mission.is_empty() { "this project".to_string() } else { i.mission.chars().take(8).collect() }).collect();
            Err(anyhow!("{} missions have a {what} {raw} ({}) · put the mission's id first", many.len(), ids.join(", ")))
        }
    }
}

/// `meccha inbox` in the command-line grammar: one row per item, the
/// command that answers it under it.
fn inbox_text(items: &[crate::attention::Item], now: chrono::DateTime<chrono::Utc>, color: bool) -> String {
    let needing: Vec<&crate::attention::Item> = items.iter().filter(|i| i.needs_you()).collect();
    let review: Vec<&crate::attention::Item> = items.iter().filter(|i| i.kind == crate::attention::Kind::Review).collect();
    if needing.is_empty() && review.is_empty() {
        return cli_out::check_row(cli_out::Check::Ok, "Nothing needs you", None, "", color);
    }
    let mut parts = Vec::new();
    if !needing.is_empty() {
        parts.push(format!("{} need{} you", needing.len(), if needing.len() == 1 { "s" } else { "" }));
    }
    if !review.is_empty() {
        parts.push(format!("{} ready for review", review.len()));
    }
    let mut out = cli_out::title(&format!("Inbox · {}", parts.join(" · ")), color);
    let name_w = needing.iter().chain(&review).map(|i| crate::theme::str_width(&i.agent)).max().unwrap_or(0).min(16);
    let width = cli_out::layout_width().unwrap_or(100);
    for item in needing.iter().chain(&review) {
        let name = crate::theme::pad_visible(&crate::theme::truncate_visible(&item.agent, name_w), name_w);
        let waited = item.since_time().map(|since| (now - since).num_seconds()).filter(|w| *w >= 60 && item.needs_you());
        let waited = waited.map(|w| format!(" · waiting {}", crate::mission::short_duration(w))).unwrap_or_default();
        let glyph = crate::theme::paint_hex(if item.needs_you() { crate::theme::LAVENDER } else { crate::theme::SUCCESS }, item.glyph(), color);
        let room = width.saturating_sub(4 + name_w + 2);
        // The subject is cut, never the time it has left.
        let mut text = item.headline_in(now, room);
        if crate::theme::str_width(&text) + crate::theme::str_width(&waited) <= room {
            text.push_str(&waited);
        }
        out.push_str(&format!("  {glyph} {name}  {}\n", crate::theme::truncate_visible(&text, room)));
        let reply = match item.kind {
            crate::attention::Kind::Question => item.shell_command().map(|r| format!("{r} <answer>")),
            crate::attention::Kind::Held => item.shell_command().map(|r| format!("{r} · or deny")),
            crate::attention::Kind::Review => Some("open `meccha` here, then /diff mission".to_string()),
            _ => item.shell_command(),
        };
        if let Some(reply) = reply {
            out.push_str(&format!("    {}{}\n", " ".repeat(name_w + 2), cli_out::muted(&reply, color)));
        }
    }
    out
}

fn run_mission(cwd: &Path, goal: String, model: Option<String>, mode: Option<PermissionMode>, json_out: bool, color: bool) -> Result<i32> {
    use crate::daemon::client;
    if goal.trim().is_empty() {
        return Err(anyhow!("say what the mission is for: meccha mission \"port the renderer to wgpu\""));
    }
    let state_dir = crate::daemon::state_dir();
    let (_, started) = client::start(&state_dir)?;
    let spec = crate::daemon::mission::MissionSpec { goal, cwd: cwd.to_path_buf(), model, permission_mode: mode, ledger: true };
    // Bypass through the socket needs the user's say (U13): a one-time
    // token, minted only here at their own terminal, never from inside a
    // Meccha session's shell.
    let token = (mode == Some(PermissionMode::BypassPermissions) && std::io::stdin().is_terminal() && crate::security::daemon_guard::own_agent_session().is_none())
        .then(|| crate::security::daemon_guard::mint_token(&state_dir))
        .flatten();
    let mission = client::submit_with_token(&state_dir, &spec, token.as_deref())?;
    if json_out {
        print_json(&mission);
        return Ok(0);
    }
    let id: String = mission["id"].as_str().unwrap_or("").chars().take(8).collect();
    let detail = if started { "daemon started" } else { "" };
    print!("{}", cli_out::check_row(cli_out::Check::Ok, &format!("Mission {id} started"), None, detail, color));
    print!("{}", cli_out::follow_up("Runs unattended · watch and steer it in `meccha` · meccha daemon status", 4, color));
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
    // SIGTERM / SIGINT / SIGHUP stop the commands this run started, too.
    crate::input::install_headless_exit_handlers();
    let (tx, rx) = unbounded_channel();
    let warn_color = opts.color && std::io::stderr().is_terminal();
    // Plain `-p` is silent on stderr until the answer; on a terminal, show a
    // self-erasing status line so long runs do not look hung. stdout stays
    // byte-clean, and pipes or redirected stderr never see it.
    let status_line = opts.format == OutputFormat::Text
        && !opts.verbose
        && std::io::stderr().is_terminal();
    let renderer = if status_line {
        let (forward_tx, forward_rx) = unbounded_channel();
        let color = opts.color;
        let render = tokio::spawn(render_events(forward_rx, opts));
        tokio::spawn(async move {
            headless_status(rx, forward_tx, color).await;
            let _ = render.await;
        })
    } else {
        tokio::spawn(render_events(rx, opts))
    };
    let maybe_tx = Some(tx);
    let result = agent.run_turn(prompt, &maybe_tx).await;
    crate::input::hold_if_exiting().await;
    drop(maybe_tx);
    let _ = renderer.await;
    // What a script or a person reading the output must know is on stderr in
    // every format.
    if result.stop_reason.as_deref() == Some("max_tokens") {
        eprintln!("{}", theme::status_warn(&crate::agent::cut_off_note(agent.runtime.max_tokens), warn_color));
    }
    agent.save_unsaved();
    if let Some(why) = &agent.unsaved {
        eprintln!("{}", theme::status_warn(&format!("Session not fully saved: {why}"), warn_color));
    }
    crate::context::exclude_private_dir_from_git(&agent.runtime.cwd);
    result
}

/// `✻ Working… (1m 12s · 3 tool uses)` for headless runs.
fn headless_status_text(elapsed_ms: u64, tool_uses: usize) -> String {
    let mut detail = theme::format_duration(elapsed_ms);
    if tool_uses > 0 {
        detail.push_str(&format!(" · {tool_uses} tool use{}", if tool_uses == 1 { "" } else { "s" }));
    }
    format!("✻ Working… ({detail})")
}

/// Forward render events while keeping one status line on stderr, rewritten
/// in place each second and erased before the result is printed.
async fn headless_status(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<AgentEvent>,
    forward: tokio::sync::mpsc::UnboundedSender<AgentEvent>,
    color: bool,
) {
    use std::io::Write as _;
    let started = Instant::now();
    let mut tool_uses = 0usize;
    let mut shown = false;
    let mut done = false;
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(1000));
    let clear = |shown: &mut bool| {
        if *shown {
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(b"\r\x1b[2K");
            let _ = err.flush();
            *shown = false;
        }
    };
    loop {
        tokio::select! {
            event = rx.recv() => {
                let Some(event) = event else { break };
                match &event {
                    AgentEvent::ToolStart { .. } => tool_uses += 1,
                    AgentEvent::Result(_) => {
                        clear(&mut shown);
                        done = true;
                    }
                    _ => {}
                }
                if forward.send(event).is_err() {
                    break;
                }
            }
            _ = tick.tick() => {
                let elapsed = started.elapsed().as_millis() as u64;
                if done || elapsed < 1500 {
                    continue;
                }
                let text = headless_status_text(elapsed, tool_uses);
                let width = theme::terminal_width().saturating_sub(1).max(10);
                let line = theme::paint_hex(theme::MUTED, &theme::truncate_visible(&text, width), color);
                let mut err = std::io::stderr().lock();
                let _ = write!(err, "\r\x1b[2K{line}");
                let _ = err.flush();
                shown = true;
            }
        }
    }
    clear(&mut shown);
}

/// How long a prompt argument waits for piped stdin to start (or close)
/// before running without it: a parent that leaves stdin open but never
/// writes (an IDE, a job runner) must not hang the run.
const STDIN_WAIT_MS: i32 = 3000;

/// Read piped stdin. Alone it is the prompt, so it is read to the end; next to
/// a prompt argument it is context, read only if it starts within
/// [`STDIN_WAIT_MS`].
fn read_piped_stdin(have_argument: bool) -> Result<Option<String>> {
    #[cfg(unix)]
    if have_argument {
        let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd for stdin, which stays open.
        let ready = unsafe { libc::poll(&mut fd, 1, STDIN_WAIT_MS) };
        if ready == 0 {
            eprintln!("meccha: stdin sent nothing in {}s; running without it", STDIN_WAIT_MS / 1000);
            return Ok(None);
        }
    }
    let _ = have_argument;
    let mut buffer = String::new();
    std::io::stdin().read_to_string(&mut buffer).context("reading the prompt from stdin")?;
    let text = buffer.trim();
    Ok((!text.is_empty()).then(|| text.to_string()))
}

/// `git diff | meccha -p "review this"`: the instruction first, then the piped
/// text it refers to.
fn join_prompt(argument: &str, piped: &str) -> String {
    match (argument.trim(), piped.trim()) {
        (a, "") => a.to_string(),
        ("", p) => p.to_string(),
        (a, p) => format!("{a}\n\n{p}"),
    }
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


/// Restore the default SIGPIPE behavior so `meccha sessions list | head`
/// exits quietly instead of panicking. Only for commands that never write to
/// child-process pipes (MCP servers, hooks, tools), where SIG_DFL would kill
/// the process instead of surfacing EPIPE.
fn quiet_broken_pipes() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// `✗ message`, indented causes, and a hint when one is known.
fn print_error(err: &anyhow::Error, no_color: bool) {
    let color = crate::render::stderr_color_enabled(no_color);
    let mut causes: Vec<String> = err.chain().skip(1).map(|c| c.to_string()).collect();
    causes.dedup();
    eprint!("{}", crate::render::error_block(&err.to_string(), &causes, color));
}

/// Blank this process's visible command line after parsing, leaving only the
/// program name. A prompt passed on the command line is task text: left
/// visible, any `pkill -f` / `pgrep -f` pattern taken from the task matches
/// Meccha itself (and other users could read it with `ps`). Arguments were
/// already copied by the parser, so nothing here reads them again.
fn hide_arguments() {
    #[cfg(target_os = "linux")]
    {
        let Ok(stat) = std::fs::read_to_string("/proc/self/stat") else { return };
        // Fields after the `(comm)` field; arg_start/arg_end are fields 48/49.
        let Some(rest) = stat.rsplit_once(") ").map(|(_, r)| r) else { return };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let (Some(start), Some(end)) = (
            fields.get(45).and_then(|f| f.parse::<usize>().ok()),
            fields.get(46).and_then(|f| f.parse::<usize>().ok()),
        ) else {
            return;
        };
        if start == 0 || end <= start || end - start > 1 << 20 {
            return;
        }
        // SAFETY: [start, end) is this process's own argument area, mapped
        // and writable; Rust's args were copied out of it at startup.
        unsafe {
            let area = std::slice::from_raw_parts_mut(start as *mut u8, end - start);
            if let Some(first_nul) = area.iter().position(|b| *b == 0) {
                area[first_nul..].fill(0);
            }
        }
    }
}

pub fn main() {
    // `meccha __sandbox …` applies the OS sandbox and execs a command; it
    // never starts the runtime.
    crate::tools::sandbox::maybe_run_helper();
    // Before any project settings change this process's environment.
    crate::voice::env::remember();
    async_main();
}

#[tokio::main]
async fn async_main() {
    let cli = crate::cli::parse();
    hide_arguments();
    let no_color = cli.no_color;
    let code = match run(cli).await {
        Ok(code) => code,
        Err(err) => {
            print_error(&err, no_color);
            1
        }
    };
    // Commands this session started (and what they left running) never
    // outlive it.
    crate::tools::shell::stop_all_commands();
    std::process::exit(code);
}

async fn run(mut cli: Cli) -> Result<i32> {
    let command = cli.command.take();
    let color = cli_out::stdout_color(cli.no_color);
    // Commands that need neither the provider nor MCP run before `prepare`,
    // so they are instant and still work when the config is broken.
    match &command {
        Some(CliCommand::Update { source }) => return run_update(source.clone(), cli.no_color, color).await,
        Some(CliCommand::Version) => {
            quiet_broken_pipes();
            println!("meccha {VERSION} ({}/{})", std::env::consts::OS, std::env::consts::ARCH);
            return Ok(0);
        }
        Some(CliCommand::Init) => {
            run_init(&resolve_cwd(&cli)?, color)?;
            return Ok(0);
        }
        Some(CliCommand::Inbox { .. }) | Some(CliCommand::Answer { .. }) | Some(CliCommand::Approve { .. }) | Some(CliCommand::Deny { .. }) => {
            quiet_broken_pipes();
            let cwd = resolve_cwd(&cli)?;
            return run_inbox(command.unwrap(), &cwd, color);
        }
        Some(CliCommand::Bench { action }) => {
            return crate::bench::cli::run(action.clone(), &resolve_cwd(&cli)?, cli.model.clone()).await;
        }
        Some(CliCommand::Daemon { .. }) | Some(CliCommand::Mission { .. }) => {
            quiet_broken_pipes();
            return match command {
                Some(CliCommand::Daemon { action }) => run_daemon(action, color).await,
                Some(CliCommand::Mission { goal, mission_model, mission_mode, json }) => {
                    run_mission(&resolve_cwd(&cli)?, goal.join(" "), mission_model, mission_mode, json, color)
                }
                _ => unreachable!(),
            };
        }
        Some(CliCommand::Talk(_)) => {
            quiet_broken_pipes();
            let Some(CliCommand::Talk(args)) = command else { unreachable!() };
            return crate::talk::cli::run(args, &resolve_cwd(&cli)?, color).await;
        }
        Some(CliCommand::Trust { .. }) | Some(CliCommand::Audit { .. }) => {
            quiet_broken_pipes();
            return match command {
                Some(CliCommand::Trust { dir, revoke, list }) => run_trust(&cli, dir, revoke, list, color),
                Some(CliCommand::Audit { verify, lines, json }) => run_audit(verify, lines, json, color),
                _ => unreachable!(),
            };
        }
        Some(CliCommand::Sessions { .. }) | Some(CliCommand::Config { .. }) => {
            quiet_broken_pipes();
            let cwd = resolve_cwd(&cli)?;
            match command {
                Some(CliCommand::Sessions { action }) => run_sessions(action, &cwd, color)?,
                Some(CliCommand::Config { action }) => {
                    run_config(action.unwrap_or(ConfigAction::Show { json: false }), &cli, color)?
                }
                _ => unreachable!(),
            }
            return Ok(0);
        }
        _ => {}
    }
    // A bare `--model` (no id) asks `doctor` for the model report.
    let model_report = cli.model.as_deref() == Some("");
    if model_report {
        if !matches!(command, Some(CliCommand::Doctor { .. })) {
            return Err(anyhow!("--model needs a model id"));
        }
        cli.model = None;
    }
    let start_session = command.is_none();
    let probe_model = start_session || matches!(command, Some(CliCommand::Doctor { .. }));
    let prepared = prepare(&cli, start_session, probe_model).await?;

    if let Some(command) = command {
        return match command {
            CliCommand::Doctor { json, full, probe, reset_ledger } => {
                if model_report || probe || reset_ledger {
                    let ok = run_doctor_model(&prepared, probe, reset_ledger, json, color).await?;
                    return Ok(if ok { 0 } else { 1 });
                }
                let ok = run_doctor(&prepared, full, json, color).await?;
                Ok(if ok { 0 } else { 1 })
            }
            CliCommand::Mcp { action } => {
                match action {
                    McpAction::List { json } => run_mcp_list(&prepared, json, color).await?,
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
                    println!("  No skills found");
                    print!(
                        "{}",
                        cli_out::follow_up("Add .meccha/skills/<name>/SKILL.md, or run `meccha evolve --apply` after a session", 2, color)
                    );
                } else {
                    let rows: Vec<(String, String)> = skills
                        .iter()
                        .map(|s| {
                            (
                                s["name"].as_str().unwrap_or("").to_string(),
                                s["description"].as_str().unwrap_or("").to_string(),
                            )
                        })
                        .collect();
                    print!("{}", cli_out::title("Skills", color));
                    print!("{}", cli_out::name_list(&rows, color));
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
                    let group = |builtin: bool| -> Vec<(String, String)> {
                        agents
                            .iter()
                            .filter(|a| a["builtin"].as_bool().unwrap_or(false) == builtin)
                            .map(|a| {
                                (
                                    a["name"].as_str().unwrap_or("").to_string(),
                                    a["description"].as_str().unwrap_or("").to_string(),
                                )
                            })
                            .collect()
                    };
                    let custom = group(false);
                    if !custom.is_empty() {
                        print!("{}", cli_out::title("Custom agents", color));
                        print!("{}", cli_out::name_list(&custom, color));
                        println!();
                    }
                    print!("{}", cli_out::title("Built-in agents", color));
                    print!("{}", cli_out::name_list(&group(true), color));
                }
                Ok(0)
            }
            CliCommand::Evolve(args) => {
                run_evolve(&prepared, args, color).await?;
                Ok(0)
            }
            CliCommand::Update { .. }
            | CliCommand::Daemon { .. }
            | CliCommand::Mission { .. }
            | CliCommand::Inbox { .. }
            | CliCommand::Answer { .. }
            | CliCommand::Approve { .. }
            | CliCommand::Deny { .. }
            | CliCommand::Talk(_)
            | CliCommand::Trust { .. }
            | CliCommand::Audit { .. }
            | CliCommand::Bench { .. }
            | CliCommand::Version
            | CliCommand::Init
            | CliCommand::Sessions { .. }
            | CliCommand::Config { .. } => Ok(0),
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
        let first = (!cli.prompt.is_empty()).then(|| cli.prompt.join(" "));
        run_repl(agent, cli.verbose, color, first).await?;
        return Ok(0);
    }

    let render_opts = RenderOptions {
        format: cli.output_format,
        include_partial: cli.include_partial,
        verbose: cli.verbose,
        interactive: false,
        color: crate::render::stderr_color_enabled(cli.no_color),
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

    let argument = cli.prompt.join(" ");
    let piped = if std::io::stdin().is_terminal() {
        None
    } else {
        read_piped_stdin(!argument.trim().is_empty())?
    };
    if argument.trim().is_empty() && piped.is_none() && std::io::stdin().is_terminal() {
        return Err(anyhow!(
            "no prompt given · pass one (meccha -p \"…\"), pipe it on stdin, or drop -p for an interactive session"
        ));
    }
    let prompt = join_prompt(&argument, piped.as_deref().unwrap_or(""));
    if prompt.is_empty() {
        return Err(anyhow!("prompt is empty · pass one with meccha -p \"…\", or pipe text on stdin"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inbox_lists_what_needs_you_with_the_command_that_answers_it() {
        use crate::attention::{Item, Kind, Opt};
        let now = chrono::Utc::now();
        let question = Item {
            id: "q:3f2a9c01:Q3".into(),
            kind: Kind::Question,
            mission: "3f2a9c01aa".into(),
            agent_id: "3f2a9c01aa".into(),
            agent: "perf".into(),
            title: "Q3 Store: SQLite or Postgres".into(),
            options: vec![Opt { label: "SQLite".into(), description: String::new() }],
            local_id: "Q3".into(),
            since: (now - chrono::Duration::hours(3)).to_rfc3339(),
            critical: true,
            ..Default::default()
        };
        let held = Item {
            id: "h:a81b77:H1".into(),
            kind: Kind::Held,
            mission: "a81b7700".into(),
            agent: "release".into(),
            title: "git push origin meccha/perf".into(),
            local_id: "H1".into(),
            since: now.to_rfc3339(),
            ..Default::default()
        };
        let text = crate::viewer::lines::strip_ansi(&inbox_text(&[question, held], now, false));
        assert!(text.trim_start().starts_with("Inbox · 2 need you"), "{text}");
        assert!(text.contains("? perf     Q3 Store: SQLite or Postgres · waits for you · waiting 3h"), "{text}");
        assert!(text.contains("meccha answer 3f2a9c01 Q3 <answer>"), "{text}");
        assert!(text.contains("meccha approve a81b7700 H1 · or deny"), "{text}");
        assert!(strip(&inbox_text(&[], now, false)).contains("Nothing needs you"));
    }

    #[test]
    fn answer_and_approve_take_a_mission_only_when_two_have_the_same_id() {
        use crate::attention::{Item, Kind};
        let words = |t: &str| t.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(answer_words(&words("Q3 use SQLite")).unwrap(), (None, "Q3", "use SQLite".to_string()));
        assert_eq!(answer_words(&words("3f2a q3 2")).unwrap(), (Some("3f2a"), "q3", "2".to_string()));
        assert!(answer_words(&words("SQLite please")).unwrap_err().to_string().contains("name the question first"));
        assert!(answer_words(&words("3f2a Q3")).unwrap_err().to_string().contains("needs text"));
        let item = |kind, mission: &str, id: &str| Item { kind, mission: mission.into(), local_id: id.into(), ..Default::default() };
        let items = [item(Kind::Question, "", "Q1"), item(Kind::Question, "3f2a9c", "Q1"), item(Kind::Question, "3f2a9c", "Q2"), item(Kind::Held, "", "h3f2a9c1e")];
        assert_eq!(waiting_item(&items, Kind::Question, None, "q2").unwrap().mission, "3f2a9c");
        assert_eq!(waiting_item(&items, Kind::Question, Some("3f"), "Q1").unwrap().mission, "3f2a9c");
        let both = waiting_item(&items, Kind::Question, None, "Q1").unwrap_err().to_string();
        assert!(both.contains("2 missions have a question Q1") && both.contains("this project"), "{both}");
        assert_eq!(waiting_item(&items, Kind::Held, None, "h3f").unwrap().local_id, "h3f2a9c1e");
        assert!(waiting_item(&items, Kind::Held, None, "h9").unwrap_err().to_string().contains("meccha inbox lists"));
    }

    fn strip(text: &str) -> String {
        crate::viewer::lines::strip_ansi(text)
    }

    #[test]
    fn piped_input_follows_the_prompt_argument() {
        assert_eq!(join_prompt("review this", "diff --git a b\n"), "review this\n\ndiff --git a b");
        assert_eq!(join_prompt("", " task from stdin \n"), "task from stdin");
        assert_eq!(join_prompt("just this", "  "), "just this");
        assert_eq!(join_prompt(" ", ""), "");
    }
}

/// `a`, `a and b`, `a, b and c`.
fn join_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}
