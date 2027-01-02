//! The program: what `main` runs. It lives in the library so its async code
//! is compiled once here, not again in the binary after every edit.

use anyhow::{anyhow, Context as _, Result};

use crate::agent::{create_main_agent, estimate_tokens, Agent, AgentEvent};
use crate::cli_out;
use crate::cli::{
    Cli, CliCommand, ConfigAction, DaemonAction, EvolveArgs, McpAction, MemoryAction, SessionsAction, SetProviderArgs,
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
use crate::render::{InputFormat, OutputFormat, RenderOptions};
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
    opening: Option<crate::models::session::Opening>,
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

/// How long a one-shot run waits out a failing server by default.
const PRINT_RETRY_TIME: std::time::Duration = std::time::Duration::from_secs(600);

/// `--max-retry-time`, else `MECCHA_MAX_RETRY_TIME`, else the default;
/// `None` for no limit.
fn max_retry_time(cli: &Cli) -> Result<Option<std::time::Duration>> {
    let env = std::env::var("MECCHA_MAX_RETRY_TIME").ok().filter(|v| !v.trim().is_empty());
    match (&cli.max_retry_time, env) {
        (Some(limit), _) => Ok(limit.0),
        (None, Some(raw)) => Ok(raw.parse::<crate::cli::RetryTime>().map_err(|e| anyhow!("MECCHA_MAX_RETRY_TIME: {e}"))?.0),
        (None, None) => Ok(Some(PRINT_RETRY_TIME)),
    }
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
        .collect();
    let plugin_dirs: Vec<PathBuf> = cli
        .plugin_dirs
        .iter()
        .map(|p| resolve_user_path(&p.to_string_lossy(), &process_cwd))
        .collect();

    let mut resolved = resolve_provider(&provider_overrides(cli))?;
    crate::pace::mark("settings");
    let mut effort_now = None;
    if let Some(effort) = &cli.effort {
        let Some(level) = crate::models::Effort::parse(effort) else {
            return Err(anyhow!("--effort takes off, low, medium, high or max, not '{effort}'"));
        };
        effort_now = Some(level);
        // As a profile patch: it outranks MECCHA_EFFORT and the config file.
        // A live session may go back to those, so it is told after them.
        if !crate::live::on() {
            let mut patch = resolved.config.profile.take().filter(|p| p.is_object()).unwrap_or_else(|| json!({}));
            patch["effort"]["default"] = json!(level.as_str());
            resolved.config.profile = Some(patch);
        }
    }
    crate::render::set_key_env(resolved.config.key_env_name());
    let interactive = runs_interactive(cli);
    // The security layer: the user's own settings, the secret registry,
    // the canary and the audit log (see `security`).
    crate::security::init(&crate::config::config_dir());
    // What came into the person's settings without them: they are asked where
    // they sit, once, before any of it could count.
    if interactive && start_session && !crate::live::on() && !crate::security::daemon_guard::held_back() {
        use crate::security::agreed;
        let new = agreed::strangers(&config_dir());
        if let Some(yes) = (!new.is_empty()).then(|| agreed::ask(&config_dir(), &new, cli_out::stdout_color(cli.no_color))).flatten() {
            agreed::answer(&config_dir(), &new, yes).map_err(|e| anyhow!(e))?;
        }
    }
    let app: AppConfigFile = crate::security::agreed::app_config().unwrap_or_default();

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
    let mut options = LoadOptions {
        cwd: cwd.clone(),
        add_dirs: add_dirs.clone(),
        sources,
        settings_override: cli.settings.clone(),
        agents_json: cli.agents.clone(),
        plugin_dirs,
        mcp_configs: cli.mcp_configs.clone(),
        bare: cli.bare,
        trust: None,
    };
    crate::context::check_command_line(&mut options)?;
    // From the shell of an agent whose session asks: what the command line
    // gives beyond that session is refused, not quietly less.
    let held_back = crate::security::daemon_guard::held_back();
    if held_back {
        let more = [
            (cli.dangerously_skip_permissions || cli.permission_mode.is_some_and(|m| crate::security::daemon_guard::at_most(m) != m), "a permission mode that asks less"),
            (cli.trust_project, "--trust-project"),
            (!cli.allowed_tools.is_empty(), "--allowed-tools"),
            (!cli.mcp_configs.is_empty(), "--mcp-config"),
            (!cli.plugin_dirs.is_empty(), "--plugin-dir"),
            (!cli.add_dirs.is_empty(), "--add-dir"),
            (cli.agents.is_some(), "--agents"),
        ];
        let more: Vec<&str> = more.iter().filter(|(is, _)| *is).map(|(_, what)| *what).collect();
        if !more.is_empty() {
            crate::security::audit::record("refused-from-agent", &more.join(", "), &cwd.display().to_string(), "a session from an agent's shell");
            return Err(anyhow!("Refused: a Meccha started in the shell of a Meccha session may do no more than that session, so it takes no {}. The person can start it in their own terminal.", more.join(", no ")));
        }
    }
    // Nobody hears a live session yet: it says that the folder is restricted,
    // and `/security trust` asks.
    options.trust = decide_trust(cli, &cwd, interactive && start_session && !crate::live::on());
    if start_session && !cli.continue_session && cli.resume.is_none() {
        crate::envsnap::begin(&cwd);
    }
    if start_session {
        crate::polish::look_around(&cwd);
    }
    crate::pace::mark("security");
    let mut loaded = load_context(&options);
    crate::pace::mark("context");
    if crate::incognito::on() && interactive && !crate::live::on() {
        loaded.warnings.push(crate::incognito::LINE.to_string());
    }
    if !loaded.restricted.is_empty() {
        // The remedy names the command that works where the user is: the
        // slash command in a session, `meccha trust` (this folder) outside.
        let remedy = if interactive { "/security trust".to_string() } else { "meccha trust".to_string() };
        loaded.warnings.push(format!("Restricted folder: its {} are ignored until you trust it · {remedy}", join_list(&loaded.restricted)));
    }
    loaded.warnings.extend(app.problems());
    let remedy = if interactive { "/security settings".to_string() } else { crate::cli_out::as_typed("start meccha in a terminal to decide") };
    loaded.warnings.extend(crate::security::agreed::line(&crate::security::agreed::strangers(&config_dir()), &remedy));
    // Which subagent types only read, from their resolved definitions.
    crate::permissions::set_read_only_agents(&cwd, &loaded.agents.values().cloned().collect::<Vec<_>>());
    let model = cli
        .model
        .clone()
        .or_else(|| loaded.settings.model.clone())
        .unwrap_or_else(|| resolved.config.model.clone());
    let mut provider = ProviderClient::new(resolved.config.clone())?;
    if crate::live::on() && effort_now.is_some() {
        provider.models.set_effort(effort_now);
    }
    if start_session && !interactive && provider.retry.max_retries.is_none() {
        provider.retry.max_retry_time = max_retry_time(cli)?;
    }
    // The passive model probe (model list, server props; cached a few
    // minutes) runs while MCP servers connect, and in a session at the
    // terminal while the person already types.
    let asked = (probe_model && start_session && interactive).then(|| crate::models::session::ask(&provider, &model)).flatten();
    let (mcp, _) = tokio::join!(McpManager::connect_all(&loaded.mcp_servers, &cwd), async {
        if probe_model && !(start_session && interactive) {
            crate::models::session::probe(&provider, &model).await;
        }
    });
    let mcp = Arc::new(mcp);
    crate::pace::mark("servers");
    loaded.warnings.extend(mcp.warnings());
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
    let mode = crate::security::daemon_guard::at_most(mode);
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
    let known: Vec<&str> = crate::tools::builtin_tools().iter().map(|t| t.name.as_str()).collect();
    let rules = &loaded.settings.permissions;
    let named = rules.deny.iter().chain(&rules.ask).chain(&rules.allow).chain(&disallowed_patterns).chain(&allowed_patterns).chain(tools_patterns.iter().flatten());
    let unknown = PermissionEngine::unknown_tool_warnings(named.map(String::as_str), &known);
    loaded.warnings.extend(unknown);
    let vague = PermissionEngine::unusable_rule_warnings(loaded.settings.permissions.allow.iter().chain(&allowed_patterns).map(String::as_str));
    loaded.warnings.extend(vague);
    let permissions = Arc::new(PermissionEngine::new(
        cwd.clone(),
        add_dirs.clone(),
        mode,
        interactive,
        &loaded.settings.permissions,
        &allowed_patterns,
        &disallowed_patterns,
    ));
    permissions.start_in(mode);
    let sandbox = crate::tools::sandbox::configure(&permissions, &loaded.settings.sandbox, &cwd, &add_dirs);
    let mode = if mode == PermissionMode::Sandbox && !permissions.sandbox_available() {
        loaded.warnings.push(crate::tools::sandbox::NOT_HERE.to_string());
        permissions.start_in(PermissionMode::AcceptEdits);
        PermissionMode::AcceptEdits
    } else {
        mode
    };
    // Full autonomy is the person's own word: the flag of this run, or their
    // config file.
    let full = cli.autonomy.as_deref().map_or_else(|| crate::tools::computer::full_autonomy(&app), |said| said == "full");
    if full && start_session {
        let how = if cli.autonomy.is_some() { "for this run, on the command line" } else { "in their settings" };
        if let Err(why) = permissions.choose_full_autonomy(true, how) {
            loaded.warnings.push(why);
        }
    }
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
    crate::pace::mark("session");
    let system_prompt = build_system_prompt(&PromptContext {
        loaded: &loaded,
        cwd: &cwd,
        model: &model,
        base_system_prompt: cli.system_prompt.as_deref(),
        append_system_prompt: cli.append_system_prompt.as_deref(),
        memory_extra: hook_context.as_deref(),
    });
    let agents = loaded.agents.clone();
    let mut tool_defs = crate::tools::builtin_tool_defs();
    tool_defs.extend(mcp.tool_defs());
    let start = crate::models::session::plan(&provider, &model, explicit_max_tokens, &system_prompt, &tool_defs, &loaded.settings.tools);
    let opening = asked.map(|asked| crate::models::session::Opening::new(asked, cli.max_tokens, system_prompt, tool_defs));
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
        abilities: Default::default(),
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
        opening,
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
        // Where an agent chose it, it is for this session and no yes of the
        // person's to the folder.
        if crate::security::daemon_guard::own_agent_session().is_none() {
            let _ = trust::trust(&config, cwd);
        }
        return Some(true);
    }
    let state = trust::state(&config, cwd);
    if !state.restricted() || !can_ask {
        return None;
    }
    let color = cli_out::stdout_color(cli.no_color);
    trust::ask(&config, cwd, &state, color)
}

/// `meccha trust [DIR] [--revoke] [--list [--json]]`.
fn run_trust(cli: &Cli, dir: Option<PathBuf>, revoke: bool, list: bool, json_out: bool, color: bool) -> Result<i32> {
    use crate::security::trust;
    let config = crate::config::config_dir();
    if list {
        let store = trust::load(&config);
        if json_out {
            let folders: Vec<Value> = store.folders.iter().map(|(folder, entry)| json!({"folder": folder, "trusted_at": entry.trusted_at, "exists": Path::new(folder).is_dir()})).collect();
            cli_out::put(&format!("{}\n", json!({"folders": folders})));
            return Ok(0);
        }
        if store.folders.is_empty() {
            cli_out::put(&format!("{}\n", cli_out::muted("  No trusted folders", color)));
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
            cli_out::put(&cli_out::table(&["TRUSTED", "FOLDER"], &rows, &[false, false], color));
        }
        return Ok(0);
    }
    let dir = match dir {
        Some(dir) => resolve_user_path(&dir.to_string_lossy(), &std::env::current_dir()?),
        None => resolve_cwd(cli)?,
    };
    // Trust in a folder that is gone can still be taken back.
    if !dir.is_dir() && !revoke {
        return Err(anyhow!("{} is not a folder", dir.display()));
    }
    // Whether a folder's own settings, hooks and servers run is the user's
    // decision, not that of an agent working in it.
    crate::security::daemon_guard::refuse_from_agent("trust a folder").map_err(|e| anyhow!(e))?;
    crate::security::init(&config);
    if revoke {
        let removed = trust::revoke(&config, &dir)?;
        let line = if removed { format!("Stopped trusting {}", dir.display()) } else { format!("{} was not trusted", dir.display()) };
        cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &line, None, "", color));
        return Ok(0);
    }
    trust::trust(&config, &dir)?;
    crate::security::audit::record("trusted", "trust", &dir.display().to_string(), "");
    let files = trust::ignored_summary(&dir);
    cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &format!("Trusted {}", dir.display()), None, &format!("{} file{} of its own", files.len(), if files.len() == 1 { "" } else { "s" }), color));
    for row in trust::does_rows(&trust::does(&dir, None), theme::content_width().saturating_sub(6).max(20), color) {
        cli_out::put(&format!("    {row}\n"));
    }
    cli_out::put(&cli_out::follow_up("Its settings, hooks, MCP servers and agents load from now on · a change to them asks again", 4, color));
    Ok(0)
}

/// `meccha audit [--verify] [-n N] [--json]`.
fn run_audit(verify: bool, lines: usize, json_out: bool, color: bool) -> Result<i32> {
    use crate::security::audit;
    let dir = crate::config::config_dir().join("audit");
    if verify {
        return match audit::verify(&dir) {
            Ok(count) => {
                cli_out::put(&cli_out::check_row(cli_out::Check::Ok, "Audit log intact", None, &format!("{count} events"), color));
                Ok(0)
            }
            Err(problem) => {
                cli_out::put(&cli_out::check_row(cli_out::Check::Fail, "Audit log was changed", None, &problem, color));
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
        cli_out::put(&format!("{}\n", cli_out::muted("  No security events yet", color)));
    }
    for record in records {
        let (when, what) = audit::line(&record);
        // One line each on a terminal, whole when piped.
        let what = cli_out::layout_width().map_or(what.clone(), |w| theme::truncate_visible(&what, w.saturating_sub(18)));
        cli_out::put(&format!("  {}  {what}\n", cli_out::muted(&when, color)));
    }
    Ok(0)
}

pub(crate) fn runs_interactive(cli: &Cli) -> bool {
    let at_terminal = !cli.print
        && cli.input_format == InputFormat::Text
        && std::io::stdin().is_terminal()
        && (cli.prompt.is_empty() || std::io::stdout().is_terminal());
    at_terminal || crate::live::on()
}

fn print_json(value: &Value) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        cli_out::raw_line(&text);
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
    let cwd = meccha_sys::path::canonicalize(&raw).unwrap_or(raw);
    if !cwd.is_dir() {
        return Err(anyhow!("the folder does not exist: {}", cwd.display()));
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
        cli_out::put(if all { "  No saved sessions\n" } else { "  No saved sessions in this directory\n" });
        if !all {
            cli_out::put(&cli_out::next_step(cli_out::pick("`meccha sessions list --all` lists every directory", "Use --all to list every directory"), 2, color));
        }
        return Ok(());
    }
    if let Some(width) = cli_out::layout_width() {
        cli_out::put(&session_rows(&sessions, cwd, all, chrono::Utc::now(), width, color));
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
    cli_out::put(&cli_out::table(&headers, &rows, &right, color));
    cli_out::put(&cli_out::follow_up(&format!("Resume with `meccha -r <id>` · {} session{}", sessions.len(), if sessions.len() == 1 { "" } else { "s" }), 2, color));
    Ok(())
}

/// The sessions for a person: when, what it was about, and how it ended,
/// which tells sessions with the same title apart.
fn session_rows(sessions: &[crate::sessions::SessionInfo], cwd: &Path, all: bool, now: chrono::DateTime<chrono::Utc>, width: usize, color: bool) -> String {
    let flat = |text: &str| crate::render::sanitize(&text.split_whitespace().collect::<Vec<_>>().join(" "));
    let place = |path: &str| theme::short_path(Path::new(path));
    // What is left beside the id, the age and the gaps, shared out.
    let dir_w = if all { sessions.iter().map(|i| theme::str_width(&place(&i.cwd))).max().unwrap_or(0).min(width / 4) } else { 0 };
    let room = width.saturating_sub(2 + 8 + 3 + 6 + 3 + 1 + if all { dir_w + 3 } else { 0 });
    let title_w = sessions.iter().map(|i| theme::str_width(&flat(&i.title))).max().unwrap_or(0).min(room * 3 / 5).max(8);
    let end_w = room.saturating_sub(title_w + 3);
    let mut out = cli_out::title_with(
        &if all { "Sessions".to_string() } else { format!("Sessions · {}", cwd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| place(&cwd.display().to_string()))) },
        &theme::format_number(sessions.len()),
        width,
        color,
    );
    out.push('\n');
    let cell = |text: &str, w: usize| theme::pad_visible(&theme::truncate_visible(text, w), w);
    for info in sessions {
        let id = theme::pad_visible(&theme::truncate_visible(&short_id(&info.id), 8), 8);
        let title = if info.title.trim().is_empty() { "(untitled)".to_string() } else { flat(&info.title) };
        let end = match &info.last_reply {
            Some(reply) => cli_out::muted(&theme::truncate_visible(&crate::render::format_inline(flat(reply).trim_start_matches(['#', '>', ' ']), false), end_w), color),
            None => theme::paint_hex(theme::WARNING, &theme::truncate_visible("not finished", end_w), color),
        };
        let dir = if all { format!("{}   ", cli_out::muted(&theme::pad_visible(&theme::fit_path(&place(&info.cwd), dir_w), dir_w), color)) } else { String::new() };
        let row = format!("  {}   {}   {dir}{}   {end}", cli_out::muted(&id, color), cli_out::muted(&cell(&cli_out::age(&info.updated_at, now), 6), color), cell(&title, title_w));
        out.push_str(row.trim_end());
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&cli_out::next_step(&format!("`meccha -r {}` resumes one", sessions.first().map(|i| short_id(&i.id)).unwrap_or_default()), 2, color));
    out
}

fn latest_or(cwd: &Path, id: Option<String>) -> Result<(SessionStore, Vec<Message>)> {
    match id {
        Some(id) => open_session(cwd, &id),
        None => SessionStore::latest(cwd)?
            .ok_or_else(|| anyhow!("no saved session in this directory")),
    }
}

/// The person's yes to something that cannot be undone.
fn said_yes(question: &str, yes: bool) -> Result<bool> {
    use std::io::{BufRead as _, IsTerminal as _, Write as _};
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return Err(anyhow!("nothing was deleted: this cannot be undone. Add --yes to delete it"));
    }
    cli_out::raw(&format!("  {question} This cannot be undone. [y/N] "));
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    Ok(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// `meccha memory clear [WHAT …]`.
fn clear_memory(cwd: &Path, what: &[String], yes: bool, json: bool) -> Result<()> {
    use crate::memory::clear;
    let config = config_dir();
    // What the shell gave as one word is one.
    let line: Vec<String> = what.iter().map(|word| if word.contains(char::is_whitespace) { format!("\"{word}\"") } else { word.clone() }).collect();
    let wish = clear::Wish::of(&line.join(" "))?;
    let show = |lines: Vec<String>| lines.iter().for_each(|line| cli_out::put(&format!("  {line}\n")));
    if wish.is_empty() || !json {
        let look = clear::look(&config, cwd, None);
        if json {
            cli_out::put(&format!("{look}\n"));
            return Ok(());
        }
        show(clear::told(&look, &wish));
        if wish.is_empty() {
            cli_out::put(&format!("\n  meccha memory clear and what: {}\n", clear::WORDS));
            return Ok(());
        }
    }
    crate::security::daemon_guard::refuse_from_agent("clear the memory").map_err(anyhow::Error::msg)?;
    if !said_yes(if wish.here { "Clear this in this folder?" } else { "Clear this in every folder?" }, yes)? {
        cli_out::put("  Nothing was cleared\n");
        return Ok(());
    }
    let done = clear::run(&config, cwd, &wish, None)?;
    if json {
        cli_out::put(&format!("{}\n", done.facts(&wish)));
        return Ok(());
    }
    cli_out::put(&format!("  {}\n", done.said()));
    show(done.lines());
    Ok(())
}

/// `312 pictures, 1.2 GB`.
fn pictures_said(sum: &crate::kept::Sum) -> String {
    let size = crate::tools::human_bytes(sum.bytes);
    if sum.pictures == 1 { format!("1 picture, {size}") } else { format!("{} pictures, {size}", theme::format_number(sum.pictures)) }
}

fn run_pictures(id: Option<String>, delete: bool, yes: bool, json_out: bool, cwd: &Path, color: bool) -> Result<()> {
    let store = id.map(|id| open_session(cwd, &id)).transpose()?.map(|(store, _)| store);
    let chat = store.as_ref().map(SessionStore::files_dir);
    let mut sum = crate::kept::takes(chat.as_deref());
    if delete {
        let whose = store.as_ref().map_or("of all sessions".to_string(), |s| format!("of session {}", short_id(s.id())));
        if !said_yes(&format!("Delete the pictures {whose} ({})? Those a report in a session shows stay.", pictures_said(&sum)), yes)? {
            return Ok(());
        }
        sum = crate::kept::forget_all(chat.as_deref());
    }
    if json_out {
        let mut said = serde_json::to_value(sum)?;
        if let Some(store) = &store {
            said["id"] = json!(store.id());
            said["session_bytes"] = json!(store.size());
            said["open"] = json!(store.stands().0);
        }
        print_json(&said);
        return Ok(());
    }
    let mut line = pictures_said(&sum);
    if delete {
        line = format!("Deleted {line}");
    }
    if sum.in_use > 0 {
        line.push_str(&format!(" · {} {}", sum.in_use, if delete { "stay: a report in the session shows them, or it cannot be read" } else { "shown by a report in the session" }));
    }
    if sum.working > 0 {
        line.push_str(&format!(" · {} left out: Meccha works there now", theme::format_number(sum.working)));
    }
    if sum.shown > 0 && !delete {
        line.push_str(&format!(" · {} more are copies the desktop app shows in its chats: they go with their session", crate::tools::human_bytes(sum.shown)));
    }
    cli_out::put(&theme::status_ok(&line, color));
    Ok(())
}

fn run_sessions(action: SessionsAction, cwd: &Path, color: bool) -> Result<()> {
    // Deleting for good is the person's own.
    if matches!(action, SessionsAction::Delete { .. } | SessionsAction::Pictures { delete: true, .. }) {
        crate::security::daemon_guard::refuse_from_agent("delete a session or its pictures").map_err(|e| anyhow!(e))?;
    }
    match action {
        SessionsAction::Pictures { id, delete, yes, json } => run_pictures(id, delete, yes, json, cwd, color),
        SessionsAction::Delete { id, yes, closed, json } => {
            let (store, _) = open_session(cwd, &id)?;
            let (id, bytes, pictures) = (store.id().to_string(), store.size(), crate::kept::takes(Some(&store.files_dir())));
            let title = store.meta.title.as_deref().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
            let shows = if pictures.in_use > 0 { format!(" A report in it shows {} of the pictures.", pictures.in_use) } else { String::new() };
            let question = format!("Delete session {}{} ({}, with {})?{shows}", short_id(&id), if title.is_empty() { title } else { format!(" \"{}\"", crate::render::sanitize(&title)) }, crate::tools::human_bytes(bytes), pictures_said(&pictures));
            let untold = store.stands().1.filter(|_| !closed && !yes);
            let ask = untold.map_or(question.clone(), |why| format!("{question} It cannot be told whether another window has it open: {why}. Close it there first."));
            if !said_yes(&ask, yes)? {
                return Ok(());
            }
            store.delete(closed || untold.is_some())?;
            if json {
                print_json(&json!({"id": id, "bytes": bytes, "pictures": pictures.pictures}));
            } else {
                cli_out::put(&theme::status_ok(&format!("Deleted session {} ({})", short_id(&id), crate::tools::human_bytes(bytes)), color));
            }
            Ok(())
        }
        SessionsAction::List { json, all } => print_session_list(cwd, all, json, color),
        SessionsAction::Show { id, json, whole, helpers, helper, words } => {
            let (store, messages) = latest_or(cwd, id)?;
            if helpers || helper.is_some() || words {
                let all = crate::agent::saved_helpers(&store.files_dir(), store.id());
                if words {
                    print_json(&json!(crate::tools::tell::kept(store.id(), &store.path, &all)));
                    return Ok(());
                }
                let Some(wanted) = helper else {
                    print_json(&json!(all.iter().map(crate::live::state::told).collect::<Vec<_>>()));
                    return Ok(());
                };
                let record = all.iter().find(|record| record.id == wanted).ok_or_else(|| anyhow!("session {} had no helper {wanted}", short_id(store.id())))?;
                print_json(&crate::live::helper::session(record).0);
            } else if json {
                let messages = if whole {
                    let said = crate::sessions::whole::whole(&store.path)?;
                    let files = store.files_dir();
                    json!(said.iter().map(|one| one.to_json_in(&files)).collect::<Vec<_>>())
                } else {
                    json!(messages)
                };
                print_json(&json!({"meta": store.meta, "messages": messages}));
            } else {
                cli_out::raw(&export_markdown(&messages, Some(&store.meta)));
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
            let shown = theme::display_path(&path.display().to_string(), cwd);
            // The path stays in one piece, so it can be copied.
            let ok = theme::paint_hex(theme::SUCCESS, theme::glyph::CHECK, color);
            let to = cli_out::pick("\n    ", " to ");
            cli_out::put(&format!("  {ok} Exported session {}{to}{shown}\n", short_id(store.id())));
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
            cli_out::raw_line(&config_file().display().to_string());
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
                cli_out::put(&theme::status_warn(&format!("{err:#}"), color));
                cli_out::put("\n");
            }
            cli_out::put(&format!("  {}  {}\n",
                theme::paint_bold(theme::TEXT, "Provider", color),
                cli_out::muted(source_label(&resolved.source), color)
            ));
            // The same words as `doctor`: "no API key" is not "none".
            let mut rows = provider_rows(&provider);
            if let Some(row) = rows.iter_mut().find(|(key, _)| *key == "auth") {
                row.1 = crate::setup::auth_status(&resolved.config, &resolved.source).1;
            }
            cli_out::put(&theme::kv_rows(&rows, color));
            if let Some(problem) = crate::setup::provider_problem(&resolved.config, &resolved.source) {
                if cli_out::layout_width().is_some() {
                    cli_out::put(&format!("{}{}", theme::status_warn(&problem.summary(), color), cli_out::next_step(&problem.next_step(), 4, color)));
                } else {
                    cli_out::put(&theme::status_warn(&format!("{} · {}", problem.summary(), problem.next_step()), color));
                }
            }
            cli_out::put("\n");
            cli_out::put(&cli_out::title("Defaults", color));
            let default = |v: Option<String>, d: &str| {
                v.unwrap_or_else(|| {
                    if d == "default" {
                        d.to_string()
                    } else {
                        format!("{d} {}", cli_out::muted("(default)", color))
                    }
                })
            };
            cli_out::put(&theme::kv_rows(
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
                ));
            cli_out::put("\n");
            cli_out::put(&format!("  {}  {}\n",
                cli_out::muted("Config file", color),
                fit_for_kv(&theme::short_path(&config_file()))
            ));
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
    cli_out::put(&theme::status_ok(&format!("Saved provider to {}", theme::short_path(&config_file())), color));
    if let Some(provider) = &app.provider {
        let saved = format!("{} · {} · {}", provider.protocol, provider.base_url, provider.model);
        if cli_out::layout_width().is_some() {
            cli_out::put(&cli_out::follow_up(&saved, 4, color));
        } else {
            cli_out::put(&cli_out::follow_up(&format!("{saved} · check it with `meccha doctor`"), 4, color));
        }
    }
    if forgot_key {
        cli_out::put(&format!("{}\n", cli_out::muted("    No key goes to this server: the one configured before was for another. Set its own with --api-key-env <VAR>", color)));
    }
    if cli_out::layout_width().is_some() {
        cli_out::put(&cli_out::next_step("Check it with `meccha doctor`", 4, color));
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
    // Laid out for a person, or the lines a pipe has always had.
    let person = cli_out::layout_width().filter(|_| !json_out);
    // What to do about a failure, said last.
    let mut next: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = runtime.loaded.warnings.clone();
    let mut model_list_ok = false;
    let mut models: Vec<crate::provider::ModelInfo> = Vec::new();
    let mut server_version: Option<String> = None;
    let mut model_error: Option<String> = None;
    let started = Instant::now();

    if person.is_some() {
        let version = format!("Meccha {VERSION} · {}/{}", std::env::consts::OS, std::env::consts::ARCH);
        cli_out::put(&format!("  {}  {}\n\n", theme::paint_bold(theme::TEXT, "Doctor", color), cli_out::muted(&version, color)));
    } else if !json_out {
        cli_out::put(&format!("  {} {}\n",
            theme::paint_bold(theme::TEXT, "Doctor", color),
            cli_out::muted(&format!("· Meccha v{VERSION} · {}/{}", std::env::consts::OS, std::env::consts::ARCH), color)
        ));
        cli_out::put("\n");
        let small = runtime.small_model.as_deref().filter(|s| *s != runtime.model);
        let model = match small {
            Some(small) => format!("{} {}", runtime.model, cli_out::muted(&format!("· small {small}"), color)),
            None => crate::setup::shown_model(&runtime.model).unwrap_or("not set").to_string(),
        };
        cli_out::put(&theme::kv_rows(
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
            ));
        cli_out::put("\n");
    }

    let mut passed = 0usize;
    let mut failed = 0usize;
    // `shown` is the detail for a person, who has no list of settings above.
    let mut row = |state: cli_out::Check, label: &str, ms: Option<u64>, detail: &str, shown: &str| {
        match state {
            cli_out::Check::Ok => passed += 1,
            cli_out::Check::Fail => failed += 1,
            _ => {}
        }
        match person {
            Some(width) => cli_out::put(&doctor_line(state, label, ms, shown, width, color)),
            None if !json_out => cli_out::put(&cli_out::check_row(state, label, ms, detail, color)),
            None => {}
        }
    };
    let model_shown = |tail: &str| {
        let small = runtime.small_model.as_deref().filter(|s| *s != runtime.model).map(|s| format!(" · small {s}")).unwrap_or_default();
        format!("{}{small}{tail}", crate::setup::shown_model(&runtime.model).unwrap_or("not set"))
    };
    let address = provider.config.base_url.split_once("://").map_or(provider.config.base_url.as_str(), |(_, rest)| rest);
    let provider_shown = format!("{} · {address} · {}", provider.config.protocol, crate::setup::auth_status(&provider.config, &prepared.resolved.source).1);

    // Config file parses
    let config_error = load_app_config().err().map(|e| format!("{e:#}"));
    if let Some(err) = &config_error {
        row(cli_out::Check::Warn, "Config file", None, "could not be parsed; using defaults", "could not be parsed; using defaults");
        if !json_out {
            cli_out::put(&cli_out::check_detail(err, true, color));
        }
    }

    // A provider that cannot work (nothing configured, no key for a hosted
    // API) fails here with the next step, before any network round trip.
    let problem = crate::setup::provider_problem(&provider.config, &prepared.resolved.source);
    if let Some(problem) = &problem {
        row(cli_out::Check::Fail, "Provider", None, &problem.summary(), &problem.summary());
        if person.is_some() {
            next.push(crate::render::capitalize(&problem.next_step()));
        } else if !json_out {
            cli_out::put(&cli_out::check_detail(&problem.next_step(), false, color));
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
            let server = if detail.is_empty() { String::new() } else { format!(" · {detail}") };
            row(cli_out::Check::Ok, "Provider reachable", Some(list_ms), &detail, &format!("{provider_shown}{server}"));
            if !models.is_empty() {
                let listed = models.iter().any(|m| m.id == runtime.model);
                let names: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
                if listed {
                    let info = models.iter().find(|m| m.id == runtime.model);
                    let detail = match info.and_then(|m| m.context_window) {
                        Some(ctx) => format!("{} · {} context", runtime.model, theme::format_tokens(ctx as usize)),
                        None => runtime.model.clone(),
                    };
                    let context = info.and_then(|m| m.context_window).map(|ctx| format!(" · {} context", theme::format_tokens(ctx as usize))).unwrap_or_default();
                    row(cli_out::Check::Ok, "Model available", None, &detail, &model_shown(&context));
                } else {
                    row(cli_out::Check::Warn, "Model available", None, &format!("'{}' is not listed", runtime.model), &model_shown(" · not in the provider's list"));
                    if !json_out {
                        cli_out::put(&cli_out::check_detail(&format!("Provider lists: {}", names.join(", ")), false, color));
                    }
                }
            } else if person.is_some() {
                cli_out::put(&doctor_line(cli_out::Check::Info, "Model available", None, &model_shown(""), theme::content_width(), color));
            }
        } else {
            let raw = model_error.clone().unwrap_or_default();
            row(cli_out::Check::Fail, "Provider reachable", Some(list_ms), "", &provider_shown);
            if !json_out {
                cli_out::put(&cli_out::check_detail(&crate::render::friendly_error(&raw), true, color));
                let hint = crate::setup::provider_hint(&raw, &prepared.resolved.source, &prepared.resolved.config);
                if person.is_some() {
                    next.push(hint.split_once(":\n").map(|(what, command)| format!("{what} `{command}`")).unwrap_or(hint));
                } else {
                    cli_out::put(&cli_out::check_detail(&hint, false, color));
                }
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
            row(cli_out::Check::Ok, "Chat completion", Some(chat_ms), "", "answers");
        } else {
            row(cli_out::Check::Fail, "Chat completion", Some(chat_ms), "", "");
            if let (Some((msg, _)), false) = (&chat_problem, json_out) {
                cli_out::put(&cli_out::check_detail(msg, true, color));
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
            row(cli_out::Check::Ok, "Tool call", Some(tool_ms), "ping(7)", "ping(7)");
        } else {
            row(cli_out::Check::Fail, "Tool call", Some(tool_ms), "", "");
            if let (Some(msg), false) = (&tool_problem, json_out) {
                cli_out::put(&cli_out::check_detail(msg, true, color));
                cli_out::put(&cli_out::check_detail("Meccha needs tool calls to read, edit, and run commands; try another model", false, color));
            }
        }
    }
    for warning in &runtime.mcp.warnings() {
        if !warnings.contains(warning) {
            warnings.push(warning.clone());
        }
    }
    let mcp_statuses = runtime.mcp.statuses();
    let mcp_ok = runtime.mcp.warnings().is_empty();
    for status in &mcp_statuses {
        let good = status.error.is_none();
        let detail = format!("{} tool{}", status.tools, if status.tools == 1 { "" } else { "s" });
        row(
            if good { cli_out::Check::Ok } else { cli_out::Check::Fail },
            &format!("MCP {}", status.name),
            None,
            &if good { detail.clone() } else { "not connected".to_string() },
            &if good { detail } else { "not connected".to_string() },
        );
        if let (Some(err), false) = (&status.error, json_out) {
            cli_out::put(&cli_out::check_detail(err, true, color));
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
    let permissions = format!("{} · auto-review {}", runtime.permissions.current_mode(), if runtime.auto_verify { "on" } else { "off" });
    if let Some(width) = person {
        let line = |label: &str, detail: &str| cli_out::put(&doctor_line(cli_out::Check::Ok, label, None, detail, width, color));
        line("Permissions", &permissions);
        line("Context", &context);
        let source = if prepared.resolved.source == "config" { String::new() } else { format!(" · provider {}", source_label(&prepared.resolved.source)) };
        if config_error.is_none() {
            line("Config", &format!("{}{source}", fit_for_kv(&theme::short_path(&config_file()))));
        }
        line("Folder", &fit_for_kv(&theme::short_path(&runtime.cwd)));
    } else {
        cli_out::put(&cli_out::check_row(cli_out::Check::Info, "Context", None, &context, color));
        cli_out::put(&cli_out::check_row(cli_out::Check::Info, "Permissions", None, &permissions, color));
    }
    for warning in &warnings {
        let already_shown = mcp_failure(warning).is_some()
            || mcp_statuses.iter().any(|s| s.error.as_deref().map(|e| warning.contains(e)).unwrap_or(false));
        if !already_shown {
            cli_out::put(&theme::status_warn(warning, color));
        }
    }
    cli_out::put("\n");
    let took = theme::format_duration(total_ms);
    if person.is_some() {
        if ok {
            cli_out::put(&format!("  {}\n", theme::paint_bold(theme::SUCCESS, "Ready", color)));
            if !full {
                next.push("`meccha doctor --full` also tests chat and tool calls".to_string());
            }
        } else {
            let failed = format!("{} failed", plural(failed.max(1), "check"));
            cli_out::put(&format!("  {}  {}\n", theme::paint_bold(theme::ERROR, "Not ready", color), cli_out::muted(&failed, color)));
        }
        for step in &next {
            cli_out::put(&cli_out::next_step(step, 4, color));
        }
    } else if ok {
        let ready = format!("Ready {}", cli_out::muted(&format!("· {} passed · {took}", plural(passed, "check")), color));
        cli_out::put(&theme::status_ok(&ready, color));
        if !full {
            cli_out::put(&cli_out::follow_up("Run `meccha doctor --full` to also test chat and tool calls", 4, color));
        }
    } else {
        cli_out::put(&theme::status_err(&format!("Not ready · {} failed", plural(failed.max(1), "check")), color));
    }
    Ok(ok)
}

/// A doctor row for a person: a short label, then what was found.
fn doctor_line(state: cli_out::Check, label: &str, ms: Option<u64>, detail: &str, width: usize, color: bool) -> String {
    let label = match label {
        "Provider reachable" => "Provider",
        "Model available" => "Model",
        "Chat completion" => "Chat",
        "Config file" => "Config",
        other => other,
    };
    cli_out::check_line(state, label, 11, detail, ms, width, color)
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
            cli_out::put(&format!("  {}\n", cli_out::muted(&format!("Forgot {removed} ledger file{} for {}", if removed == 1 { "" } else { "s" }, runtime.model), color)));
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
    cli_out::put(&format!("  {} {}\n",
        theme::paint_bold(theme::TEXT, "Model", color),
        cli_out::muted(&format!("· {} · {}", runtime.model, provider.endpoint()), color)
    ));
    cli_out::put("\n");
    let shown: Vec<(&str, String)> = rows.iter().map(|(k, v)| (*k, v.clone())).collect();
    cli_out::put(&cli_out::kv_rows(&shown, color));
    if !findings.is_empty() {
        cli_out::put("\n");
        let name_w = findings.iter().map(|f| theme::str_width(f.name)).max().unwrap_or(0);
        for finding in &findings {
            let state = if finding.ok { cli_out::Check::Ok } else { cli_out::Check::Warn };
            cli_out::put(&match cli_out::layout_width() {
                Some(width) => cli_out::check_line(state, finding.name, name_w, &finding.detail, None, width, color),
                None => cli_out::check_row(state, finding.name, None, &finding.detail, color),
            });
        }
    } else if !probe {
        cli_out::put("\n");
        cli_out::put(&cli_out::next_step("Run `meccha doctor --model --probe` to also test parallel calls, reasoning and escapes live", 4, color));
    }
    Ok(ok)
}

/// `meccha plugin`: needs no model, so it works before one is set up.
async fn run_plugin(act: crate::plugins::Act, cwd: &Path, color: bool) -> Result<i32> {
    use std::io::{BufRead as _, IsTerminal as _, Write as _};
    let ask = |title: &str, runs: &[String]| {
        if !std::io::stdin().is_terminal() {
            return false;
        }
        cli_out::put(&format!("  {title}:\n"));
        for run in runs {
            cli_out::put(&format!("    {}\n", cli_out::muted(run, color)));
        }
        cli_out::raw("  Install it? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    };
    let (listing, adding) = (act == crate::plugins::Act::List, matches!(act, crate::plugins::Act::Add { yes: false, .. }));
    // A question and a moving line do not share the screen.
    let spinner = (!adding).then(|| cli_out::Spinner::start("Working", color && std::io::stdout().is_terminal()));
    let change = crate::security::agreed::Change::of_plugins(&config_dir());
    let done = crate::plugins::act(&config_dir(), cwd, act, &ask).await;
    drop(spinner);
    if done.is_ok() {
        change.done(&config_dir());
    }
    let done = done.map_err(|why| anyhow!("{why}{}", if why.contains("By itself it would start") { "\nAdd --yes to install it" } else { "" }))?;
    if done.rows.is_empty() {
        cli_out::put(&theme::status_ok(&done.title, color));
    } else {
        cli_out::put(&cli_out::title(&done.title, color));
        let rows: Vec<(String, String)> = done.rows.into_iter().map(|(name, fact, about)| (name, if fact.is_empty() { about } else { format!("{fact} · {about}") })).collect();
        cli_out::put(&cli_out::name_list(&rows, color));
    }
    for note in &done.notes {
        cli_out::put(&cli_out::next_step(note, 2, color));
    }
    if listing {
        cli_out::put(&cli_out::next_step("`meccha plugin search` shows what there is", 2, color));
    }
    Ok(0)
}

async fn run_mcp_list(prepared: &Prepared, json_out: bool, color: bool) -> Result<()> {
    let statuses = prepared.runtime.mcp.statuses();
    let tool_defs = prepared.runtime.mcp.tool_defs();
    let tools: Vec<Value> = tool_defs
        .iter()
        .map(|tool| json!({"name": tool.name, "description": tool.description}))
        .collect();
    if json_out {
        print_json(&json!({"servers": statuses, "tools": tools, "warnings": prepared.runtime.mcp.warnings()}));
        return Ok(());
    }
    if statuses.is_empty() {
        cli_out::put("  No MCP servers configured\n");
        let global = theme::short_path(&config_dir().join("mcp.json"));
        cli_out::put(&cli_out::next_step(&format!("Add servers to .meccha/mcp.json or {global}, or pass --mcp-config <FILE>"), 2, color));
    }
    for (i, status) in statuses.iter().enumerate() {
        if i > 0 {
            cli_out::put("\n");
        }
        let count = format!("{} tool{}", status.tools, if status.tools == 1 { "" } else { "s" });
        let line = format!("{} {}", theme::paint_bold(theme::TEXT, &status.name, color), cli_out::muted(&format!("· {count}"), color));
        match &status.error {
            None => cli_out::put(&theme::status_ok(&line, color)),
            Some(err) => {
                cli_out::put(&theme::status_err(&format!("{} {}", status.name, cli_out::muted("· not connected", color)), color));
                cli_out::put(&cli_out::check_detail(err, true, color));
            }
        }
        let prefix = format!("mcp__{}__", status.name);
        let tag = format!("[MCP server: {}] ", status.name);
        let rows: Vec<(String, String)> = tool_defs
            .iter()
            .filter(|t| t.name.starts_with(&prefix))
            .map(|t| (t.name.trim_start_matches(&prefix).to_string(), t.description.trim_start_matches(&tag).to_string()))
            .collect();
        cli_out::put(&cli_out::name_list(&rows, color));
    }
    for warning in &prepared.runtime.mcp.warnings() {
        if mcp_failure(warning).is_none() {
            cli_out::warn(warning);
        }
    }
    Ok(())
}

fn run_init(cwd: &Path, color: bool) -> Result<()> {
    let path = cwd.join("MECCHA.md");
    if path.exists() {
        cli_out::put(&format!("  {} MECCHA.md already exists (left unchanged)\n", cli_out::muted(theme::glyph::DOT, color)));
        return Ok(());
    }
    let content = "# Project guide for Meccha\n\n## Overview\nDescribe what this project does and who uses it.\n\n## Architecture\n- Key directories:\n- Important modules:\n\n## Commands\n- Build:\n- Test:\n- Lint / format:\n\n## Conventions\n- Style and naming rules:\n- Generated files that must not be edited:\n\n## Gotchas\n- Environment or setup constraints:\n";
    std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    cli_out::put(&theme::status_ok("Created MECCHA.md", color));
    cli_out::put(&cli_out::next_step("Fill it in, or run /init inside Meccha for an AI-written guide", 4, color));
    Ok(())
}

async fn run_evolve(prepared: &Prepared, args: EvolveArgs, color: bool) -> Result<()> {
    let cwd = &prepared.runtime.cwd;
    if let Some(lesson) = args.lesson {
        // A lesson is followed as the user's own words.
        crate::security::daemon_guard::refuse_from_agent("record a lesson").map_err(|e| anyhow!(e))?;
        let entry = record_lesson(cwd, &lesson)?;
        cli_out::put(&theme::status_ok(&format!("Lesson recorded: {}", entry.lesson), color));
        cli_out::put(&cli_out::follow_up("Loads into project memory in future sessions", 4, color));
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
        cli_out::put(&theme::status_ok(
                &format!("Proposed skill {name} in {} {}", theme::display_path(&path.display().to_string(), cwd), cli_out::muted(&format!("· {took}"), color)),
                color
            ));
        cli_out::put(&cli_out::next_step(&format!("Adopt it with /memory adopt {name} (it rests on {})", evidence.join(", ")), 4, color));
    } else {
        cli_out::put(&theme::status_ok(&format!("Proposed skill {name} {}", cli_out::muted(&format!("· {took}"), color)), color));
        cli_out::put(&cli_out::rule(color));
        let wrap_at = cli_out::layout_width().map(|w| w.saturating_sub(3).max(20));
        for line in markdown.trim_end().lines() {
            match wrap_at {
                Some(width) if theme::str_width(line) > width => {
                    for part in theme::wrap_plain(line, width) {
                        cli_out::put(&format!("  {part}\n"));
                    }
                }
                _ => cli_out::put(&format!("  {line}\n")),
            }
        }
        cli_out::put(&cli_out::rule(color));
        cli_out::put(&cli_out::next_step(&format!("Preview only · re-run with `--name {name} --apply` to propose it (then /memory adopt {name})"), 2, color));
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
                    cli_out::put(&format!("  Downloading {asset}{size}\n"));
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
                cli_out::put(&theme::status_warn(&format!("{asset} can't be used here: {reason}; trying the next build"), color));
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
            cli_out::put(&theme::status_ok(&format!("meccha {current} is already the latest release"), color));
            Ok(0)
        }
        Ok(Outcome::Ahead { current, latest }) => {
            cli_out::put(&theme::status_ok(&format!("meccha {current} is newer than the latest release ({latest}); nothing to update"), color));
            Ok(0)
        }
        Ok(Outcome::Installed { from, to, installed, .. }) => {
            let change = format!("Updated meccha {from} {} {to}", theme::glyph::ARROW);
            cli_out::put(&theme::status_ok(&format!("{change} {took} {}", cli_out::muted(&fit_for_kv(&theme::short_path(&installed)), color)), color));
            Ok(0)
        }
        Err(err) => {
            let failed = matches!(&err, UpdateError::Failed(_));
            let what = if failed { format!("Update failed: {err}") } else { err.to_string() };
            let next = if failed { "Try again, or build from source with `meccha update --source`" } else { "Build from source with `meccha update --source`" };
            if std::io::stderr().is_terminal() {
                cli_out::put_err(&cli_out::error_text(&what, &[], Some(next), theme::content_width(), crate::render::stderr_color_enabled(no_color)));
            } else {
                let text = if failed { what } else { format!("{what} · build from source with `meccha update --source`") };
                cli_out::put_err(&theme::status_err(&text, false));
            }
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
    cli_out::put(&theme::status_note(&format!("Building meccha from {}{checkout}", theme::short_path(&src)), color));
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
    cli_out::put(&theme::status_ok(&format!("Built in {}", theme::format_duration(t.elapsed().as_millis() as u64)), color));
    let installed = crate::update::installed_binary()?;
    let new_version = crate::update::probe_version(&built).await.unwrap_or_else(|_| "?".to_string());
    if meccha_sys::path::canonicalize(&built).unwrap_or_else(|_| built.clone()) == installed {
        cli_out::put(&theme::status_ok(&format!("meccha {new_version} is running from the build output {}", cli_out::muted(&theme::short_path(&built), color)), color));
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
    cli_out::put(&theme::status_ok(&format!("{change} {}", cli_out::muted(&fit_for_kv(&theme::short_path(&installed)), color)), color));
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

/// A mission's status, amber when it waits on the user.
fn mission_status(mission: &Value, color: bool) -> String {
    let status = mission["status"].as_str().unwrap_or("");
    let waits = status == "needs you" || mission["attention"].is_string() || mission["held"].as_u64().unwrap_or(0) > 0;
    if waits { theme::paint_hex(theme::WARNING, status, color) } else { status.to_string() }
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
        if cli_out::layout_width().is_some() {
            out.push_str(&cli_out::next_step("No missions · start one with `meccha mission \"<goal>\"`", 2, color));
        } else {
            out.push_str("  No missions · start one with `meccha mission \"<goal>\"`\n");
        }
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
                let held = format!("{} held for you", m["held"]);
                detail = if detail.is_empty() { held } else { format!("{held} · {detail}") };
            }
            if let Some(now) = m["now"].as_str().filter(|n| !n.is_empty()) {
                detail = if detail.is_empty() { now.to_string() } else { format!("{detail} · {now}") };
            }
            vec![
                m["id"].as_str().unwrap_or("").chars().take(8).collect(),
                mission_status(m, color),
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
        [] => Ok(prefix.to_string()), // an agent inside one, or the daemon says it is unknown
        _ => Err(cli_out::error_next(format!("'{prefix}' matches {} missions", matches.len()), "give more of the id")),
    }
}

fn resume_hint(id: &str) -> String {
    let id: String = id.chars().take(8).collect();
    cli_out::pick(format!("`meccha daemon resume {id}` continues it"), format!("meccha daemon resume {id} continues it"))
}

async fn run_daemon(action: DaemonAction, color: bool) -> Result<i32> {
    use crate::daemon::client;
    let state_dir = crate::daemon::state_dir();
    let not_running = || anyhow!("the daemon is not running");
    match action {
        DaemonAction::Serve => crate::daemon::server::serve().await,
        DaemonAction::Supervise => client::supervise().await,
        DaemonAction::Start { waiting } => {
            if waiting && !client::wants_back(&state_dir) {
                return Ok(0);
            }
            let (_, started) = tokio::task::spawn_blocking(move || client::start(&state_dir)).await??;
            let line = if started { "Daemon started" } else { "Daemon already running" };
            cli_out::put(&cli_out::check_row(cli_out::Check::Ok, line, None, "", color));
            cli_out::put(&cli_out::next_step(cli_out::pick("`meccha daemon status` shows it; it keeps running after this terminal closes", "It keeps running after this terminal closes · meccha daemon status"), 4, color));
            Ok(0)
        }
        DaemonAction::AtLogin { set, json } => {
            use crate::daemon::login;
            let done = set.as_deref().map_or(Ok(()), |set| login::set(set == "on"));
            if json {
                // `null`: this system has no such moment.
                print_json(&json!({"at_login": login::is_on(), "problem": done.as_ref().err()}));
                return Ok(i32::from(done.is_err()));
            }
            done.map_err(|why| anyhow!(why))?;
            let on = login::is_on().unwrap_or(false);
            let line = if on { "Background missions go on after the computer was started again" } else { "Nothing of Meccha starts with the computer" };
            cli_out::put(&cli_out::check_row(if on { cli_out::Check::Ok } else { cli_out::Check::Info }, line, None, "", color));
            cli_out::put(&cli_out::next_step(if on { "`meccha daemon at-login off` takes it back" } else { "`meccha daemon at-login on` lets background missions go on by themselves" }, 4, color));
            Ok(0)
        }
        DaemonAction::Stop => {
            let _ = client::stay_away(&state_dir);
            if tokio::task::spawn_blocking(move || client::stop(&state_dir)).await?? {
                cli_out::put(&cli_out::check_row(cli_out::Check::Ok, "Daemon stopped", None, "", color));
                cli_out::put(&cli_out::follow_up("Running missions resume when it starts again", 4, color));
            } else {
                cli_out::put(&cli_out::check_row(cli_out::Check::Info, "The daemon was not running", None, "", color));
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
                    cli_out::put(&cli_out::check_row(cli_out::Check::Info, "Daemon not running", None, "", color));
                    cli_out::put(&cli_out::next_step("Start it with `meccha daemon start`", 4, color));
                    return Ok(1);
                }
            };
            if json {
                print_json(&status);
            } else {
                cli_out::put(&daemon_status_text(&status, color));
            }
            Ok(0)
        }
        DaemonAction::Steer { id, text } => {
            let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
            client::steer(&state_dir, &id, &text.join(" "))?;
            cli_out::put(&cli_out::check_row(cli_out::Check::Ok, "Sent", None, &id.chars().take(8).collect::<String>(), color));
            Ok(0)
        }
        DaemonAction::Cancel { id } => {
            let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
            client::stop_agent(&state_dir, &id)?;
            cli_out::put(&cli_out::check_row(cli_out::Check::Ok, "Mission stopped", None, &id.chars().take(8).collect::<String>(), color));
            Ok(0)
        }
        DaemonAction::Resume { id } if id == "all" => {
            let count = client::all_missions(&state_dir, false).map_err(|_| not_running())?;
            let line = if count == 0 { "Nothing was paused".to_string() } else { format!("Resumed {count} mission{}", if count == 1 { "" } else { "s" }) };
            cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &line, None, "", color));
            Ok(0)
        }
        DaemonAction::Resume { id } => {
            let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
            client::request(&state_dir, &json!({"op": "resume", "id": id}))?;
            cli_out::put(&cli_out::check_row(cli_out::Check::Ok, "Mission resumed", None, &id.chars().take(8).collect::<String>(), color));
            Ok(0)
        }
        // `freeze` is `pause` for every mission, under the name people reach
        // for in a hurry.
        DaemonAction::Freeze => Box::pin(run_daemon(DaemonAction::Pause { id: None }, color)).await,
        DaemonAction::Pause { id } => match id.filter(|id| id != "all") {
            None => {
                let count = client::all_missions(&state_dir, true).map_err(|_| not_running())?;
                let line = if count == 0 { "Nothing to pause".to_string() } else { format!("Paused {count} mission{}", if count == 1 { "" } else { "s" }) };
                cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &line, None, "", color));
                if count > 0 {
                    cli_out::put(&cli_out::next_step(cli_out::pick("`meccha daemon resume all` continues them", "meccha daemon resume all continues them"), 4, color));
                }
                Ok(0)
            }
            Some(id) => {
                let id = resolve_mission_id(&state_dir, &id).map_err(|e| if client::running(&state_dir) { e } else { not_running() })?;
                client::request(&state_dir, &json!({"op": "pause", "id": id}))?;
                cli_out::put(&cli_out::check_row(cli_out::Check::Ok, "Mission paused", None, &id.chars().take(8).collect::<String>(), color));
                cli_out::put(&cli_out::next_step(&resume_hint(&id), 4, color));
                Ok(0)
            }
        },
    }
}

fn run_mission(cwd: &Path, goal: String, model: Option<String>, mode: Option<PermissionMode>, autonomy: Option<bool>, allow_commands: bool, json_out: bool, color: bool) -> Result<i32> {
    use crate::daemon::client;
    if goal.trim().is_empty() {
        return Err(anyhow!("say what the mission is for: meccha mission \"port the renderer to wgpu\""));
    }
    if allow_commands {
        crate::security::daemon_guard::refuse_from_agent("allow a mission's commands").map_err(|e| anyhow!(e))?;
    }
    let full = autonomy == Some(true);
    if full {
        crate::security::daemon_guard::refuse_from_agent("switch on full autonomy").map_err(|e| anyhow!(e))?;
    }
    let state_dir = crate::daemon::state_dir();
    // Asked once, before anything starts; a script says it with the flag.
    let asks = !allow_commands && !full && crate::interactive::allow::worth_asking(mode.unwrap_or_else(crate::daemon::DaemonConfig::configured_mode));
    let here = asks && !json_out && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() && crate::security::daemon_guard::own_agent_session().is_none();
    let allow_commands = allow_commands || here && crate::interactive::allow::ask_commands(color).unwrap_or(false);
    let (_, started) = client::start(&state_dir)?;
    let spec = crate::daemon::mission::MissionSpec { goal, cwd: cwd.to_path_buf(), model, permission_mode: mode, ledger: true, allow_commands, full_autonomy: autonomy };
    // Bypass or full autonomy through the socket needs the user's say (U13): a one-time
    // token, minted only here at their own terminal, never from inside a
    // Meccha session's shell.
    let token = ((full || mode == Some(PermissionMode::BypassPermissions)) && std::io::stdin().is_terminal() && crate::security::daemon_guard::own_agent_session().is_none())
        .then(|| crate::security::daemon_guard::mint_token(&state_dir))
        .flatten();
    let mission = client::submit_with_token(&state_dir, &spec, token.as_deref())?;
    if json_out {
        print_json(&mission);
        return Ok(0);
    }
    let id: String = mission["id"].as_str().unwrap_or("").chars().take(8).collect();
    let detail = if started { "daemon started" } else { "" };
    cli_out::put(&cli_out::check_row(cli_out::Check::Ok, &format!("Mission {id} started"), None, detail, color));
    let waits = match (asks, allow_commands) {
        _ if full => "Nothing asks and nothing waits · what is left for you is named at the end",
        (false, false) => "Pushes, deploys and messages wait for you",
        (_, true) => "Commands in this project run without asking · pushes, deploys and messages wait for you",
        (true, false) => "Commands wait for you, tests and builds too · meccha inbox shows them · --allow-commands lets them run",
    };
    let users_bypass = mode.unwrap_or_else(crate::daemon::DaemonConfig::configured_mode) == PermissionMode::BypassPermissions;
    if !users_bypass {
        cli_out::put(&cli_out::follow_up(waits, 4, color));
    }
    cli_out::put(&cli_out::next_step(
        cli_out::pick("`meccha` here to watch and steer it, or `meccha daemon status`; it runs unattended", "Runs unattended · watch and steer it in `meccha` · meccha daemon status"),
        4,
        color,
    ));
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
                let names: Vec<String> = agent.runtime.kinds().into_keys().collect();
                anyhow!(
                    "unknown --agent '{}'. Available agents: {}",
                    name,
                    names.join(", ")
                )
            })?;
        let (allowed, at_hand) = def.limits();
        if allowed.is_some() {
            agent.allowed_tools = allowed;
        }
        agent.at_hand = at_hand;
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
    crate::tools::computer::forget(&agent.session_id);
    crate::pilot::order::let_go(&agent.session_id);
    crate::tools::record::chat_over(&agent.session_id).await;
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
        cli_out::note_as(message, &format!("{message}\n"));
    }
    if verbose {
        for warning in &outcome.warnings {
            cli_out::warn_as(&format!("Hook warning: {warning}"), &format!("Hook warning: {warning}\n"));
        }
    }
}

/// How long a prompt argument waits for piped stdin to start (or close)
/// before running without it: a parent that leaves stdin open but never
/// writes (an IDE, a job runner) must not hang the run.
const STDIN_WAIT_MS: i32 = 3000;

/// Read piped stdin. Alone it is the prompt, so it is read to the end; next to
/// a prompt argument it is context, read only if it starts within
/// [`STDIN_WAIT_MS`].
fn read_piped_stdin(have_argument: bool) -> Result<Option<String>> {
    if have_argument && meccha_sys::term::wait(STDIN_WAIT_MS) == meccha_sys::term::Ready::No {
        let text = format!("stdin sent nothing in {}s; running without it", STDIN_WAIT_MS / 1000);
        cli_out::warn_as(&crate::render::capitalize(&text), &format!("meccha: {text}\n"));
        return Ok(None);
    }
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


/// The daemon itself and its supervisor: they write to what missions start
/// (tools, MCP servers, hooks), and one of those closing early must not end
/// every mission.
fn runs_missions(command: Option<&CliCommand>) -> bool {
    matches!(command, Some(CliCommand::Daemon { action: DaemonAction::Serve | DaemonAction::Supervise }))
}

/// Restore the default SIGPIPE behavior so `meccha sessions list | head`
/// exits quietly instead of panicking. Only for commands that never write to
/// child-process pipes (MCP servers, hooks, tools), where SIG_DFL would kill
/// the process instead of surfacing EPIPE.
fn quiet_broken_pipes() {
    meccha_sys::term::die_on_broken_pipe();
}

/// `✗ message`, indented causes, and the next step when one is known.
fn print_error(err: &anyhow::Error, no_color: bool) {
    let color = crate::render::stderr_color_enabled(no_color);
    let mut causes: Vec<String> = err.chain().skip(1).map(|c| c.to_string()).collect();
    causes.dedup();
    if let (Some(known), true) = (err.downcast_ref::<cli_out::WithNext>(), std::io::stderr().is_terminal()) {
        let what = crate::render::capitalize(&known.what);
        // A command keeps its name as it is typed.
        let next = if known.next.starts_with("meccha ") { known.next.clone() } else { crate::render::capitalize(&known.next) };
        cli_out::put_err(&cli_out::error_text(&what, &[], Some(&next), theme::content_width(), color));
        return;
    }
    cli_out::put_err(&crate::render::error_block(&err.to_string(), &causes, color));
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
    // The ears on this desktop of a Meccha inside WSL.
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some(meccha_ears::remote::FLAG) {
        meccha_ears::remote::helper();
    }
    crate::memory::clear::process_starts();
    // `meccha __sandbox …` applies the OS sandbox and execs a command; it
    // never starts the runtime.
    crate::tools::sandbox::maybe_run_helper();
    #[cfg(windows)]
    meccha_sys::proc::run_helper();
    #[cfg(windows)]
    meccha_sys::keyboard::run_helper();
    // The hands on this desktop of a Meccha inside WSL, or Meccha's own
    // pointer on macOS.
    #[cfg(any(windows, target_os = "macos"))]
    crate::tools::computer::maybe_run_helper();
    // macOS ends a process that asks for the camera from a program that does
    // not say what for: that must not be the session.
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some(meccha_watch::camera::ASKS) {
        std::process::exit(i32::from(!meccha_watch::camera::ask()));
    }
    meccha_sys::term::prepare_output();
    crate::incognito::begin();
    crate::pace::mark("program");
    // Before any project settings change this process's environment.
    crate::voice::env::remember();
    async_main();
}

#[tokio::main]
async fn async_main() {
    let cli = crate::cli_help::parse();
    hide_arguments();
    if let Some(crate::cli::RetryTime(Some(whole))) = &cli.time_limit {
        crate::clock::give_run(*whole);
    }
    let no_color = cli.no_color;
    let code = match run(cli).await {
        Ok(code) => code,
        Err(err) => {
            print_error(&err, no_color);
            1
        }
    };
    cli_out::close();
    // Commands this session started (and what they left running) never
    // outlive it, but for those the person wanted to keep.
    crate::tools::shell::leave_for_good();
    if let Some(note) = crate::tools::shell::kept_note() {
        cli_out::put_err(&format!("{note}\n"));
    }
    crate::input::leave(code);
}

async fn run(mut cli: Cli) -> Result<i32> {
    let mut command = cli.command.take();
    if let Some(CliCommand::Live(args)) = command {
        // An interactive session in every respect; only who draws it is
        // another program.
        crate::live::begin()?;
        cli.resume = args.resume.or(cli.resume);
        cli.continue_session |= args.continue_session;
        cli.fork_session |= args.fork_session;
        cli.name = args.name.or(cli.name);
        command = None;
    }
    let color = cli_out::stdout_color(cli.no_color);
    // Commands that need neither the provider nor MCP run before `prepare`,
    // so they are instant and still work when the config is broken.
    match &command {
        Some(CliCommand::Update { source }) => return run_update(source.clone(), cli.no_color, color).await,
        Some(CliCommand::Version) => {
            quiet_broken_pipes();
            cli_out::raw_line(&format!("meccha {VERSION} ({}/{})", std::env::consts::OS, std::env::consts::ARCH));
            return Ok(0);
        }
        Some(CliCommand::Plugin { action }) => {
            quiet_broken_pipes();
            return run_plugin(action.clone().unwrap_or(crate::plugins::Act::List), &resolve_cwd(&cli)?, color).await;
        }
        Some(CliCommand::Init) => {
            run_init(&resolve_cwd(&cli)?, color)?;
            return Ok(0);
        }
        Some(CliCommand::Inbox { .. }) | Some(CliCommand::Answer { .. }) | Some(CliCommand::Approve { .. }) | Some(CliCommand::Deny { .. }) => {
            quiet_broken_pipes();
            let cwd = resolve_cwd(&cli)?;
            return crate::cli_inbox::run(command.unwrap(), &cwd, color);
        }
        Some(CliCommand::Bench { action }) => {
            return crate::bench::cli::run(action.clone(), &resolve_cwd(&cli)?, cli.model.clone(), color).await;
        }
        Some(CliCommand::Voice(_)) => {
            quiet_broken_pipes();
            let Some(CliCommand::Voice(args)) = command else { unreachable!() };
            return crate::voice_cli::run(args).await;
        }
        Some(CliCommand::Daemon { .. }) | Some(CliCommand::Mission { .. }) => {
            if !runs_missions(command.as_ref()) {
                quiet_broken_pipes();
            }
            return match command {
                Some(CliCommand::Daemon { action }) => run_daemon(action, color).await,
                Some(CliCommand::Mission { goal, mission_model, mission_mode, allow_commands, json }) => {
                    run_mission(&resolve_cwd(&cli)?, goal.join(" "), mission_model, mission_mode, cli.autonomy.as_deref().map(|said| said == "full"), allow_commands, json, color)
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
                Some(CliCommand::Trust { dir, revoke, list, json }) => run_trust(&cli, dir, revoke, list, json, color),
                Some(CliCommand::Audit { verify, lines, json }) => run_audit(verify, lines, json, color),
                _ => unreachable!(),
            };
        }
        Some(CliCommand::Memory { .. }) => {
            quiet_broken_pipes();
            let Some(CliCommand::Memory { action: MemoryAction::Clear { what, yes, json } }) = command else { unreachable!() };
            clear_memory(&resolve_cwd(&cli)?, &what, yes, json)?;
            return Ok(0);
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
    let _listening = (start_session && runs_interactive(&cli) && !crate::live::on()).then(theme::backdrop::ask);
    if start_session && runs_interactive(&cli) {
        // The computer was off while background missions waited: they go on.
        let state_dir = crate::daemon::state_dir();
        std::thread::spawn(move || {
            if crate::daemon::client::wants_back(&state_dir) {
                let _ = crate::daemon::client::start(&state_dir);
            }
        });
    }
    let prepared = prepare(&cli, start_session, probe_model).await?;
    crate::pace::mark("prepared");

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
                    cli_out::put("  No skills found\n");
                    cli_out::put(&cli_out::next_step("Add .meccha/skills/<name>/SKILL.md, or run `meccha evolve --apply` after a session", 2, color));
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
                    cli_out::put(&cli_out::title("Skills", color));
                    cli_out::put(&cli_out::name_list(&rows, color));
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
                        cli_out::put(&cli_out::title("Custom agents", color));
                        cli_out::put(&cli_out::name_list(&custom, color));
                        cli_out::put("\n");
                    }
                    cli_out::put(&cli_out::title("Built-in agents", color));
                    cli_out::put(&cli_out::name_list(&group(true), color));
                }
                Ok(0)
            }
            CliCommand::Evolve(args) => {
                run_evolve(&prepared, args, color).await?;
                Ok(0)
            }
            CliCommand::Update { .. }
            | CliCommand::Plugin { .. }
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
            | CliCommand::Voice(_)
            | CliCommand::Live(_)
            | CliCommand::Version
            | CliCommand::Init
            | CliCommand::Memory { .. }
            | CliCommand::Sessions { .. }
            | CliCommand::Config { .. } => Ok(0),
        };
    }

    if crate::live::on() {
        // Files are named and shown from the folder of the session.
        let _ = std::env::set_current_dir(&prepared.runtime.cwd);
    }
    let interactive = prepared.runtime.interactive;
    let prompter: Arc<dyn Prompter> = if crate::live::on() {
        Arc::new(crate::live::prompter::LivePrompter)
    } else if interactive {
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
        opening,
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
    agent.opening = opening;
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
        let color = term_color_enabled(cli.no_color);
        for message in &startup_messages {
            cli_out::raw(&theme::status_note(&cli_out::as_typed(message), color));
        }
        // The session shows the warnings itself, under the welcome box.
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
            cli_out::note_as(message, &format!("· {message}\n"));
        }
    }
    // Rules, settings or servers that are not in effect: a script must be
    // able to see that, whatever the output format.
    for warning in &runtime.loaded.warnings {
        cli_out::warn(&crate::render::capitalize(warning));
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
                        cli_out::warn_as(&format!("Ignoring stream input type '{kind}'"), &format!("meccha: ignoring stream input type '{kind}'\n"));
                        continue;
                    }
                    match extract_stream_prompt(&value) {
                        Some(prompt) => prompt,
                        None => {
                            cli_out::warn_as("A stream input message had no text content", "meccha: stream input message had no text content\n");
                            continue;
                        }
                    }
                }
                Err(_) => line.to_string(),
            };
            let result = crate::oneshot::run_turn(&mut agent, &prompt, render_opts.clone(), cli.no_color).await;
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
        return Err(cli_out::error_next("no prompt given", "pass one (meccha -p \"…\"), pipe it on stdin, or drop -p for an interactive session"));
    }
    let prompt = join_prompt(&argument, piped.as_deref().unwrap_or(""));
    if prompt.is_empty() {
        return Err(cli_out::error_next("prompt is empty", "pass one with meccha -p \"…\", or pipe text on stdin"));
    }
    let result = crate::oneshot::run_turn(&mut agent, &prompt, render_opts, cli.no_color).await;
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
    fn piped_input_follows_the_prompt_argument() {
        assert_eq!(join_prompt("review this", "diff --git a b\n"), "review this\n\ndiff --git a b");
        assert_eq!(join_prompt("", " task from stdin \n"), "task from stdin");
        assert_eq!(join_prompt("just this", "  "), "just this");
        assert_eq!(join_prompt(" ", ""), "");
    }

    #[test]
    fn a_closed_pipe_ends_a_listing_but_never_the_daemon() {
        use clap::Parser;
        let runs = |args: &[&str]| runs_missions(Cli::parse_from([&["meccha"], args].concat()).command.as_ref());
        assert!(runs(&["daemon", "serve"]) && runs(&["daemon", "supervise"]));
        assert!(!runs(&["daemon", "status"]) && !runs(&["mission", "x"]));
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
