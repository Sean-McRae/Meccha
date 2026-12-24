//! `POST /start` (Part A §11, §14): launch the stealth browser for the
//! calling client, or return the live session's contract unchanged when
//! that client already owns it.

use super::super::daemon_state::{now, DaemonState};
use super::super::dispatch::{Request, Response};
use super::super::launch::{self, LaunchConfig, ProfileMode, ProxyConfig};
use super::super::pyfmt::{py_repr, truthy};
use super::super::traits::ActionError;
use super::act::{action_docs, registry};
use super::bounded::raised;
use super::docs::{endpoint_docs, stream_client, stream_op_docs, valid_keys, STREAM_OPS};
use super::lock::client_id;
use super::signals::fresh_visual;
use super::stop::{cleanup_owned_profile_dir, kill_session_bounded, owned_profile_marker, run_teardown, KILL_TIMEOUT_S};
use super::{ControlState, ProfileNaming, Wiring};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The note on the idempotent path.
pub const ALREADY_RUNNING_NOTE: &str = "this client already owns a live session; nothing was restarted. Pass \
                                        force:true (or POST /stop first) for a fresh browser.";

/// The warning for the shared `anonymous` identity.
pub const ANONYMOUS_WARNING: &str = "no X-Pyris-Client header: every other header-less caller is this same \
                                     \"anonymous\" owner and can drive this session too. Send X-Pyris-Client: \
                                     <a-name-unique-to-your-process> on every request to hold the lock.";

/// pyris: `_proxy_raw`: an explicit `proxy` key (even falsy) wins; without
/// one, `PYRIS_PROXY`, then the previous session's proxy, then the config
/// file's.
pub fn proxy_raw(
    body: &Map<String, Value>,
    last_proxy: Option<&Value>,
    env_proxy: Option<String>,
    file_proxy: Option<&ProxyConfig>,
) -> Value {
    if let Some(v) = body.get("proxy") {
        return if truthy(v) { v.clone() } else { json!("") };
    }
    if let Some(p) = env_proxy.filter(|p| !p.is_empty()) {
        return json!(p);
    }
    if let Some(p) = last_proxy.filter(|p| truthy(p)) {
        return p.clone();
    }
    match file_proxy {
        Some(p) => json!({"server": p.server, "bypass": p.bypass, "username": p.username, "password": p.password}),
        None => json!(""),
    }
}

/// pyris: `_proxy_settings`: `None` for a falsy value; a string is the
/// server; a mapping gives `server/bypass/username/password` (each a string
/// or null; other keys ignored). Anything else fails like Python does.
pub fn proxy_settings(raw: &Value) -> Result<Option<ProxyConfig>, ActionError> {
    if !truthy(raw) {
        return Ok(None);
    }
    match raw {
        Value::String(s) => Ok(Some(ProxyConfig {
            server: s.clone(),
            ..Default::default()
        })),
        Value::Object(m) => {
            let field = |k: &str| -> Result<Option<String>, ActionError> {
                match m.get(k) {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::String(s)) => Ok(Some(s.clone())),
                    Some(other) => Err(ActionError::new(
                        "ValidationError",
                        format!("1 validation error for ProxySettings\n{k}\n  Input should be a valid string [input_value={}]", py_repr(other)),
                    )),
                }
            };
            Ok(Some(ProxyConfig {
                server: field("server")?.unwrap_or_default(),
                bypass: field("bypass")?,
                username: field("username")?,
                password: field("password")?,
            }))
        }
        other => Err(ActionError::new(
            "TypeError",
            format!("ProxySettings() argument after ** must be a mapping, not {}", py_type(other)),
        )),
    }
}

fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// pyris: `_default_headless(override)`: an explicit body value by Python
/// truthiness, else `PYRIS_HEADLESS` / the config file, else the display.
pub fn default_headless(over: Option<&Value>, configured: Option<bool>) -> bool {
    match over {
        Some(v) if !v.is_null() => truthy(v),
        _ => launch::resolve_headless(configured, |k| std::env::var(k).ok()),
    }
}

/// `tempfile.mkdtemp(prefix=...)` in the system temp dir: 8 characters of
/// `[a-z0-9_]`, mode 0700.
pub fn mkdtemp(prefix: &str) -> std::io::Result<PathBuf> {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let tmp = std::env::temp_dir();
    loop {
        let suffix: String = (0..8)
            .map(|_| CHARS[rand::random_range(0..CHARS.len())] as char)
            .collect();
        let p = tmp.join(format!("{prefix}{suffix}"));
        match std::fs::create_dir(&p) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700));
                }
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

/// pyris: `_headless_user_agent(chrome_path)`, cached per binary (a `None`
/// result too) like `_UA_CACHE`.
pub async fn headless_user_agent(state: &DaemonState, chrome: &Path) -> Option<String> {
    if let Some(hit) = state.ua_cache.lock().unwrap().get(chrome) {
        return hit.clone();
    }
    let ua = launch::chrome_major_version(chrome)
        .await
        .map(launch::headless_user_agent);
    state.ua_cache.lock().unwrap().insert(chrome.to_path_buf(), ua.clone());
    ua
}

/// pyris: `_start_contract(req, har, proxy_on)`: the whole surface, in
/// Pyris's key order.
pub fn start_contract(state: &DaemonState, har: &Value, proxy_on: bool) -> Map<String, Value> {
    let reg = registry(state);
    let mut actions = reg.names();
    actions.sort();
    let owner = state.owner.lock().unwrap().owner.clone();
    let wiring = state.ext::<Wiring>();
    let host = state.ext::<ControlState>().listen_host.lock().unwrap().clone();
    let owner_s = owner.clone().unwrap_or_else(|| "None".into());
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("har".into(), har.clone());
    out.insert("proxy".into(), json!(proxy_on));
    out.insert("actions".into(), json!(actions));
    out.insert("action_docs".into(), Value::Object(action_docs(reg.as_ref())));
    out.insert("stream_ops".into(), json!(STREAM_OPS));
    out.insert("stream_op_docs".into(), Value::Object(stream_op_docs()));
    out.insert("endpoints".into(), Value::Object(endpoint_docs()));
    out.insert("stream_client".into(), json!(stream_client(&wiring, host.as_deref(), &owner_s)));
    out.insert("keys".into(), json!(valid_keys(&wiring)));
    out.insert("client_id".into(), json!(owner));
    if owner.as_deref() == Some("anonymous") {
        out.insert("warning".into(), json!(ANONYMOUS_WARNING));
    }
    out
}

/// browser-use's `CliArgStr` check on every launch argument.
fn check_args(cfg: &LaunchConfig) -> Result<(), ActionError> {
    match cfg.extra_args.iter().find(|a| !a.starts_with("--")) {
        Some(a) => Err(ActionError::value(format!(
            "Invalid CLI argument: {a} (should start with --, e.g. --some-key=\"some value here\")"
        ))),
        None => Ok(()),
    }
}

/// pyris: `start` (POST /start).
pub async fn start(state: Arc<DaemonState>, req: Request) -> Response {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(r) => return r,
    };
    let caller = client_id(&req).to_string();
    let har = match body.get("har") {
        None => json!(state.paths.default_har.to_string_lossy()),
        Some(v) => v.clone(),
    };
    let _session = state.locks.session.lock().await;

    // The owner re-reading the contract mid-task must not lose its tab.
    let idempotent = {
        let s = state.session.lock().unwrap();
        let owner = state.owner.lock().unwrap().owner.clone();
        s.instance.is_some()
            && !body.get("force").is_some_and(truthy)
            && !s.browser_dead
            && owner.as_deref() == Some(caller.as_str())
            && !body.contains_key("proxy")
            && !body.contains_key("har")
    };
    if idempotent {
        let (cur_har, last_proxy, url) = {
            let s = state.session.lock().unwrap();
            (s.har.clone(), s.last_proxy.clone(), s.last_url.clone())
        };
        let mut out = start_contract(&state, &json!(cur_har), last_proxy.as_ref().is_some_and(truthy));
        out.insert("already_running".into(), json!(true));
        out.insert("url".into(), json!(url));
        out.insert("note".into(), json!(ALREADY_RUNNING_NOTE));
        return Response::ok(Value::Object(out));
    }

    kill_session_bounded(&state, KILL_TIMEOUT_S).await;
    cleanup_owned_profile_dir(&state);
    run_teardown(&state).await;
    *state.visual.lock().unwrap() = fresh_visual();

    let base = state.browser.config().clone();
    let last_proxy = state.session.lock().unwrap().last_proxy.clone();
    let env_proxy = std::env::var("PYRIS_PROXY").ok();
    let file_proxy = if env_proxy.as_deref().is_some_and(|p| !p.is_empty()) { None } else { base.proxy.as_ref() };
    let raw_proxy = proxy_raw(&body, last_proxy.as_ref(), env_proxy, file_proxy);
    let proxy = match proxy_settings(&raw_proxy) {
        Ok(p) => p,
        Err(e) => return raised(e),
    };
    let proxy_on = proxy.is_some();
    let har_path = match &har {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => {
            return raised(ActionError::new(
                "ValidationError",
                format!("1 validation error for BrowserProfile\nrecord_har_path\n  Input should be a valid path [input_value={}]", py_repr(other)),
            ))
        }
    };

    let naming = state.ext::<ControlState>().naming.lock().unwrap().clone();
    let mut cfg = base.clone();
    let mut owned: Option<PathBuf> = None;
    let user_data_dir = match &base.profile {
        ProfileMode::Persistent(p) => Some(p.clone()),
        ProfileMode::Temporary => match naming {
            ProfileNaming::Port(port) => match mkdtemp(&owned_profile_marker(port)) {
                Ok(d) => {
                    owned = Some(d.clone());
                    // Ours to remove (see cleanup_owned_profile_dir); the
                    // core must not delete it on its own.
                    cfg.profile = ProfileMode::Persistent(d.clone());
                    Some(d)
                }
                Err(e) => return raised(ActionError::new("OSError", e.to_string())),
            },
            // The core creates (and removes) a per-process directory.
            ProfileNaming::Process => None,
        },
    };
    state.session.lock().unwrap().owned_profile_dir = owned.clone();

    let headless = default_headless(body.get("headless"), base.headless);
    cfg.headless = Some(headless);
    cfg.proxy = proxy.filter(|p| !p.server.is_empty());
    if let Err(e) = check_args(&cfg) {
        cleanup_owned_profile_dir(&state);
        return raised(e);
    }
    match launch::find_chrome(cfg.chrome_path.as_deref()) {
        Ok(chrome) => {
            if cfg.user_agent.is_none() && headless {
                cfg.user_agent = headless_user_agent(&state, &chrome).await;
            }
            cfg.chrome_path = Some(chrome);
        }
        Err(e) => {
            cleanup_owned_profile_dir(&state);
            return raised(ActionError::from(e));
        }
    }

    let inst = match state.browser.start_with(&cfg).await {
        Ok(i) => i,
        Err(e) => {
            cleanup_owned_profile_dir(&state);
            return raised(ActionError::from(e));
        }
    };
    state.console_log.lock().unwrap().clear();
    let wiring = state.ext::<Wiring>();
    for hook in wiring.on_start() {
        hook(state.clone(), inst.clone(), har_path.clone()).await;
    }
    let tools = wiring.build_registry();
    *state.ext::<ControlState>().tools.write().unwrap() = Some(tools);
    // The start hooks may have replaced a source (index, frame store).
    super::link_packages(&state);
    // One FileSystem per session: its construction empties its data dir.
    let fs_dir = state.paths.file_system_data_dir();
    let _ = std::fs::remove_dir_all(&fs_dir);
    let _ = std::fs::create_dir_all(&fs_dir);

    let udd = user_data_dir.unwrap_or_else(|| inst.user_data_dir().to_path_buf());
    {
        let mut s = state.session.lock().unwrap();
        s.instance = Some(inst.clone());
        s.browser_dead = false;
        s.user_data_dir = Some(udd.clone());
        s.har = har_path;
        s.last_url = None;
        s.last_action_signal = None;
        s.last_proxy = truthy(&raw_proxy).then(|| raw_proxy.clone());
        if owned.is_none() && inst.profile_is_temporary() {
            s.owned_profile_dir = Some(udd);
        }
    }
    {
        let t = now();
        let mut o = state.owner.lock().unwrap();
        o.owner = Some(caller);
        o.co_drivers.clear();
        o.owner_since = Some(t);
        o.owner_last_seen = Some(t);
        o.owner_last_beat = None;
        o.owner_beats = 0;
    }
    Response::ok(Value::Object(start_contract(&state, &har, proxy_on)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_raw_presence_rules() {
        let body = |v: Value| v.as_object().unwrap().clone();
        let last = json!("http://last:1");
        assert_eq!(proxy_raw(&body(json!({"proxy": null})), Some(&last), None, None), json!(""));
        assert_eq!(proxy_raw(&body(json!({"proxy": 0})), Some(&last), None, None), json!(""));
        assert_eq!(proxy_raw(&body(json!({"proxy": "http://p:2"})), Some(&last), None, None), json!("http://p:2"));
        assert_eq!(proxy_raw(&body(json!({})), Some(&last), Some("http://env:3".into()), None), json!("http://env:3"));
        assert_eq!(proxy_raw(&body(json!({})), Some(&last), Some(String::new()), None), last);
        assert_eq!(proxy_raw(&body(json!({})), None, None, None), json!(""));
    }

    #[test]
    fn proxy_settings_shapes() {
        assert_eq!(proxy_settings(&json!("")).unwrap(), None);
        assert_eq!(proxy_settings(&json!("http://h:1")).unwrap().unwrap().server, "http://h:1");
        let p = proxy_settings(&json!({"bypass": "x", "junk": 1})).unwrap().unwrap();
        assert_eq!(p.server, "");
        assert_eq!(p.bypass.as_deref(), Some("x"));
        assert_eq!(proxy_settings(&json!([1])).unwrap_err().type_name, "TypeError");
        assert_eq!(proxy_settings(&json!({"server": 5})).unwrap_err().type_name, "ValidationError");
    }

    #[test]
    fn headless_override_is_python_truthy() {
        assert!(default_headless(Some(&json!("false")), Some(false)));
        assert!(!default_headless(Some(&json!(0)), Some(true)));
        assert!(default_headless(Some(&Value::Null), Some(true)));
        assert!(!default_headless(None, Some(false)));
    }

    #[test]
    fn mkdtemp_shape() {
        let d = mkdtemp("browser-use-user-data-dir-pyris-test-").unwrap();
        let name = d.file_name().unwrap().to_string_lossy().to_string();
        let suffix = name.strip_prefix("browser-use-user-data-dir-pyris-test-").unwrap();
        assert_eq!(suffix.len(), 8);
        assert!(suffix.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
