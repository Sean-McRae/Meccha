//! The passive startup probe over the network: the model list, then the
//! extra endpoints the detected server kind asks for in the table
//! (`/props`, `/api/show`, `/api/ps`). Short timeouts; anything that does
//! not answer is noted and skipped. No model tokens are spent.

use super::ProviderClient;
use crate::models::probe::{self as mp, ProbeReport, ProbedModel};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Per request. Nobody waits that long: see [`FIRST`] and [`AGAIN`].
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the first prompt waits for a server nothing is known of; what it
/// answers later still counts.
const FIRST: Duration = Duration::from_millis(if cfg!(test) { 600 } else { 6_000 });
/// The same where its last answer is known: enough for one nearby, which may
/// have been started anew with another window.
const AGAIN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 500 });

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
    /// The error as text; one that means no connection is remembered.
    fn not_there(&self, err: &reqwest::Error) -> String {
        let text = super::network_error_text(err);
        if err.is_connect() {
            self.reach.unreachable(&self.config.model, &super::ProviderError::Connect(text.clone()));
        }
        text
    }

    async fn probe_get(&self, url: &str) -> Result<Value, String> {
        let headers = self.headers().map_err(|e| e.to_string())?;
        let response = self.client().get(url).headers(headers).timeout(PROBE_TIMEOUT).send().await.map_err(|e| self.not_there(&e))?;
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
            self.client().post(url).headers(headers).json(body).timeout(PROBE_TIMEOUT).send().await.map_err(|e| self.not_there(&e))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        serde_json::from_str(&text).map_err(|_| "not JSON".to_string())
    }

    /// The extra endpoints of `steps`, at the same time.
    async fn probe_all(&self, root: &str, model: &str, steps: &[String]) -> Vec<(String, Result<Value, String>)> {
        futures_util::future::join_all(steps.iter().map(|step| async move {
            let answer = match step.as_str() {
                "props" => self.probe_get(&format!("{root}/props")).await,
                "ollama_show" => self.probe_post(&format!("{root}/api/show"), &json!({"model": model})).await,
                "ollama_ps" => self.probe_get(&format!("{root}/api/ps")).await,
                _ => Ok(Value::Null),
            };
            (step.clone(), answer)
        }))
        .await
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
        let root = server_root(&self.config.base_url);
        let known = |report: &ProbeReport| self.models.kind_for(Some(report)).is_some();
        // What the address alone says is asked for together with the list. Of
        // a server nobody can name, the two that say most: a busy one takes
        // its time for each.
        let mut asked = self.models.probe_steps(&report);
        let unnamed = !known(&report);
        if unnamed && !asked.iter().any(|s| s == "props") {
            asked.push("props".to_string());
        }
        let health = async { if unnamed { self.probe_get(&format!("{root}/health")).await.ok() } else { None } };
        let endpoint = self.config.models_endpoint();
        let (list, early, health) = tokio::join!(self.probe_get(&endpoint), self.probe_all(&root, model, &asked), health);
        match list {
            Ok(body) => {
                report.listed = true;
                mp::parse_model_list(&body, &mut report);
            }
            Err(err) => report.notes.push(format!("model list: {err}")),
        }
        let mut steps = self.models.probe_steps(&report);
        // A list that identifies no server kind: ask `/props` too (one
        // cheap request; llama.cpp-based servers answer it).
        if report.listed && !known(&report) && !steps.iter().any(|s| s == "props") {
            steps.push("props".to_string());
        }
        let missing: Vec<String> = steps.iter().filter(|s| !asked.contains(s)).cloned().collect();
        let late = self.probe_all(&root, model, &missing).await;
        for (step, answer) in early.into_iter().chain(late).filter(|(step, _)| steps.contains(step)) {
            match (step.as_str(), answer) {
                ("props", Ok(body)) => report.props = mp::parse_props(&body),
                ("ollama_show", Ok(body)) => {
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
                ("ollama_ps", Ok(body)) => report.ollama_loaded_ctx = mp::parse_ollama_ps(&body, model),
                (step, Ok(_)) => report.notes.push(format!("unknown probe step `{step}`")),
                (step, Err(err)) => report.notes.push(format!("{step}: {err}")),
            }
        }
        // Still no window, and a server Meccha has no entry for: many state
        // it in their health answer.
        if report.listed && report.models.len() <= 1 && report.served_window(model).is_none() && !known(&report) {
            report.server_window = health.as_ref().and_then(mp::parse_server_window);
        }
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        report
    }

    /// What the server said about itself a short while ago.
    pub fn remembered(&self, model: &str) -> Option<ProbeReport> {
        let now = chrono::Utc::now().timestamp();
        mp::load_cached(&self.config.base_url, model, now).filter(|report| report.is_fresh(now))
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
        let known = if refresh { None } else { mp::load_cached(&self.config.base_url, model, now) };
        let mut report = match known {
            Some(known) if known.is_fresh(now) => known,
            known => self.ask_beside(model, if known.is_some() { AGAIN } else { FIRST }).await.or(known).unwrap_or_else(|| ProbeReport {
                base_url: self.config.base_url.trim_end_matches('/').to_string(),
                model: model.to_string(),
                fetched_at: now,
                rev: mp::PROBE_REV,
                notes: vec!["model list: no answer yet".to_string()],
                ..Default::default()
            }),
        };
        report.server_kind = self.models.kind_for(Some(&report));
        self.models.set_probe(report);
        self.models.probe_report()
    }

    /// Ask the server and wait `patience` for it. An answer that comes later
    /// is kept for the next session; this one takes the window from it, as in
    /// [`Self::refresh_window`]. `None` when there is none so far, or none
    /// better than what is known.
    async fn ask_beside(&self, model: &str, patience: Duration) -> Option<ProbeReport> {
        let (client, asked) = (self.duplicate(), model.to_string());
        let (answer, mut come) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let report = client.probe_server(&asked).await;
            if report.listed {
                mp::save_cached(&report);
            }
            if let Err(late) = answer.send(report) {
                if late.listed {
                    client.models.state_window(&asked, late.served_window(&asked));
                }
            }
        });
        let report = tokio::time::timeout(patience, &mut come).await.ok()?.ok()?;
        Some(report).filter(|report| report.listed || patience == FIRST)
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
        // All at once, so in any order.
        let mut paths = server.paths.lock().unwrap().clone();
        paths.sort();
        assert_eq!(paths, vec!["GET /health", "GET /props", "GET /v1/models"], "no model tokens spent");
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

    /// A line on which the model list takes longer than anybody waits: the
    /// first session learns the window when it comes, the next one begins
    /// with it.
    #[tokio::test]
    async fn an_answer_that_comes_late_is_not_lost() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = crate::mock_server::listener();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut head = [0u8; 4096];
                    let n = stream.read(&mut head).await.unwrap_or(0);
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    let (code, body) = if head[..n].starts_with(b"GET /v1/models") { (200, r#"{"data": [{"id": "far", "context_length": 524288}]}"#) } else { (404, "{}") };
                    let _ = stream.write_all(format!("HTTP/1.1 {code} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        let first = client(&url, Protocol::Openai);
        let began = Instant::now();
        assert!(!first.start_session("far", false).await.unwrap().listed);
        assert!(began.elapsed() < Duration::from_millis(850), "{:?}", began.elapsed());
        let until = Instant::now() + Duration::from_secs(6);
        while first.models.window("far") != 524_288 {
            assert!(Instant::now() < until, "the late answer was lost");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Long ago by now: used at once, and asked again beside it.
        let mut old = first.remembered("far").unwrap();
        old.fetched_at -= 86_400;
        mp::save_cached(&old);
        let next = client(&url, Protocol::Openai);
        assert!(next.remembered("far").is_none());
        let began = Instant::now();
        assert!(next.start_session("far", false).await.unwrap().listed);
        assert!(began.elapsed() < Duration::from_millis(550), "{:?}", began.elapsed());
        assert_eq!(next.models.window("far"), 524_288);
        while next.remembered("far").is_none() {
            assert!(Instant::now() < until + Duration::from_secs(6), "not asked again");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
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
