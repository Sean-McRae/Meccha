//! The passive startup probe over the network: the model list, then the
//! extra endpoints the detected server kind asks for in the table
//! (`/props`, `/api/show`, `/api/ps`). Short timeouts; anything that does
//! not answer is noted and skipped. No model tokens are spent.

use super::ProviderClient;
use crate::models::probe::{self as mp, ProbeReport, ProbedModel};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Per request: a slow or absent endpoint must not hold up startup.
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);

/// The server's root (`http://host:port`) without `/v1` or an endpoint.
pub fn server_root(base_url: &str) -> String {
    let mut base = base_url.trim_end_matches('/').to_string();
    for suffix in ["/chat/completions", "/messages", "/v1"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped.to_string();
        }
    }
    base
}

impl ProviderClient {
    async fn probe_get(&self, url: &str) -> Result<Value, String> {
        let headers = self.headers().map_err(|e| e.to_string())?;
        let response = self.client.get(url).headers(headers).timeout(PROBE_TIMEOUT).send().await.map_err(|e| super::network_error_text(&e))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        serde_json::from_str(&text).map_err(|_| "not JSON".to_string())
    }

    async fn probe_post(&self, url: &str, body: &Value) -> Result<Value, String> {
        let headers = self.headers().map_err(|e| e.to_string())?;
        let response =
            self.client.post(url).headers(headers).json(body).timeout(PROBE_TIMEOUT).send().await.map_err(|e| super::network_error_text(&e))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        serde_json::from_str(&text).map_err(|_| "not JSON".to_string())
    }

    /// Ask the server about itself and `model`.
    pub async fn probe_server(&self, model: &str) -> ProbeReport {
        let started = Instant::now();
        let mut report = ProbeReport {
            base_url: self.config.base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            fetched_at: chrono::Utc::now().timestamp(),
            rev: mp::PROBE_REV,
            ..Default::default()
        };
        match self.probe_get(&self.config.models_endpoint()).await {
            Ok(body) => {
                report.listed = true;
                mp::parse_model_list(&body, &mut report);
            }
            Err(err) => report.notes.push(format!("model list: {err}")),
        }
        let root = server_root(&self.config.base_url);
        let mut steps = self.models.probe_steps(&report);
        // A list that identifies no server kind: ask `/props` too (one
        // cheap request; llama.cpp-based servers answer it).
        if report.listed && self.models.kind_for(Some(&report)).is_none() && !steps.iter().any(|s| s == "props") {
            steps.push("props".to_string());
        }
        for step in steps {
            match step.as_str() {
                "props" => match self.probe_get(&format!("{root}/props")).await {
                    Ok(body) => report.props = mp::parse_props(&body),
                    Err(err) => report.notes.push(format!("/props: {err}")),
                },
                "ollama_show" => match self.probe_post(&format!("{root}/api/show"), &json!({"model": model})).await {
                    Ok(body) => {
                        let index = match report.models.iter().position(|m| m.id == model) {
                            Some(i) => i,
                            None => {
                                report.models.push(ProbedModel { id: model.to_string(), ..Default::default() });
                                report.models.len() - 1
                            }
                        };
                        let entry = &mut report.models[index];
                        mp::parse_ollama_show(&body, entry);
                        if let (Some(trained), false) = (entry.trained_window, self.models.is_rejected(super::ollama::NATIVE)) {
                            let room = super::ollama::window(trained, entry.token_bytes, super::ollama::free_memory(&root));
                            entry.served_window = Some(room.max(entry.served_window.unwrap_or(0)).min(trained));
                        }
                    }
                    Err(err) => report.notes.push(format!("/api/show: {err}")),
                },
                "ollama_ps" => match self.probe_get(&format!("{root}/api/ps")).await {
                    Ok(body) => report.ollama_loaded_ctx = mp::parse_ollama_ps(&body, model),
                    Err(err) => report.notes.push(format!("/api/ps: {err}")),
                },
                other => report.notes.push(format!("unknown probe step `{other}`")),
            }
        }
        // Still no window, and a server Meccha has no entry for: many state
        // it in their health answer.
        if report.listed && report.models.len() <= 1 && report.served_window(model).is_none() && self.models.kind_for(Some(&report)).is_none() {
            if let Ok(body) = self.probe_get(&format!("{root}/health")).await {
                report.server_window = mp::parse_server_window(&body);
            }
        }
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        report
    }

    /// The session's probe: a fresh cached one, else a new one (saved).
    /// `MECCHA_MODEL_PROBE=0` turns probing off; `refresh` forces it.
    pub async fn start_session(&self, model: &str, refresh: bool) -> Option<std::sync::Arc<ProbeReport>> {
        let mode = std::env::var("MECCHA_MODEL_PROBE").unwrap_or_default();
        if mode.trim() == "0" || mode.eq_ignore_ascii_case("off") {
            return None;
        }
        let refresh = refresh || mode.eq_ignore_ascii_case("refresh");
        let now = chrono::Utc::now().timestamp();
        let report = match (!refresh).then(|| mp::load_cached(&self.config.base_url, model, now)).flatten() {
            Some(cached) => cached,
            None => {
                let fresh = self.probe_server(model).await;
                if fresh.listed {
                    mp::save_cached(&fresh);
                }
                fresh
            }
        };
        let mut report = report;
        report.server_kind = self.models.kind_for(Some(&report));
        self.models.set_probe(report);
        self.models.probe_report()
    }
}

impl ProviderClient {
    /// Ask the server again what window it serves `model` with, now: it may
    /// have been restarted with another one, or `model` may be new to this
    /// session. Only the window is taken from the answer; the rest of the
    /// profile stays fixed for the session. Nothing happens in a session
    /// that does not probe.
    pub async fn refresh_window(&self, model: &str) {
        if self.models.probe_report().is_none() {
            return;
        }
        let report = self.probe_server(model).await;
        if report.listed {
            mp::save_cached(&report);
            self.models.state_window(model, report.served_window(model));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Protocol, ProviderConfig};
    use crate::mock_server::{MockServer, Reply};

    fn client(url: &str, protocol: Protocol) -> ProviderClient {
        ProviderClient::new(ProviderConfig { protocol, base_url: url.into(), auth: Some("none".into()), model: "m".into(), ..ProviderConfig::default() }).unwrap()
    }

    #[test]
    fn roots_drop_api_suffixes() {
        assert_eq!(server_root("http://h:8080/v1"), "http://h:8080");
        assert_eq!(server_root("http://h:8080/v1/chat/completions"), "http://h:8080");
        assert_eq!(server_root("http://h:8080/"), "http://h:8080");
    }

    #[tokio::test]
    async fn a_llama_server_reports_its_slot_window_and_slots() {
        let server = MockServer::start(vec![Reply::Text("unused".into())]).await;
        server.route("/v1/models", json!({"data": [{"id": "/m/Qwen3-8B-Q4_K_M.gguf", "owned_by": "llamacpp", "meta": {"n_ctx_train": 40960}}]}));
        server.route("/props", json!({"default_generation_settings": {"n_ctx": 12288}, "total_slots": 2, "chat_template": "<|im_start|>", "build_info": "b1"}));
        let client = client(&server.url, Protocol::Openai);
        let report = client.probe_server("qwen3-8b").await;
        assert!(report.listed, "{:?}", report.notes);
        assert_eq!(report.props.as_ref().and_then(|p| p.total_slots), Some(2));
        client.models.set_probe(report);
        let resolved = client.models.resolve("qwen3-8b");
        assert_eq!(resolved.profile.server.as_deref(), Some("llama_cpp"));
        assert_eq!(resolved.profile.limits.window(), 12_288);
        assert!(resolved.profile.matched.contains(&"qwen3".to_string()));
        assert_eq!(client.models.slot_for("qwen3-8b", crate::models::Lane::Main), Some(0));
        let paths = server.paths.lock().unwrap().clone();
        assert_eq!(paths, vec!["GET /v1/models", "GET /props"], "no model tokens spent");
    }

    #[tokio::test]
    async fn an_ollama_server_is_asked_for_the_loaded_context() {
        let server = MockServer::start(vec![]).await;
        // Detected by owned_by; the port rule needs 11434, which a test
        // cannot bind.
        server.route("/v1/models", json!({"object": "list", "data": [{"id": "qwen3:8b", "object": "model", "owned_by": "library"}]}));
        server.route("/api/show", json!({"model_info": {"qwen3.context_length": 40960}, "capabilities": ["tools", "thinking"]}));
        server.route("/api/ps", json!({"models": [{"name": "qwen3:8b", "context_length": 8192}]}));
        let client = client(&server.url, Protocol::Openai);
        let report = client.probe_server("qwen3:8b").await;
        assert_eq!(report.ollama_loaded_ctx, Some(8192));
        client.models.set_probe(report);
        let resolved = client.models.resolve("qwen3:8b");
        assert_eq!(resolved.profile.server.as_deref(), Some("ollama"));
        // What is loaded now is not the limit: each request asks for its room.
        assert_eq!(resolved.profile.limits.window(), 32_768);
        // The model's recommended sampling outranks the server's default.
        assert_eq!(resolved.profile.sampling.mode, crate::models::SamplingMode::Set);
        assert_eq!(resolved.profile.sampling.temperature, Some(0.6));
        assert_eq!(resolved.source("sampling.mode"), "model:qwen3");
    }

    #[tokio::test]
    async fn a_server_that_states_its_window_only_in_its_health_answer_is_believed() {
        let server = MockServer::start(vec![]).await;
        server.route("/v1/models", json!({"object": "list", "data": [{"id": "house-model", "object": "model", "owned_by": "house"}]}));
        server.route("/health", json!({"status": "ok", "sessions": 2, "context": 524288}));
        let client = client(&server.url, Protocol::Anthropic);
        let report = client.probe_server("house-model").await;
        assert_eq!(report.server_window, Some(524_288), "{:?}", report.notes);
        client.models.set_probe(report);
        assert_eq!(client.models.window("house-model"), 524_288);
        // Restarted with another window: asking again follows it both ways.
        server.route("/health", json!({"status": "ok", "context": 131072}));
        client.refresh_window("house-model").await;
        assert_eq!(client.models.window("house-model"), 131_072);
        server.route("/health", json!({"status": "ok", "context": 1048576}));
        client.refresh_window("house-model").await;
        assert_eq!(client.models.window("house-model"), 1_048_576);
    }

    #[tokio::test]
    async fn an_unreachable_server_leaves_a_note_and_the_fallback() {
        let server = MockServer::start(vec![Reply::Status { code: 404, headers: vec![], body: "{}".into() }]).await;
        let client = client(&server.url, Protocol::Anthropic);
        let report = client.probe_server("my-model").await;
        assert!(!report.listed);
        assert!(!report.notes.is_empty());
        client.models.set_probe(report);
        assert_eq!(client.models.window("my-model"), 32_768);
    }
}
