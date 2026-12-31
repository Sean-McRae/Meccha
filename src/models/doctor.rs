//! `meccha doctor --model`: what Meccha knows about the model and server
//! and where each fact came from (passive: no model tokens spent), and,
//! with `--probe`, a few short live tests whose findings the ledger keeps
//! for later sessions (parallel calls, the reasoning field, escapes).

use super::{ledger, Effort, Lane};
use crate::provider::{Block, ChatRequest, Message, ProviderClient, ToolDef};
use crate::runtime::Runtime;
use serde_json::{json, Value};

fn tokens(n: usize) -> String {
    crate::theme::format_tokens(n)
}

/// The passive report: (label, value) rows and the same as JSON.
pub fn report(runtime: &Runtime) -> (Vec<(&'static str, String)>, Value) {
    let models = &runtime.provider.models;
    let model = runtime.model.as_str();
    let resolved = models.resolve(model);
    let p = &resolved.profile;
    let plan = &runtime.plan;
    let probe = models.probe_report();
    let ledger = ledger::load(models.base_url(), model);
    let src = |path: &str| {
        let s = resolved.source(path);
        if s.is_empty() { String::new() } else { format!(" · {s}") }
    };
    let mut rows: Vec<(&'static str, String)> = Vec::new();
    rows.push(("server", p.server.clone().unwrap_or_else(|| "not recognized (defaults)".to_string())));
    let matched: Vec<&str> = p.matched.iter().filter(|m| Some(*m) != p.server.as_ref()).map(String::as_str).collect();
    rows.push(("profile", if matched.is_empty() { "defaults only".to_string() } else { matched.join(", ") }));
    let probe_line = match &probe {
        Some(r) if r.listed => {
            let mut parts = vec![format!("{} model{} listed", r.models.len(), if r.models.len() == 1 { "" } else { "s" })];
            if let Some(props) = &r.props {
                if let Some(n) = props.n_ctx {
                    parts.push(format!("slot context {}", tokens(n)));
                }
                if let Some(slots) = props.total_slots {
                    parts.push(format!("{slots} slot{}", if slots == 1 { "" } else { "s" }));
                }
            }
            if let Some(ctx) = r.ollama_loaded_ctx {
                parts.push(format!("loaded with {} context", tokens(ctx)));
            }
            parts.push(format!("{} ms", r.elapsed_ms));
            parts.join(" · ")
        }
        Some(r) => format!("no model list ({})", r.notes.join("; ")),
        None => "off (MECCHA_MODEL_PROBE=0)".to_string(),
    };
    rows.push(("probe", probe_line));
    let window = runtime.window();
    let learned = models.learned_window(model).map(|w| format!(" · learned {}", tokens(w))).unwrap_or_default();
    let basis = p.limits.window_basis();
    let field = match basis {
        "served" => "limits.served_window",
        "configured" => "limits.context_window",
        "trained length" => "limits.trained_window",
        _ => "limits.fallback_window",
    };
    rows.push(("window", format!("{} ({basis}{}){learned}", tokens(window), src(field))));
    if let Some(trained) = p.limits.trained_window {
        if trained > window {
            rows.push(("trained for", format!("{} (the server serves less: {})", tokens(trained), p.errors.window_fix_hint)));
        }
    }
    // An output limit from the command line or the config is not the profile's.
    let output_src = if runtime.max_tokens != p.limits.output_budget() { " · configured".to_string() } else { src("limits.default_output") };
    rows.push(("output", format!("{} per reply{output_src}", tokens(runtime.max_tokens as usize))));
    let prefix = plan.tier.prefix_tokens;
    let share = if window > 0 { prefix * 100 / window } else { 0 };
    let measured: Vec<String> = plan.tier.measured.iter().map(|(n, t)| format!("{n} {}", tokens(*t))).collect();
    rows.push((
        "prefix",
        format!(
            "{} ({share}% of the window) · tier {}{} · budget {} · tools {} of {} · {}",
            tokens(prefix),
            plan.tier.name(),
            if plan.tier.forced { " (set)" } else { "" },
            tokens(plan.tier.budget_tokens),
            tokens(plan.tier.tool_tokens),
            tokens(plan.tier.tool_budget_tokens),
            measured.join(", ")
        ),
    ));
    if !plan.tier.deferred.is_empty() {
        rows.push(("on demand", format!("{} (ToolSearch loads them)", plan.tier.deferred.join(", "))));
    }
    let replay = serde_json::to_value(p.reasoning.replay).ok().and_then(|v| v.as_str().map(|s| s.replace('_', " "))).unwrap_or_default();
    rows.push(("reasoning", format!("replayed: {replay}{}", src("reasoning.replay"))));
    let sampling = match p.sampling.mode {
        super::SamplingMode::ServerDefault => "server default".to_string(),
        super::SamplingMode::Set => {
            let mut parts = Vec::new();
            for (name, value) in [("temperature", p.sampling.temperature), ("top_p", p.sampling.top_p), ("min_p", p.sampling.min_p), ("presence_penalty", p.sampling.presence_penalty)] {
                if let Some(v) = value {
                    parts.push(format!("{name} {v}"));
                }
            }
            if let Some(k) = p.sampling.top_k {
                parts.push(format!("top_k {k}"));
            }
            parts.join(" · ")
        }
    };
    rows.push(("sampling", format!("{sampling}{}", src("sampling.temperature"))));
    if let Some(said) = probe.as_ref().and_then(|r| r.samples(model)) {
        let mut parts = vec![format!("temperature {}", said.temperature)];
        parts.extend(said.top_p.map(|v| format!("top_p {v}")));
        parts.extend(said.min_p.map(|v| format!("min_p {v}")));
        parts.extend(said.top_k.map(|v| format!("top_k {v}")));
        let used = match (said.greedy(), p.sampling.follow_server) {
            (true, _) => "greedy, not used",
            (_, true) => "used where you set nothing",
            _ => "not used: sampling.follow_server is off",
        };
        rows.push(("server samples", format!("{} ({used})", parts.join(" · "))));
    }
    let levels: Vec<&str> = p.effort.levels.iter().filter(|(_, v)| !v.is_null()).map(|(k, _)| k.as_str()).collect();
    let effort = match plan.effort {
        Some(e) if p.effort.patch(e).is_some() => format!("{} (sent)", e.as_str()),
        Some(e) => format!("{} (this model maps no such level; nothing sent)", e.as_str()),
        None => "server default".to_string(),
    };
    let side = p.effort.side_calls.map(|e: Effort| format!(" · summaries {}", e.as_str())).unwrap_or_default();
    let steps = p.effort.step(true).map(|e| format!(" · steps {}", e.as_str())).unwrap_or_default();
    rows.push(("effort", format!("{effort}{steps}{side} · levels: {}", if levels.is_empty() { "none".to_string() } else { levels.join(", ") })));
    let parallel = match p.request.parallel_tool_calls {
        Some(true) => "parallel calls asked for",
        Some(false) => "one call per reply",
        None => "parallel calls: server default",
    };
    let mode = match p.calls.mode {
        super::CallMode::Native => "native",
        super::CallMode::Text => "written as text (the tools are described in the prompt)",
    };
    let ids = format!("{:?}", p.messages.id_format).to_ascii_lowercase();
    rows.push(("tool calls", format!("{mode} · {parallel} · ids {ids}")));
    let slots = match (models.slot_for(model, Lane::Main), models.slot_for(model, Lane::Side)) {
        (Some(m), Some(s)) => format!("main on slot {m}, summaries on slot {s}"),
        _ => "not pinned".to_string(),
    };
    rows.push(("slots", slots));
    let rejected = models.rejected();
    if !rejected.is_empty() {
        rows.push(("refused", rejected.join(", ")));
    }
    if let Some(gen) = p.speed.generation_tps {
        let turn = p.speed.turn_seconds(2_000, 1_000).map(|s| format!(" · ≈{s:.0} s for 2k new prompt + 1k reply")).unwrap_or_default();
        let slow = if p.speed.is_slow() { " · slow: lighter turns" } else { "" };
        rows.push(("speed", format!("{gen:.1} tok/s{turn}{slow}")));
    }
    let ledger_lines = ledger.as_ref().map(|l| l.summary()).unwrap_or_default();
    for line in &ledger_lines {
        rows.push(("observed", line.clone()));
    }
    for warning in &models.warnings {
        rows.push(("warning", warning.clone()));
    }
    let json = json!({
        "model": model,
        "server": p.server,
        "matched": p.matched,
        "layers": resolved.layers,
        "sources": resolved.sources,
        "profile": serde_json::to_value(p).unwrap_or(Value::Null),
        "window": window,
        "window_basis": p.limits.window_basis(),
        "max_tokens": runtime.max_tokens,
        "tier": plan.tier,
        "effort": plan.effort,
        "slots": {"main": models.slot_for(model, Lane::Main), "side": models.slot_for(model, Lane::Side)},
        "rejected_fields": rejected,
        "probe": probe.as_deref(),
        "ledger": ledger,
        "ledger_path": ledger::path_for(models.base_url(), model).display().to_string(),
        "warnings": models.warnings,
    });
    (rows, json)
}

/// One finding of the active probe.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Finding {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

fn ping_tool(name: &str) -> ToolDef {
    ToolDef::new(
        name,
        &format!("Test tool {name}: echoes its argument."),
        json!({"type": "object", "properties": {"value": {"type": "string"}}, "required": ["value"]}),
    )
}

/// Live tests: two independent calls in one reply, the reasoning field,
/// arguments with quotes, backslashes and newlines. Each is one short
/// request. Findings go to the ledger.
pub async fn probe(provider: &ProviderClient, model: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let tools = vec![ping_tool("ping_a"), ping_tool("ping_b")];
    let request = ChatRequest::new(
        model,
        "You are a tool-use test. Call tools exactly as asked; do not answer with prose.",
        vec![Message::user_text("Call ping_a with value \"1\" and ping_b with value \"2\". They are independent: make both calls in this one reply.")],
        tools,
        1024,
    );
    let mut record = serde_json::Map::new();
    match provider.complete(&request).await {
        Ok(response) => {
            let calls: Vec<&str> = response
                .content
                .iter()
                .filter_map(|b| match b {
                    Block::ToolUse { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            let parallel = calls.len() >= 2;
            record.insert("parallel".into(), json!(parallel));
            findings.push(Finding {
                name: "parallel calls",
                ok: parallel,
                detail: if parallel { format!("{} calls in one reply", calls.len()) } else { format!("{} call(s) in one reply: Meccha will ask for one at a time", calls.len()) },
            });
            let field = response.content.iter().find_map(|b| match b {
                Block::Thinking { field, signature, .. } => Some(field.clone().unwrap_or_else(|| if signature.is_some() { "thinking (signed)".into() } else { "thinking".into() })),
                _ => None,
            });
            record.insert("reasoning_field".into(), json!(field));
            findings.push(Finding {
                name: "reasoning",
                ok: true,
                detail: match &field {
                    Some(f) => format!("arrives in `{f}`; replayed in the same field"),
                    None => "none in this reply".to_string(),
                },
            });
        }
        Err(err) => findings.push(Finding { name: "parallel calls", ok: false, detail: crate::render::friendly_error(&format!("{err:#}")) }),
    }
    let tricky = "say \"hi\" to C:\\temp\\new\nline two";
    let request = ChatRequest::new(
        model,
        "You are a tool-use test. Call tools exactly as asked; do not answer with prose.",
        vec![Message::user_text(format!(
            "Call ping_a once. Its value must be exactly the text between the markers, including quotes, backslashes and the line break:\n<<<{tricky}>>>"
        ))],
        vec![ping_tool("ping_a")],
        1024,
    );
    match provider.complete(&request).await {
        Ok(response) => {
            let input = response.content.iter().find_map(|b| match b {
                Block::ToolUse { input, .. } => Some(input.clone()),
                _ => None,
            });
            let (ok, detail, verdict) = match input {
                Some(mut input) => {
                    let repaired = super::repair::take_marker(&mut input);
                    let value = input.get("value").and_then(Value::as_str).unwrap_or("");
                    match (value == tricky, repaired) {
                        (true, None) => (true, "valid JSON, exact".to_string(), "exact"),
                        (true, Some(kinds)) => (true, format!("exact after repair ({kinds})"), "repaired"),
                        (false, _) if input.get(crate::provider::INCOMPLETE_ARGS_KEY).is_some() => (false, "invalid JSON Meccha could not repair".to_string(), "broken"),
                        (false, _) => (false, format!("value changed: {}", serde_json::to_string(value).unwrap_or_default()), "altered"),
                    }
                }
                None => (false, "no call made".to_string(), "no call"),
            };
            record.insert("escapes".into(), json!(verdict));
            findings.push(Finding { name: "escapes", ok, detail });
        }
        Err(err) => findings.push(Finding { name: "escapes", ok: false, detail: crate::render::friendly_error(&format!("{err:#}")) }),
    }
    let delta = ledger::LedgerEntry {
        server: provider.models.base_url().to_string(),
        model: model.to_string(),
        probe: record.into_iter().collect(),
        ..Default::default()
    };
    if provider.models.record.load(std::sync::atomic::Ordering::Relaxed) {
        ledger::flush(provider.models.base_url(), model, &delta);
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, OpenAiReply, Reply};

    #[tokio::test]
    async fn the_active_probe_reads_parallel_calls_reasoning_and_escapes() {
        let tricky = "say \"hi\" to C:\\temp\\new\nline two";
        let args = serde_json::to_string(&json!({"value": tricky})).unwrap();
        let server = MockServer::start(vec![
            Reply::OpenAi(OpenAiReply::tool("c1", "ping_a", r#"{"value":"1"}"#).and_tool("c2", "ping_b", r#"{"value":"2"}"#).reasoning("reasoning_content", "two calls")),
            Reply::OpenAi(OpenAiReply::tool("c3", "ping_a", &args)),
        ])
        .await;
        let config = crate::config::ProviderConfig {
            protocol: crate::config::Protocol::Openai,
            base_url: server.url.clone(),
            auth: Some("none".into()),
            model: "m".into(),
            ..Default::default()
        };
        let client = ProviderClient::new(config).unwrap();
        let findings = probe(&client, "m").await;
        assert!(findings.iter().all(|f| f.ok), "{findings:?}");
        assert!(findings[1].detail.contains("reasoning_content"));
        assert_eq!(findings[2].detail, "valid JSON, exact");
    }
}
