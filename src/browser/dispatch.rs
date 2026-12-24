//! The one entry point for every contract endpoint: a [`Request`] in, a
//! [`Response`] out. The Meccha `Browser` tool (`src/tools/browser.rs`)
//! and the optional loopback HTTP/WS listener (the control package `control::http`) both call
//! [`Router::dispatch`], so the two surfaces cannot drift.
//!
//! [`ROUTES`] is the contract's router table in registration order (that order is
//! also the `endpoints` list in the /start contract). [`Router::with_stubs`]
//! answers every route with `501` naming the package that owns it; each
//! package installs its handlers with [`Router::set`] from its own module
//! (e.g. `dom::install(&mut router)`), and the control package composes them.
//!
//! Semantics kept from aiohttp: the middleware (the control package's owner lock) runs
//! before route resolution, so a locked stranger gets 423 even on an
//! unknown path; HEAD is answered for every GET route; an unknown path is
//! `404: Not Found` and a known path with the wrong method
//! `405: Method Not Allowed`, both as text.

use super::daemon_state::DaemonState;
use super::pyfmt;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// An incoming call.
#[derive(Debug, Clone, Default)]
pub struct Request {
    /// `GET`, `POST`, `HEAD` (upper case).
    pub method: String,
    pub path: String,
    /// Query pairs in order (repeats allowed; [`Request::query_get`] takes
    /// the first, like aiohttp's `req.query.get`).
    pub query: Vec<(String, String)>,
    /// Raw body; `None` when the request has none (aiohttp `can_read_body`
    /// false).
    pub body: Option<Vec<u8>>,
    /// `X-Meccha-Client` or `anonymous`.
    pub client_id: String,
    /// A WebSocket upgrade (`/screencast`, `/stream`).
    pub websocket: bool,
}

impl Request {
    pub fn new(method: &str, path: &str) -> Self {
        Request {
            method: method.to_ascii_uppercase(),
            path: path.to_string(),
            client_id: "anonymous".into(),
            ..Default::default()
        }
    }
    pub fn get(path: &str) -> Self {
        Self::new("GET", path)
    }
    pub fn post(path: &str, body: Value) -> Self {
        let mut r = Self::new("POST", path);
        r.body = Some(serde_json::to_vec(&body).unwrap_or_default());
        r
    }
    pub fn with_query(mut self, k: &str, v: &str) -> Self {
        self.query.push((k.into(), v.into()));
        self
    }
    /// `_client_id`: empty means `anonymous`.
    pub fn with_client(mut self, id: &str) -> Self {
        self.client_id = if id.is_empty() { "anonymous".into() } else { id.into() };
        self
    }
    pub fn query_get(&self, k: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    }

    /// `_json_body`: no body is `{}`; JSON `null` is `{}`; a parse
    /// error or a non-object is a 400 with the contract's error text.
    pub fn json_body(&self) -> Result<Map<String, Value>, Response> {
        let Some(raw) = &self.body else {
            return Ok(Map::new());
        };
        match serde_json::from_slice::<Value>(raw) {
            Ok(Value::Null) => Ok(Map::new()),
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err(Response::json(
                400,
                json!({"ok": false, "error": "body must be a JSON object"}),
            )),
            Err(e) => Err(Response::json(
                400,
                json!({"ok": false, "error": format!("body must be JSON: JSONDecodeError: {e}")}),
            )),
        }
    }
}

/// A response body.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// `application/json; charset=utf-8`, serialized with [`pyfmt::py_json`].
    Json(Value),
    /// `text/plain`.
    Text(String),
    /// `text/html`.
    Html(String),
    Bytes { content_type: String, data: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Body,
}

impl Response {
    pub fn json(status: u16, v: Value) -> Self {
        Response {
            status,
            body: Body::Json(v),
        }
    }
    pub fn ok(v: Value) -> Self {
        Self::json(200, v)
    }
    pub fn text(status: u16, t: impl Into<String>) -> Self {
        Response {
            status,
            body: Body::Text(t.into()),
        }
    }
    /// aiohttp's answer when a handler raises (not JSON, by parity).
    pub fn server_error() -> Self {
        Self::text(500, "500 Internal Server Error\n\nServer got itself in trouble")
    }
    pub fn not_found() -> Self {
        Self::text(404, "404: Not Found")
    }
    pub fn method_not_allowed() -> Self {
        Self::text(405, "405: Method Not Allowed")
    }
    /// The placeholder every route answers until its package lands.
    pub fn not_implemented(route: &Route) -> Self {
        Self::json(
            501,
            json!({"ok": false,
                   "error": format!("{} {} is not implemented yet (TODO {}: {})",
                                    route.method, route.path, route.owner, route.handler)}),
        )
    }
    /// The JSON value, when the body is JSON.
    pub fn json_value(&self) -> Option<&Value> {
        match &self.body {
            Body::Json(v) => Some(v),
            _ => None,
        }
    }
    /// Wire bytes and content type, as the HTTP listener sends them.
    pub fn encode(&self) -> (String, Vec<u8>) {
        match &self.body {
            Body::Json(v) => (
                "application/json; charset=utf-8".into(),
                pyfmt::py_json(v).into_bytes(),
            ),
            Body::Text(t) => ("text/plain; charset=utf-8".into(), t.clone().into_bytes()),
            Body::Html(t) => ("text/html; charset=utf-8".into(), t.clone().into_bytes()),
            Body::Bytes { content_type, data } => (content_type.clone(), data.clone()),
        }
    }
}

/// One router entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    /// The contract handler name.
    pub handler: &'static str,
    /// Wrapped in `bounded_read` (25 s, 504 + stop_loading).
    pub bounded_read: bool,
    pub websocket: bool,
    /// The work package that implements it.
    pub owner: &'static str,
}

const fn r(
    method: &'static str,
    path: &'static str,
    handler: &'static str,
    bounded_read: bool,
    websocket: bool,
    owner: &'static str,
) -> Route {
    Route {
        method,
        path,
        handler,
        bounded_read,
        websocket,
        owner,
    }
}

/// The contract's router table, in registration order.
pub const ROUTES: &[Route] = &[
    r("POST", "/start", "start", false, false, "control"),
    r("POST", "/act", "act", false, false, "control"),
    r("GET", "/state", "state", true, false, "dom"),
    r("GET", "/shot", "shot", true, false, "capture"),
    r("GET", "/decode", "decode", true, false, "capture"),
    r("GET", "/diff", "diff", true, false, "capture"),
    r("GET", "/align", "align", true, false, "capture"),
    r("GET", "/screencast", "screencast_ws", false, true, "stream"),
    r("GET", "/stream", "stream_ws", false, true, "stream"),
    r("GET", "/apis", "apis", true, false, "net"),
    r("GET", "/downloads", "downloads", true, false, "net"),
    r("GET", "/console", "console_log", true, false, "net"),
    r("POST", "/js", "js", true, false, "net"),
    r("GET", "/tabs", "tabs", true, false, "net"),
    r("GET", "/frames", "frames", true, false, "net"),
    r("GET", "/focus", "focus", true, false, "net"),
    r("GET", "/fetch", "fetch", true, false, "net"),
    r("POST", "/observer_note", "observer_note", false, false, "control"),
    r("POST", "/handoff", "handoff", false, false, "control"),
    r("POST", "/heartbeat", "heartbeat", false, false, "control"),
    r("GET", "/memory", "memory", false, false, "control"),
    r("POST", "/memory", "memory", false, false, "control"),
    r("GET", "/history", "history", false, false, "control"),
    r("POST", "/stop", "stop", false, false, "control"),
];

/// `"METHOD /path"` for every route, in order (the contract's `endpoints`).
pub fn endpoint_names() -> Vec<String> {
    ROUTES
        .iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect()
}

/// A route handler.
pub type Handler = Arc<dyn Fn(Arc<DaemonState>, Request) -> BoxFuture<'static, Response> + Send + Sync>;

/// Runs on every request before routing; `Some` short-circuits (the owner
/// lock's 423). It may update state (owner liveness).
pub type Middleware = Arc<dyn Fn(&DaemonState, &Request) -> Option<Response> + Send + Sync>;

/// Wrap a plain async fn as a [`Handler`].
pub fn handler<F, Fut>(f: F) -> Handler
where
    F: Fn(Arc<DaemonState>, Request) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Response> + Send + 'static,
{
    Arc::new(move |st, req| Box::pin(f(st, req)))
}

/// The route table plus installed handlers.
#[derive(Clone)]
pub struct Router {
    handlers: HashMap<(&'static str, &'static str), Handler>,
    middleware: Option<Middleware>,
}

impl Router {
    /// Every route answering 501 with its owning package.
    pub fn with_stubs() -> Self {
        let mut handlers = HashMap::new();
        for route in ROUTES {
            let route = *route;
            handlers.insert(
                (route.method, route.path),
                handler(move |_st, _req| async move { Response::not_implemented(&route) }),
            );
        }
        Router {
            handlers,
            middleware: None,
        }
    }

    /// Install the handler for a route in [`ROUTES`]. Panics on a route that
    /// is not in the table: the table is the contract.
    pub fn set(&mut self, method: &str, path: &str, h: Handler) {
        let route = ROUTES
            .iter()
            .find(|r| r.method == method && r.path == path)
            .unwrap_or_else(|| panic!("{method} {path} is not in the contract route table"));
        self.handlers.insert((route.method, route.path), h);
    }

    pub fn set_middleware(&mut self, m: Middleware) {
        self.middleware = Some(m);
    }

    pub fn route(method: &str, path: &str) -> Option<&'static Route> {
        ROUTES.iter().find(|r| r.method == method && r.path == path)
    }

    /// Answer one request.
    pub async fn dispatch(&self, state: Arc<DaemonState>, req: Request) -> Response {
        if let Some(m) = &self.middleware {
            if let Some(resp) = m(&state, &req) {
                return resp;
            }
        }
        let method = if req.method == "HEAD" { "GET" } else { req.method.as_str() };
        let known_path = ROUTES.iter().any(|r| r.path == req.path);
        let Some(route) = Self::route(method, &req.path) else {
            return if known_path {
                Response::method_not_allowed()
            } else {
                Response::not_found()
            };
        };
        let Some(h) = self.handlers.get(&(route.method, route.path)) else {
            return Response::not_implemented(route);
        };
        let head = req.method == "HEAD";
        let mut resp = h(state, req).await;
        if head {
            resp.body = Body::Text(String::new());
        }
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::launch::LaunchConfig;

    #[tokio::test]
    async fn stubs_answer_501_with_owner_and_routing_errors_match_aiohttp() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let router = Router::with_stubs();
        let resp = router.dispatch(st.clone(), Request::get("/state")).await;
        assert_eq!(resp.status, 501);
        assert!(resp.json_value().unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("TODO dom: state"));
        assert_eq!(router.dispatch(st.clone(), Request::get("/nope")).await, Response::not_found());
        assert_eq!(
            router.dispatch(st.clone(), Request::get("/stop")).await,
            Response::method_not_allowed()
        );
        assert_eq!(router.dispatch(st.clone(), Request::new("HEAD", "/tabs")).await.status, 501);
    }

    #[tokio::test]
    async fn handlers_and_middleware() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let mut router = Router::with_stubs();
        router.set(
            "GET",
            "/history",
            handler(|_st, req| async move { Response::ok(json!({"ok": true, "n": req.query_get("n")})) }),
        );
        let resp = router
            .dispatch(st.clone(), Request::get("/history").with_query("n", "5"))
            .await;
        assert_eq!(resp.json_value().unwrap()["n"], "5");
        router.set_middleware(Arc::new(|_st, req| {
            (req.client_id == "stranger").then(|| Response::json(423, json!({"ok": false, "error": "locked"})))
        }));
        let resp = router
            .dispatch(st.clone(), Request::get("/unknown").with_client("stranger"))
            .await;
        assert_eq!(resp.status, 423, "middleware runs before routing");
    }

    #[test]
    fn route_table_order_and_json_body() {
        let names = endpoint_names();
        assert_eq!(names.first().unwrap(), "POST /start");
        assert_eq!(names.last().unwrap(), "POST /stop");
        assert_eq!(names.len(), 24);
        assert_eq!(Request::new("POST", "/act").json_body().unwrap(), Map::new());
        let mut r = Request::new("POST", "/act");
        r.body = Some(b"null".to_vec());
        assert_eq!(r.json_body().unwrap(), Map::new());
        r.body = Some(b"[1]".to_vec());
        assert_eq!(r.json_body().unwrap_err().status, 400);
        r.body = Some(b"{bad".to_vec());
        let e = r.json_body().unwrap_err();
        assert!(e.json_value().unwrap()["error"]
            .as_str()
            .unwrap()
            .starts_with("body must be JSON: "));
        let (ct, bytes) = Response::ok(json!({"a": 1.0, "b": "é"})).encode();
        assert!(ct.starts_with("application/json"));
        assert_eq!(String::from_utf8(bytes).unwrap(), r#"{"a": 1.0, "b": "\u00e9"}"#);
    }
}
