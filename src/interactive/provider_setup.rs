//! `/provider`: connect a model provider without leaving Meccha.
//!
//! One dialog walks through the choice (hosted API, a server on this
//! machine, or any compatible URL), the key, and the model. The result is
//! checked against the server, saved to the config file, and swapped into
//! the running session. Esc at any step changes nothing.

use super::*;
use crate::config::{config_file, ProviderConfig, Protocol};
use crate::provider::{ModelList, ProviderClient};
use crate::input::{Key, LineEditor};
use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};
use std::time::Duration;

/// Servers people commonly run locally, with their default OpenAI-compatible
/// endpoints.
const LOCAL_SERVERS: &[(&str, &str)] = &[
    ("Ollama", "http://localhost:11434/v1"),
    ("LM Studio", "http://localhost:1234/v1"),
    ("llama.cpp", "http://localhost:8080/v1"),
    ("vLLM", "http://localhost:8000/v1"),
];

/// A hosted API: (label, description, protocol, base URL, key variable, where to get a key).
struct Hosted {
    name: &'static str,
    protocol: Protocol,
    base_url: &'static str,
    key_env: &'static str,
    key_page: &'static str,
}

const ANTHROPIC: Hosted = Hosted {
    name: "Anthropic",
    protocol: Protocol::Anthropic,
    base_url: "https://api.anthropic.com",
    key_env: "ANTHROPIC_API_KEY",
    key_page: "console.anthropic.com/settings/keys",
};

const OPENAI: Hosted = Hosted {
    name: "OpenAI",
    protocol: Protocol::Openai,
    base_url: "https://api.openai.com/v1",
    key_env: "OPENAI_API_KEY",
    key_page: "platform.openai.com/api-keys",
};

/// `host[:port]` of a URL, for short labels.
pub(crate) fn url_host(url: &str) -> String {
    url.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or(url)
        .to_string()
}

/// An address as typed, made whole: `localhost:11434` becomes
/// `http://localhost:11434`. The error says what is wrong with one that
/// cannot be an address, for the person who typed it.
fn address(raw: &str) -> std::result::Result<String, String> {
    let typed = raw.trim();
    if typed.is_empty() {
        return Err("Nothing is written yet".to_string());
    }
    if typed.contains(char::is_whitespace) {
        return Err("An address has no spaces in it".to_string());
    }
    let (scheme, rest) = typed.split_once("://").unwrap_or(("http", typed));
    let rest = rest.trim_end_matches('/');
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return Err(format!("An address starts with http:// or https://, not {scheme}://"));
    }
    let place = rest.split(['/', '?', '#']).next().unwrap_or("");
    let place = place.rsplit_once('@').map_or(place, |(_, place)| place);
    // An IPv6 address has colons of its own, inside brackets.
    let after = place.rfind(']').map_or(0, |end| end + 1);
    let (host, port) = match place[after..].split_once(':') {
        Some((host, port)) => (&place[..after + host.len()], Some(port)),
        None => (place, None),
    };
    if host.is_empty() {
        return Err(format!("The name of the server is missing after {scheme}://"));
    }
    if let Some(port) = port.filter(|port| port.parse::<u16>().map_or(true, |port| port == 0)) {
        return Err(match port {
            "" => "The number after the : is missing".to_string(),
            port => format!("The port after the : is a number from 1 to 65535, not {port}"),
        });
    }
    let url = format!("{scheme}://{rest}");
    let known = reqwest::Url::parse(&url).ok().and_then(|url| url.host_str().map(str::to_string));
    match known {
        // Such a part is never more than 63 letters, and never empty.
        Some(name) if name.starts_with('[') || name.trim_end_matches('.').split('.').all(|part| !part.is_empty() && part.len() < 64) => Ok(url),
        _ => Err(format!("{host} cannot be the name of a server")),
    }
}

/// Ask for an address in a field of its own until it is one; `typed` is what
/// was written elsewhere already.
fn ask_address(dialog: &mut Dialog, typed: &str, placeholder: &str, color: bool) -> Option<String> {
    if crate::live::on() {
        return ask_address_elsewhere(dialog, typed, placeholder, color);
    }
    let mut field = LineEditor::default();
    let mut wrong = None;
    if !typed.is_empty() {
        let _ = field.apply(&Key::Paste(typed.to_string()));
        match address(typed) {
            Ok(url) => return Some(url),
            Err(why) => wrong = Some(why),
        }
    }
    loop {
        dialog.draw(|width, _| address_frame(&field, wrong.as_deref(), placeholder, width, color));
        match dialog.read_key(Duration::from_millis(100)) {
            Ok(None) => {}
            Ok(Some(Key::Enter)) => match address(&field.text) {
                Ok(url) => return Some(url),
                Err(why) => wrong = Some(why),
            },
            Ok(Some(Key::Esc | Key::Ctrl('c' | 'd'))) | Err(()) => return None,
            Ok(Some(key)) => {
                let _ = field.apply(&key);
                wrong = None;
            }
        }
    }
}

/// The same as a question, for a program that draws it.
fn ask_address_elsewhere(dialog: &mut Dialog, typed: &str, placeholder: &str, color: bool) -> Option<String> {
    let mut text = typed.to_string();
    loop {
        let wrong = match address(&text) {
            Ok(url) => return Some(url),
            Err(_) if text.is_empty() => Vec::new(),
            Err(why) => vec![why],
        };
        text = step(dialog, &wrong, "Server address", vec![Choice::new("Address").editable(placeholder)], 0, color)?.1;
    }
}

fn address_frame(field: &LineEditor, wrong: Option<&str>, placeholder: &str, width: usize, color: bool) -> Vec<String> {
    let room = crate::select::body_width(width);
    let mut rows = vec![theme::paint_bold(theme::TEXT, "Server address", color)];
    rows.extend(crate::select::input_lines(&field.text, field.cursor, true, placeholder, room, color, &[]));
    if let Some(wrong) = wrong {
        rows.push(String::new());
        rows.extend(theme::wrap_plain(wrong, room).iter().map(|line| theme::paint_hex(theme::WARNING, line, color)));
    }
    crate::select::framed("Connect a provider", &rows, &[("enter", "to go on"), ("esc", "to cancel")], width, color)
}

fn env_set(name: &str) -> bool {
    std::env::var(name).map(|v| !v.trim().is_empty()).unwrap_or(false)
}

/// The model list of a server, or why it could not be read.
async fn probe(config: &ProviderConfig, wait: Duration) -> std::result::Result<ModelList, String> {
    let client = ProviderClient::new(config.clone()).map_err(|err| format!("{err:#}"))?;
    match tokio::time::timeout(wait, client.list_models()).await {
        Ok(Ok(list)) => Ok(list),
        Ok(Err(err)) => Err(format!("{err:#}")),
        Err(_) => Err(format!("Can't reach {} (timed out)", url_host(&config.base_url))),
    }
}

fn keyless(base_url: &str) -> ProviderConfig {
    ProviderConfig {
        protocol: Protocol::Openai,
        base_url: base_url.to_string(),
        api_key: None,
        api_key_env: None,
        auth: Some("none".to_string()),
        ..ProviderConfig::default()
    }
}

/// Which local servers answer right now: (index into `LOCAL_SERVERS`, model count).
async fn probe_local() -> Vec<(usize, usize)> {
    let checks = LOCAL_SERVERS.iter().enumerate().map(|(index, (_, url))| async move {
        probe(&keyless(url), Duration::from_millis(700))
            .await
            .ok()
            .map(|list| (index, list.models.len()))
    });
    futures_util::future::join_all(checks).await.into_iter().flatten().collect()
}

/// One step of the dialog: Some(choice, typed text), or None on Esc/Ctrl+C.
fn step(
    dialog: &mut Dialog,
    body: &[String],
    question: &str,
    choices: Vec<Choice>,
    initial: usize,
    color: bool,
) -> Option<(usize, String)> {
    let lines = body.to_vec();
    let mut spec = SelectSpec::new(choices, color);
    spec.title = Some("Connect a provider".to_string());
    if !lines.is_empty() {
        spec.body = Some(Box::new(move |width: usize| {
            lines
                .iter()
                .flat_map(|line| theme::wrap_plain(line, width))
                .map(|line| theme::paint_hex(theme::MUTED, &line, color))
                .collect()
        }));
    }
    spec.question = Some(question.to_string());
    spec.initial = initial;
    spec.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")];
    match dialog.select(&spec) {
        SelectOutcome::Chosen { index, text } => Some((index, text.trim().to_string())),
        _ => None,
    }
}

/// How the key is supplied.
enum KeySource {
    Env(String),
    Literal(String),
    Keep,
    None,
}

/// Ask how to authenticate. `hosted` names the default variable and where
/// keys come from; a custom server also offers "no key".
fn ask_key(
    dialog: &mut Dialog,
    current: &ProviderConfig,
    same_server: bool,
    hosted: Option<&Hosted>,
    color: bool,
) -> Option<KeySource> {
    let mut rows: Vec<(Choice, KeySource)> = Vec::new();
    let env_name = hosted.map(|h| h.key_env);
    if let Some(env) = env_name.filter(|env| env_set(env)) {
        rows.push((
            Choice::new(format!("Use ${env}")).describe("Set in this shell"),
            KeySource::Env(env.to_string()),
        ));
    }
    if same_server && current.resolved_api_key().is_some() {
        let from = match (&current.api_key_env, &current.api_key) {
            (Some(env), None) => format!("From ${env}"),
            _ => "Saved in the config file".to_string(),
        };
        rows.push((Choice::new("Keep the current key").describe(from), KeySource::Keep));
    }
    if hosted.is_none() {
        rows.push((
            Choice::new("No key").describe("The server does not check one"),
            KeySource::None,
        ));
    }
    rows.push((
        Choice::new("Paste a key")
            .secret("paste here · enter to save")
            .describe("Kept in Meccha's config file, readable only by you"),
        KeySource::Literal(String::new()),
    ));
    match env_name.filter(|env| !env_set(env)) {
        Some(env) => rows.push((
            Choice::new(format!("Use ${env}")).describe("Not set · export it, then restart Meccha"),
            KeySource::Env(env.to_string()),
        )),
        None if hosted.is_none() => rows.push((
            Choice::new("Read it from an environment variable").editable("VARIABLE_NAME"),
            KeySource::Env(String::new()),
        )),
        None => {}
    }
    let mut body = Vec::new();
    if let Some(h) = hosted {
        body.push(format!("Get a key at {}", h.key_page));
    }
    loop {
        let choices: Vec<Choice> = rows.iter().map(|(c, _)| c.clone()).collect();
        let (index, text) = step(dialog, &body, "API key", choices, 0, color)?;
        match &rows[index].1 {
            KeySource::Literal(_) if text.is_empty() => continue,
            KeySource::Literal(_) => return Some(KeySource::Literal(text)),
            KeySource::Env(name) if name.is_empty() => {
                if text.is_empty() {
                    continue;
                }
                return Some(KeySource::Env(text.trim_start_matches('$').to_string()));
            }
            KeySource::Env(name) => return Some(KeySource::Env(name.clone())),
            KeySource::Keep => return Some(KeySource::Keep),
            KeySource::None => return Some(KeySource::None),
        }
    }
}

fn apply_key(config: &mut ProviderConfig, key: KeySource, current: &ProviderConfig) {
    match key {
        KeySource::Env(name) => {
            config.api_key_env = Some(name);
            config.api_key = None;
            config.auth = None;
        }
        KeySource::Literal(text) => {
            config.api_key = Some(text);
            config.api_key_env = None;
            config.auth = None;
        }
        KeySource::Keep => {
            config.api_key = current.api_key.clone();
            config.api_key_env = current.api_key_env.clone();
            config.auth = current.auth.clone();
        }
        KeySource::None => {
            config.api_key = None;
            config.api_key_env = None;
            config.auth = Some("none".to_string());
        }
    }
}

/// A short name for a provider config: `Anthropic`, `Ollama`, or the host.
fn display_name(config: &ProviderConfig) -> String {
    let base = config.base_url.trim_end_matches('/');
    for hosted in [&ANTHROPIC, &OPENAI] {
        if base == hosted.base_url.trim_end_matches('/') {
            return hosted.name.to_string();
        }
    }
    for (name, url) in LOCAL_SERVERS {
        if base == url.trim_end_matches('/') {
            return name.to_string();
        }
    }
    url_host(base)
}

/// Run the dialog. `reason` is a line shown above the first question (e.g.
/// why it opened). Returns true when a working provider was connected.
pub(crate) async fn connect_provider(agent: &mut Agent, reason: Option<&str>, color: bool) -> bool {
    let current = agent.runtime.provider.config.clone();
    // Local servers are probed while the first question is open.
    let local = tokio::spawn(probe_local());
    let Some(mut dialog) = Dialog::open(color) else {
        return false;
    };
    let problem = crate::setup::provider_problem(&current, &agent.runtime.provider_source);
    let mut body: Vec<String> = Vec::new();
    if let Some(reason) = reason {
        body.push(reason.to_string());
    }
    // What is in use now, unless the reason already says there is nothing.
    let now = match &problem {
        Some(_) if reason.is_some() => None,
        Some(problem) => Some(format!("Now: {}", problem.summary())),
        None => Some(match crate::setup::shown_model(&agent.model) {
            Some(model) => format!("Now: {} · {model}", display_name(&current)),
            None => format!("Now: {}", display_name(&current)),
        }),
    };
    body.extend(now);
    let kinds = vec![
        Choice::new("Anthropic API").describe("Online service · needs an API key"),
        Choice::new("OpenAI API").describe("Online service · needs an API key"),
        Choice::new("A server on this machine").describe("Ollama, LM Studio, llama.cpp, vLLM"),
        Choice::new("Another server").describe("Any OpenAI- or Anthropic-compatible URL"),
    ];
    let Some((kind, _)) = step(&mut dialog, &body, "Where should Meccha send prompts?", kinds, 0, color) else {
        local.abort();
        return false;
    };
    let base_same = |url: &str| current.base_url.trim_end_matches('/') == url.trim_end_matches('/');
    let mut config = ProviderConfig::default();
    match kind {
        0 | 1 => {
            local.abort();
            let hosted = if kind == 0 { &ANTHROPIC } else { &OPENAI };
            config.protocol = hosted.protocol;
            config.base_url = hosted.base_url.to_string();
            let same = base_same(hosted.base_url);
            let Some(key) = ask_key(&mut dialog, &current, same, Some(hosted), color) else {
                return false;
            };
            apply_key(&mut config, key, &current);
        }
        2 => {
            let running = local.await.unwrap_or_default();
            let mut order: Vec<usize> = (0..LOCAL_SERVERS.len()).collect();
            // Servers that answered come first.
            order.sort_by_key(|i| !running.iter().any(|(r, _)| r == i));
            let mut choices: Vec<Choice> = order
                .iter()
                .map(|&i| {
                    let (name, url) = LOCAL_SERVERS[i];
                    let state = match running.iter().find(|(r, _)| *r == i) {
                        Some((_, 0)) => "running".to_string(),
                        Some((_, n)) => format!("running · {}", pluralize(*n, "model")),
                        None => "not running".to_string(),
                    };
                    Choice::new(name).describe(format!("{} · {state}", url_host(url)))
                })
                .collect();
            choices.push(Choice::new("Another address").editable("http://host:port/v1"));
            let body = if running.is_empty() {
                vec!["No local server answered · start one, or enter its address".to_string()]
            } else {
                Vec::new()
            };
            let Some((index, text)) = step(&mut dialog, &body, "Which server?", choices, 0, color) else {
                return false;
            };
            let url = match order.get(index) {
                Some(&i) => LOCAL_SERVERS[i].1.to_string(),
                None => match ask_address(&mut dialog, &text, "http://host:port/v1", color) {
                    Some(url) => url,
                    None => return false,
                },
            };
            config = keyless(&url);
        }
        _ => {
            local.abort();
            let Some(url) = ask_address(&mut dialog, "", "https://host/v1", color) else {
                return false;
            };
            let protocols = vec![
                Choice::new("OpenAI-compatible").describe("POST /chat/completions · most servers"),
                Choice::new("Anthropic-compatible").describe("POST /v1/messages"),
            ];
            let Some((protocol, _)) = step(&mut dialog, &[], "Which API does it speak?", protocols, 0, color) else {
                return false;
            };
            config.protocol = if protocol == 0 { Protocol::Openai } else { Protocol::Anthropic };
            config.base_url = url.clone();
            let Some(key) = ask_key(&mut dialog, &current, base_same(&url), None, color) else {
                return false;
            };
            apply_key(&mut config, key, &current);
        }
    }
    // A server keeps its model, window, and limits when only the key changed.
    if base_same(&config.base_url) && config.protocol == current.protocol {
        config.model = agent.model.clone();
        config.small_model = current.small_model.clone();
        config.context_window = current.context_window;
        config.max_tokens = current.max_tokens;
        config.headers = current.headers.clone();
        config.pricing = current.pricing.clone();
    }
    drop(dialog);
    finish(agent, config, color).await
}

/// Check the server, pick a model, save, and switch the session over.
async fn finish(agent: &mut Agent, mut config: ProviderConfig, color: bool) -> bool {
    let name = display_name(&config);
    let host = url_host(&config.base_url);
    if live::on() {
        page::note(&format!("Connecting to {host}…"));
    } else {
        write_out(&theme::status_note(&format!("Connecting to {host}…"), color));
    }
    let checked = probe(&config, Duration::from_secs(20)).await;
    // Take the "Connecting" line back.
    if !live::on() && std::io::stdout().is_terminal() {
        write_out("\x1b[1A\x1b[2K");
    }
    let mut unreachable: Option<String> = None;
    match checked {
        Ok(list) => {
            let ids: Vec<&str> = list.models.iter().map(|m| m.id.as_str()).collect();
            let keep = crate::setup::shown_model(&config.model).is_some()
                && (ids.is_empty() || ids.contains(&config.model.as_str()));
            if !keep && !ids.is_empty() {
                let chosen = if ids.len() == 1 {
                    Some(0)
                } else {
                    let rows: Vec<(String, String)> = list
                        .models
                        .iter()
                        .map(|m| (m.id.clone(), model_details_line(m)))
                        .collect();
                    match pick_with("Select model", Some(&format!("Connected to {name} · which model?")), &rows, None, color) {
                        Picked::Chosen(index) => Some(index),
                        Picked::Unavailable => Some(0),
                        Picked::Cancelled => None,
                    }
                };
                let Some(index) = chosen else {
                    return false;
                };
                config.model = list.models[index].id.clone();
                // The window is not written down: it follows the model.
                config.context_window = 0;
            }
        }
        Err(err) => {
            let shown = crate::render::friendly_error(&err);
            let lower = err.to_ascii_lowercase();
            let rejected = lower.contains("http 401") || lower.contains("http 403");
            if rejected {
                out_err_hint(&shown, "Nothing was saved · /provider to try another key", color);
                return false;
            }
            unreachable = Some(shown);
        }
    }
    // Save without touching the rest of the user's settings.
    let saved = crate::config::update_app_config(|app| app.provider = Some(config.clone()));
    if let Err(err) = saved {
        out_err_hint(
            &format!("Could not save the config: {err:#}"),
            "Nothing was changed · fix or move the file, then /provider again",
            color,
        );
        return false;
    }
    let runtime = match agent.runtime.with_provider(config.clone(), "config") {
        Ok(runtime) => runtime,
        Err(err) => {
            out_err(&format!("Could not use the provider: {err:#}"), color);
            return false;
        }
    };
    runtime.provider.start_session(&config.model, true).await;
    agent.runtime = Arc::new(runtime.at_probed_window());
    agent.model = config.model.clone();
    // Nothing was asked of the old server yet: the plan is made for this one.
    agent.settle();
    if let Some(session) = &mut agent.session {
        session.meta.model = agent.model.clone();
    }
    let saved_to = format!(
        "saved to {}",
        theme::fit_path(&theme::short_path(&config_file()), out_width().saturating_sub(16).max(20))
    );
    match unreachable {
        None => {
            let what = match crate::setup::shown_model(&config.model) {
                Some(model) => format!("Connected to {name} · {model}"),
                None => format!("Connected to {name}"),
            };
            out_ok_hint(&what, &saved_to, color);
            true
        }
        Some(reason) => {
            out_err_hint(
                &reason,
                "Saved anyway · start the server, then /model to pick a model",
                color,
            );
            false
        }
    }
}

/// The provider in one line: `Anthropic · model-x`, or what is wrong.
pub(crate) fn provider_line(agent: &Agent) -> String {
    let config = &agent.runtime.provider.config;
    match crate::setup::provider_problem(config, &agent.runtime.provider_source) {
        Some(problem) => problem.summary(),
        None => display_name(config),
    }
}

fn model_details_line(model: &crate::provider::ModelInfo) -> String {
    match model.context_window {
        Some(window) => format!("{} context", theme::format_tokens(window as usize)),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_made_whole_or_refused_in_plain_words() {
        for (typed, whole) in [
            ("localhost:11434/v1/", "http://localhost:11434/v1"),
            (" https://h/v1 ", "https://h/v1"),
            ("192.168.0.7:8080", "http://192.168.0.7:8080"),
            ("[::1]:8080/v1", "http://[::1]:8080/v1"),
            ("gpu_box.lan", "http://gpu_box.lan"),
            ("https://b\u{fc}cher.example/v1", "https://b\u{fc}cher.example/v1"),
        ] {
            assert_eq!(address(typed).as_deref(), Ok(whole), "{typed}");
        }
        for (typed, why) in [
            ("", "Nothing is written"),
            ("nonsense host", "no spaces"),
            ("ftp://h", "not ftp://"),
            ("http://", "name of the server is missing"),
            ("http:///v1", "name of the server is missing"),
            ("h:80x", "not 80x"),
            ("h:99999", "not 99999"),
            ("h:", "after the : is missing"),
            ("http://http://h", "after the : is missing"),
            ("999.1.1.1", "999.1.1.1 cannot be the name"),
            ("a..b", "a..b cannot be the name"),
            ("[::zz]", "cannot be the name"),
            ("ho|st", "cannot be the name"),
        ] {
            let said = address(typed).unwrap_err();
            assert!(said.contains(why), "{typed}: {said}");
        }
        assert_eq!(url_host("http://localhost:11434/v1"), "localhost:11434");
    }

    #[test]
    fn the_address_is_a_field_that_says_what_is_wrong() {
        let mut field = LineEditor::default();
        let _ = field.apply(&Key::Paste("nonsense host".into()));
        let shown = address_frame(&field, Some("An address has no spaces in it"), "https://host/v1", 80, false).join("\n");
        assert!(shown.contains("nonsense host") && shown.contains("no spaces") && shown.contains("enter to go on"), "{shown}");
        assert!(!shown.contains("1.") && !shown.contains("select"), "{shown}");
    }

    #[test]
    fn known_servers_have_names() {
        assert_eq!(display_name(&keyless("http://localhost:11434/v1")), "Ollama");
        assert_eq!(display_name(&ProviderConfig::default()), "Anthropic");
        assert_eq!(display_name(&keyless("http://gpu-box:9000/v1")), "gpu-box:9000");
    }
}
