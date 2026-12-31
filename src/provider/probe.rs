//! The passive startup probe over the network: the model list, then the
//! extra endpoints the detected server kind asks for in the table
//! (`/props`, `/api/show`, `/api/ps`). Short timeouts; anything that does
//! not answer is noted and skipped. No model tokens are spent.

use super::ProviderClient;
use crate::models::probe::{self as mp, ProbeReport, ProbedModel};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Per request: a slow or absent endpoint must not hold up the first prompt.
const PROBE_TIMEOUT: Duration = Duration::from_millis(4000);

/// A server that was too busy for that is asked again while the session goes
/// on, with so much time, and so long after it.
const LATER: [Duration; 5] = [Duration::from_secs(30), Duration::from_secs(60), Duration::from_secs(120), Duration::from_secs(240), Duration::from_secs(480)];

const TOO_LATE: &str = "no answer in time";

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
        if err.is_timeout() && !err.is_connect() {
            return TOO_LATE.to_string();
        }
        let text = super::network_error_text(err);
        if err.is_connect() {
            self.reach.unreachable(&self.config.model, &super::ProviderError::Connect(text.clone()));
        }
        text
    }

    async fn probe_get(&self, url: &str, most: Duration) -> Result<Value, String> {
        let headers = self.headers().map_err(|e| e.to_string())?;
        let response = self.client.get(url).headers(headers).timeout(most).send().await.map_err(|e| self.not_there(&e))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| self.not_there(&e))?;
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        serde_json::from_str(&text).map_err(|_| "not JSON".to_string())
    }

    async fn probe_post(&self, url: &str, body: &Value, most: Duration) -> Result<Value, String> {
        let headers = self.headers().map_err(|e| e.to_string())?;
        let response =
            self.client.post(url).headers(headers).json(body).timeout(most).send().await.map_err(|e| self.not_there(&e))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| self.not_there(&e))?;
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        serde_json::from_str(&text).map_err(|_| "not JSON".to_string())
    }

    /// The extra endpoints of `steps`, at the same time.
    async fn probe_all(&self, root: &str, model: &str, steps: &[String], most: Duration) -> Vec<(String, Result<Value, String>)> {
        futures_util::future::join_all(steps.iter().map(|step| async move {
            let answer = match step.as_str() {
                "props" => self.probe_get(&format!("{root}/props"), most).await,
                "ollama_show" => self.probe_post(&format!("{root}/api/show"), &json!({"model": model}), most).await,
                "ollama_ps" => self.probe_get(&format!("{root}/api/ps"), most).await,
                _ => Ok(Value::Null),
            };
            (step.clone(), answer)
        }))
        .await
    }

    /// Ask the server about itself and `model`.
    pub async fn probe_server(&self, model: &str) -> ProbeReport {
        self.probe_within(model, PROBE_TIMEOUT).await
    }

    /// With so much time for each question.
    async fn probe_within(&self, model: &str, most: Duration) -> ProbeReport {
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
        let health = async { if unnamed { Some(self.probe_get(&format!("{root}/health"), most).await) } else { None } };
        let endpoint = self.config.models_endpoint();
        let (list, early, health) = tokio::join!(self.probe_get(&endpoint, most), self.probe_all(&root, model, &asked, most), health);
        let too_late = |answer: &Result<Value, String>| answer.as_ref().is_err_and(|e| e == TOO_LATE);
        report.late = too_late(&list) || health.as_ref().is_some_and(too_late) || early.iter().any(|(_, answer)| too_late(answer));
        let health = health.and_then(Result::ok);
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
        let late = self.probe_all(&root, model, &missing, most).await;
        report.late |= late.iter().any(|(_, answer)| too_late(answer));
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
        if report.listed && report.served_window(model).is_none() && !known(&report) {
            report.server_window = health.as_ref().and_then(mp::parse_server_window);
        }
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        report
    }

    /// What the server said about itself a short while ago. One on this
    /// machine or in the house may run with another window by now and answers
    /// at once when it is asked; a service far away says the same for weeks.
    pub fn remembered(&self, model: &str) -> Option<ProbeReport> {
        let now = chrono::Utc::now().timestamp();
        let known = mp::load_cached(&self.config.base_url, model, now)?;
        (known.is_fresh(now) || !crate::swarm::is_local_endpoint(&self.config.base_url)).then_some(known)
    }

    /// Have what is remembered from longer ago said anew, for the next
    /// session: this one does not wait for it.
    pub fn ask_again(&self, model: &str, known: &ProbeReport) {
        if known.is_fresh(chrono::Utc::now().timestamp()) {
            return;
        }
        let (provider, model) = (self.duplicate(), model.to_string());
        tokio::spawn(async move {
            let fresh = provider.probe_server(&model).await;
            fresh.remember(&model);
        });
    }

    /// A busy server that did not say its window in time is asked until it
    /// does, so that the session need not go on with a guess.
    fn ask_until_told(&self, model: &str) {
        let (provider, model) = (self.duplicate(), model.to_string());
        tokio::spawn(async move {
            for (n, most) in LATER.into_iter().enumerate() {
                let report = provider.probe_within(&model, most).await;
                if !report.owes_window(&model) {
                    report.remember(&model);
                    if !provider.models.asked_again(&model) {
                        provider.models.state_window(&model, report.served_window(&model));
                    }
                    return;
                }
                if n + 1 == LATER.len() && report.listed {
                    // It never answers that one.
                    mp::save_cached(&report);
                    return;
                }
                tokio::time::sleep(most).await;
                if provider.models.asked_again(&model) {
                    return;
                }
            }
        });
    }

    /// The session's probe: a fresh cached one, else a new one (saved).
    /// `MECCHA_MODEL_PROBE=0` turns probing off; `refresh` forces it.
    pub async fn start_session(&self, model: &str, refresh: bool) -> Option<std::sync::Arc<ProbeReport>> {
        let mode = std::env::var("MECCHA_MODEL_PROBE").unwrap_or_default();
        if mode.trim() == "0" || mode.eq_ignore_ascii_case("off") {
            return None;
        }
        let refresh = refresh || mode.eq_ignore_ascii_case("refresh");
        let report = match (!refresh).then(|| self.remembered(model)).flatten() {
            Some(cached) => {
                self.ask_again(model, &cached);
                cached
            }
            None => {
                let mut fresh = self.probe_server(model).await;
                fresh.remember(model);
                if fresh.owes_window(model) {
                    self.ask_until_told(model);
                    // Until then what it said the last time, not a guess.
                    let before = mp::load_cached(&self.config.base_url, model, chrono::Utc::now().timestamp());
                    fresh.server_window = before.and_then(|b| b.served_window(model));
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
        // A session that has only a guess waits longer: it is about to give
        // up what it remembers.
        let most = if self.models.stated_window(model).is_some() { PROBE_TIMEOUT } else { LATER[0] };
        let report = self.probe_within(model, most).await;
        if report.listed {
            report.remember(model);
            self.models.state_window(model, report.served_window(model));
        }
    }
}

impl ProbeReport {
    /// Kept for the next sessions, unless its window may still come.
    fn remember(&self, model: &str) {
        if self.listed && !self.owes_window(model) {
            mp::save_cached(self);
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

    /// How a server is asked to sample that says `list`, `props` and `show` of
    /// itself, with `sampling` in the person's settings.
    async fn sent(list: Value, props: Option<Value>, show: Option<Value>, sampling: Value) -> Value {
        let server = MockServer::start(vec![]).await;
        let mut item = json!({"id": "house-model", "object": "model", "owned_by": if show.is_some() { "library" } else { "house" }});
        item.as_object_mut().unwrap().extend(list.as_object().unwrap().clone());
        server.route("/v1/models", json!({"object": "list", "data": [item]}));
        if let Some(props) = props {
            server.route("/props", json!({"default_generation_settings": props, "total_slots": 1}));
        }
        if let Some(show) = show {
            server.route("/api/show", json!({"parameters": show}));
        }
        let config = ProviderConfig { protocol: Protocol::Openai, base_url: server.url.clone(), auth: Some("none".into()), model: "house-model".into(), profile: Some(json!({"sampling": sampling})), ..ProviderConfig::default() };
        let client = ProviderClient::new(config).unwrap();
        client.models.set_probe(client.probe_server("house-model").await);
        let sampling = client.models.resolve("house-model").profile.sampling.clone();
        let mut out = json!({"mode": sampling.mode});
        for (key, value) in [("temperature", json!(sampling.temperature)), ("top_p", json!(sampling.top_p)), ("top_k", json!(sampling.top_k)), ("min_p", json!(sampling.min_p))] {
            if !value.is_null() {
                out[key] = value;
            }
        }
        out
    }

    #[tokio::test]
    async fn how_the_server_samples_goes_before_meccha_and_after_the_person() {
        let on = || json!({"follow_server": true});
        let ours = json!({"mode": "set", "temperature": 0.7, "top_p": 0.95});
        let (runs, theirs) = (json!({"n_ctx": 8192, "params": {"temperature": 0.6000000238418579, "top_p": 0.8, "top_k": 20, "min_p": 0.0}}), json!({"mode": "set", "temperature": 0.6, "top_p": 0.8, "top_k": 20, "min_p": 0.0}));
        assert_eq!(sent(json!({}), Some(runs.clone()), None, on()).await, theirs, "what runs there");
        assert_eq!(sent(json!({}), Some(runs.clone()), None, json!({})).await, ours, "off until it is switched on");
        // In the list of the models, under whatever name.
        for name in ["default_parameters", "sampling", "generation_config"] {
            let list = json!({"details": {name: {"temperature": 0.6, "top_p": 0.8, "top_k": 20, "min_p": 0.0}}});
            assert_eq!(sent(list, None, None, on()).await, theirs, "{name}");
        }
        // The person's own go first, each for itself.
        let set = sent(json!({}), Some(runs), None, json!({"follow_server": true, "temperature": 0.3})).await;
        assert_eq!((&set["temperature"], &set["top_p"]), (&json!(0.3), &json!(0.8)));
        // As text, with other settings around it. That server samples so by
        // itself, and is left to it.
        let show = sent(json!({}), None, Some(json!("num_ctx 4096\ntemperature 0.4\nstop \"<end>\"")), on()).await;
        assert_eq!((&show["mode"], &show["temperature"]), (&json!("server_default"), &json!(0.4)));
    }

    #[tokio::test]
    async fn a_server_that_says_nothing_nonsense_or_greedy_changes_nothing() {
        let on = || json!({"follow_server": true});
        let ours = json!({"mode": "set", "temperature": 0.7, "top_p": 0.95});
        let said = [
            json!({}),
            json!({"temperature": null}),
            json!({"temperature": "warm"}),
            json!({"temperature": {"min": 0, "max": 2}}),
            json!({"temperature": true, "top_p": 0.5}),
            json!({"top_p": 0.5}),
            json!({"temperature": 90}),
            json!({"temperature": 0.6, "top_p": 7}),
            json!({"temperature": 0.6, "top_k": 2.5}),
            json!({"temperature": 0.6, "min_p": -3}),
            // Greedy, in all the ways to say it.
            json!({"temperature": 0}),
            json!({"temperature": -1}),
            json!({"temperature": 0.8, "top_k": 1}),
            json!({"temperature": 0.8, "top_p": 0}),
        ];
        for props in said {
            assert_eq!(sent(json!({}), Some(props.clone()), None, on()).await, ours, "{props}");
            assert_eq!(sent(json!({"sampling": props.clone()}), None, None, on()).await, ours, "{props} in the list");
        }
        // One that would be left to itself, and is greedy then, is told.
        assert_eq!(sent(json!({}), None, Some(json!("temperature 0")), on()).await, ours);
        assert_eq!(sent(json!({}), None, Some(json!("temperature 0")), json!({})).await["mode"], "server_default");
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

    /// A server with one place that is at work does not answer in time, and
    /// says its window later.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_busy_server_is_asked_again_and_its_window_taken() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let still = busy.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (mut stream, still) = (stream.unwrap(), still.clone());
                std::thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                    let first = lines.next().unwrap_or_default();
                    lines.take_while(|line| !line.is_empty()).for_each(drop);
                    let (code, body) = match first.split(' ').nth(1).unwrap_or("") {
                        "/v1/models" => (200, r#"{"data": [{"id": "slow-one", "owned_by": "house"}]}"#),
                        "/health" => (200, r#"{"status": "ok", "context": 262144}"#),
                        _ => (404, "{}"),
                    };
                    if body.contains("context") && still.load(std::sync::atomic::Ordering::SeqCst) {
                        // Until the one who asked goes away.
                        let _ = stream.read(&mut [0; 1]);
                        return;
                    }
                    let _ = write!(stream, "HTTP/1.1 {code} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                });
            }
        });
        let client = client(&url, Protocol::Openai);
        let free = async {
            tokio::time::sleep(PROBE_TIMEOUT - Duration::from_millis(500)).await;
            busy.store(false, std::sync::atomic::Ordering::SeqCst);
        };
        let (report, ()) = tokio::join!(client.start_session("slow-one", true), free);
        let report = report.expect("probing is on");
        assert!(report.listed && report.late && report.elapsed_ms < 9_000, "{report:?}");
        assert!(mp::load_cached(&client.config.base_url, "slow-one", chrono::Utc::now().timestamp()).is_none(), "half an answer is not kept");
        for _ in 0..200 {
            if client.models.window("slow-one") == 262_144 {
                let kept = mp::load_cached(&client.config.base_url, "slow-one", chrono::Utc::now().timestamp());
                assert_eq!(kept.and_then(|k| k.served_window("slow-one")), Some(262_144));
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still {}", client.models.window("slow-one"));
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
