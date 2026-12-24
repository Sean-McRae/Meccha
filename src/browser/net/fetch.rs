//! `GET /fetch?url=`: a background HTTP GET carrying the browser's cookies
//! (spec Part C §8b). The tab never moves.
//!
//! Pyris replays the session's cookies (`Network.getCookies`, httpOnly
//! included) and user agent on a fresh `aiohttp.ClientSession` per call:
//! a direct HTTP/1.1 connection from the daemon (no proxy, certificates
//! verified), at most 10 redirects, 30 s in all, `Accept: */*`,
//! `Accept-Encoding: gzip, deflate`. [`aiohttp_get`] is that client: it
//! keeps aiohttp's request headers and their order, the response header
//! names in their original case (the `cache_headers` keys), the charset
//! rules of `ClientResponse.text(errors='replace')`, and the shapes of
//! aiohttp's transport errors.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::pyfmt;
use super::super::session::BrowserInstance;
use super::{report_provenance, PyException, ReadResult};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// Pyris `FETCH_MAX_BODY`.
pub const FETCH_MAX_BODY: usize = 200_000;

/// aiohttp's `SERVER_SOFTWARE` under Pyris's Python 3.12 + aiohttp 3.14.3.
pub const AIOHTTP_USER_AGENT: &str = "Python/3.12 aiohttp/3.14.3";

/// `ClientTimeout(total=30)`.
pub const FETCH_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

/// aiohttp `max_redirects`.
const MAX_REDIRECTS: usize = 10;

/// aiohttp's `max_line_size` / `max_field_size`.
const MAX_LINE: usize = 8190;

const CACHE_HEADERS: [&str; 10] = [
    "cache-control",
    "age",
    "expires",
    "etag",
    "vary",
    "x-cache",
    "cf-cache-status",
    "x-cache-hits",
    "via",
    "last-modified",
];

/// pyris: `fetch` (GET /fetch).
pub async fn fetch(state: Arc<DaemonState>, req: Request) -> ReadResult {
    let url = req.query_get("url").unwrap_or("").to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Ok(Response::json(
            400,
            json!({"ok": false, "error": "url must be absolute http(s)"}),
        ));
    }
    let Some(inst) = state.instance() else {
        return Ok(Response::json(
            400,
            json!({"ok": false, "error": "session not started"}),
        ));
    };
    let (cookies, ua) = match browser_side(&inst, &url).await {
        Ok(x) => x,
        Err(e) => {
            return Ok(Response::ok(
                json!({"ok": false, "error": format!("browser session: {}", e.message)}),
            ))
        }
    };
    let result = match tokio::time::timeout(
        FETCH_TOTAL_TIMEOUT,
        aiohttp_get(&url, &cookies, ua.as_deref()),
    )
    .await
    {
        Ok(r) => r,
        Err(_) => Err(PyException::new("TimeoutError", "")),
    };
    let r = match result {
        Ok(r) => r,
        Err(e) => return Ok(Response::ok(json!({"ok": false, "error": e.describe()}))),
    };
    let body = r.text();
    let n = body.chars().count();
    let mut cache_headers = IndexMap::new();
    for (k, v) in &r.headers {
        if CACHE_HEADERS.contains(&k.to_lowercase().as_str()) {
            cache_headers.insert(k.clone(), v.clone());
        }
    }
    report_provenance(&state, "GET /fetch", vec![r.url.clone(), url.clone()]);
    Ok(Response::ok(json!({
        "ok": true,
        "status": r.status,
        "url": r.url,
        "content_type": r.header("Content-Type").unwrap_or(""),
        "cache_headers": cache_headers,
        "body": if n > FETCH_MAX_BODY { pyfmt::py_trunc_chars(&body, FETCH_MAX_BODY) } else { body },
        "truncated": n > FETCH_MAX_BODY,
    })))
}

/// The CDP half: the focused tab's cookies for `url` (`{name: value}`, a
/// later duplicate name wins) and `navigator.userAgent`.
async fn browser_side(
    inst: &Arc<BrowserInstance>,
    url: &str,
) -> Result<(IndexMap<String, String>, Option<String>), PyException> {
    let page = super::super::pages::focused_session(inst).await?;
    let r = page
        .send("Network.getCookies", json!({"urls": [url]}))
        .await?;
    let mut cookies = IndexMap::new();
    if let Some(list) = r.get("cookies").and_then(Value::as_array) {
        for c in list {
            let name = c
                .get("name")
                .ok_or_else(|| PyException::key_error("name"))?;
            let value = c
                .get("value")
                .ok_or_else(|| PyException::key_error("value"))?;
            cookies.insert(pyfmt::py_str(name), pyfmt::py_str(value));
        }
    }
    let ua = page
        .send(
            "Runtime.evaluate",
            json!({"expression": "navigator.userAgent", "returnByValue": true}),
        )
        .await?;
    let result = ua
        .get("result")
        .ok_or_else(|| PyException::key_error("result"))?;
    let ua = result
        .get("value")
        .filter(|v| pyfmt::truthy(v))
        .map(pyfmt::py_str);
    Ok((cookies, ua))
}

// ---------------------------------------------------------------------------
// The aiohttp-shaped client

/// A finished response.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    /// `str(r.url)`: the final URL, fragment removed.
    pub url: String,
    /// Raw response headers, original case and order.
    pub headers: Vec<(String, String)>,
    /// The decoded (gzip/deflate) body bytes.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// `r.headers.get(name)` (case-insensitive, first value).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// `ClientResponse.get_encoding()`: the Content-Type charset when
    /// Python knows it, else UTF-8.
    pub fn encoding(&self) -> String {
        let ctype = self.header("Content-Type").unwrap_or("").to_lowercase();
        let mut parts = ctype.split(';');
        let _mime = parts.next().unwrap_or("").trim();
        for p in parts {
            if let Some((k, v)) = p.split_once('=') {
                if k.trim() == "charset" {
                    let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
                    if !v.is_empty() && charset_known(v) {
                        return v.to_string();
                    }
                }
            }
        }
        "utf-8".into()
    }

    /// `await r.text(errors='replace')`.
    pub fn text(&self) -> String {
        decode_text(&self.body, &self.encoding())
    }
}

fn norm_codec(label: &str) -> String {
    label.trim().to_lowercase().replace('_', "-")
}

fn is_latin1(label: &str) -> bool {
    matches!(
        norm_codec(label).as_str(),
        "latin-1"
            | "latin1"
            | "iso-8859-1"
            | "iso8859-1"
            | "8859"
            | "cp819"
            | "l1"
            | "latin"
            | "iso-ir-100"
            | "csisolatin1"
            | "ibm819"
    )
}

fn is_ascii_codec(label: &str) -> bool {
    matches!(
        norm_codec(label).as_str(),
        "ascii" | "us-ascii" | "646" | "us" | "ansi-x3.4-1968" | "iso646-us"
    )
}

fn is_utf8_codec(label: &str) -> bool {
    matches!(
        norm_codec(label).as_str(),
        "utf-8" | "utf8" | "u8" | "utf" | "cp65001" | "utf8-ucs2" | "utf8-ucs4"
    )
}

/// `codecs.lookup(label)` succeeds.
fn charset_known(label: &str) -> bool {
    is_latin1(label)
        || is_ascii_codec(label)
        || is_utf8_codec(label)
        || encoding_rs::Encoding::for_label(label.trim().as_bytes()).is_some()
}

/// `bytes.decode(encoding, errors='replace')`.
pub fn decode_text(body: &[u8], encoding: &str) -> String {
    if is_utf8_codec(encoding) {
        return String::from_utf8_lossy(body).into_owned();
    }
    if is_latin1(encoding) {
        return body.iter().map(|b| *b as char).collect();
    }
    if is_ascii_codec(encoding) {
        return body
            .iter()
            .map(|b| if *b < 0x80 { *b as char } else { '\u{fffd}' })
            .collect();
    }
    match encoding_rs::Encoding::for_label(encoding.trim().as_bytes()) {
        Some(enc) => enc.decode_without_bom_handling(body).0.into_owned(),
        None => String::from_utf8_lossy(body).into_owned(),
    }
}

/// `http.cookies._quote`.
pub fn cookie_quote(s: &str) -> String {
    const LEGAL: &str = "!#$%&'*+-.^_`|~:";
    let legal = |c: char| c.is_ascii_alphanumeric() || LEGAL.contains(c);
    if s.chars().all(legal) {
        return s.to_string();
    }
    let unescaped = |c: char| legal(c) || " ()/<=>?@[]{}".contains(c);
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 256 && !unescaped(c) => out.push_str(&format!("\\{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `http.cookies._is_legal_key`.
fn cookie_key_legal(k: &str) -> bool {
    !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~:".contains(c))
}

/// A cookie aiohttp's session jar took from a `Set-Cookie`.
#[derive(Debug, Clone)]
struct JarCookie {
    name: String,
    /// The value as the server sent it (aiohttp keeps the coded value).
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
}

#[derive(Debug, Default)]
struct CookieJar {
    cookies: Vec<JarCookie>,
}

fn default_cookie_path(path: &str) -> String {
    if !path.starts_with('/') {
        return "/".into();
    }
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].to_string(),
    }
}

impl CookieJar {
    /// `CookieJar.update_cookies(resp.cookies, resp.url)` (unsafe=False:
    /// nothing from an IP host).
    fn update(&mut self, url: &url::Url, set_cookies: &[String]) {
        let Some(host) = url.host_str() else { return };
        if host.parse::<IpAddr>().is_ok() || host.starts_with('[') {
            return;
        }
        let host = host.to_lowercase();
        for raw in set_cookies {
            let mut parts = raw.split(';');
            let Some((name, value)) = parts.next().and_then(|nv| nv.split_once('=')) else {
                continue;
            };
            let (name, value) = (name.trim().to_string(), value.trim().to_string());
            if !cookie_key_legal(&name) {
                continue;
            }
            let mut domain = None;
            let mut path = None;
            let mut secure = false;
            let mut delete = false;
            for attr in parts {
                let (k, v) = attr.split_once('=').unwrap_or((attr, ""));
                match k.trim().to_lowercase().as_str() {
                    "domain" => domain = Some(v.trim().trim_start_matches('.').to_lowercase()),
                    "path" => path = Some(v.trim().to_string()),
                    "secure" => secure = true,
                    "max-age" if v.trim().parse::<i64>().is_ok_and(|n| n <= 0) => delete = true,
                    _ => {}
                }
            }
            let (domain, host_only) = match domain.filter(|d| !d.is_empty()) {
                Some(d) => {
                    if !(host == d || host.ends_with(&format!(".{d}"))) {
                        continue;
                    }
                    (d, false)
                }
                None => (host.clone(), true),
            };
            let path = path
                .filter(|p| p.starts_with('/'))
                .unwrap_or_else(|| default_cookie_path(url.path()));
            self.cookies
                .retain(|c| !(c.name == name && c.domain == domain && c.path == path));
            if !delete {
                self.cookies.push(JarCookie {
                    name,
                    value,
                    domain,
                    host_only,
                    path,
                    secure,
                });
            }
        }
    }

    /// `filter_cookies(url)`.
    fn matching(&self, url: &url::Url) -> Vec<(String, String)> {
        let host = url.host_str().unwrap_or("").to_lowercase();
        let path = url.path();
        let https = url.scheme() == "https";
        self.cookies
            .iter()
            .filter(|c| {
                let dom = if c.host_only {
                    host == c.domain
                } else {
                    host == c.domain || host.ends_with(&format!(".{}", c.domain))
                };
                let p = path == c.path
                    || (path.starts_with(&c.path)
                        && (c.path.ends_with('/') || path[c.path.len()..].starts_with('/')));
                dom && p && (!c.secure || https)
            })
            .map(|c| (c.name.clone(), c.value.clone()))
            .collect()
    }
}

/// The `Cookie` header aiohttp builds: jar cookies, then the request's own
/// (same name: the request's wins), sorted by name (`SimpleCookie.output`).
fn cookie_header(
    jar: &[(String, String)],
    given: &IndexMap<String, String>,
) -> Result<Option<String>, PyException> {
    let mut all: IndexMap<String, String> = IndexMap::new();
    for (k, v) in jar {
        all.insert(k.clone(), v.clone());
    }
    for (k, v) in given {
        if !cookie_key_legal(k) {
            return Err(PyException::new(
                "CookieError",
                format!("Illegal key {}", pyfmt::py_repr_str(k)),
            ));
        }
        all.insert(k.clone(), cookie_quote(v));
    }
    if all.is_empty() {
        return Ok(None);
    }
    let mut pairs: Vec<(String, String)> = all.into_iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Some(
        pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; "),
    ))
}

/// `url` without its fragment, as the response's `url`.
fn without_fragment(s: &str) -> String {
    s.split('#').next().unwrap_or(s).to_string()
}

/// `aiohttp.ClientSession().get(url, cookies=..., headers={'User-Agent': ua},
/// allow_redirects=True)` and the full body read (no total timeout here;
/// the caller bounds the whole call).
pub async fn aiohttp_get(
    raw_url: &str,
    cookies: &IndexMap<String, String>,
    ua: Option<&str>,
) -> Result<HttpResponse, PyException> {
    let mut url = url::Url::parse(raw_url)
        .map_err(|_| PyException::new("InvalidUrlClientError", raw_url.to_string()))?;
    if url.host_str().is_none_or(str::is_empty) {
        return Err(PyException::new(
            "InvalidUrlClientError",
            raw_url.to_string(),
        ));
    }
    let mut url_text = without_fragment(raw_url);
    let mut jar = CookieJar::default();
    let mut redirects = 0usize;
    loop {
        let jar_cookies = jar.matching(&url);
        let cookie = cookie_header(&jar_cookies, cookies)?;
        let resp = request_once(&url, &url_text, ua, cookie.as_deref()).await?;
        let set_cookies: Vec<String> = resp
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.clone())
            .collect();
        jar.update(&url, &set_cookies);
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            redirects += 1;
            if redirects >= MAX_REDIRECTS {
                return Err(PyException::new(
                    "TooManyRedirects",
                    format!(
                        "0, message='', url={}",
                        pyfmt::py_repr_str(&without_fragment(raw_url))
                    ),
                ));
            }
            let Some(location) = resp
                .header("Location")
                .or_else(|| resp.header("URI"))
                .map(str::to_string)
            else {
                return Ok(resp);
            };
            let next = match url::Url::parse(&location) {
                Ok(abs) => abs,
                Err(url::ParseError::RelativeUrlWithoutBase) => {
                    url.join(&location).map_err(|_| {
                        PyException::new(
                            "InvalidUrlRedirectClientError",
                            format!("{location} - Invalid redirect URL origin"),
                        )
                    })?
                }
                Err(_) => {
                    return Err(PyException::new(
                        "InvalidUrlRedirectClientError",
                        format!("{location} - Invalid redirect URL origin"),
                    ))
                }
            };
            if !matches!(next.scheme(), "http" | "https") {
                return Err(PyException::new("NonHttpUrlRedirectClientError", location));
            }
            let mut shown = next.clone();
            shown.set_fragment(None);
            url_text = shown.to_string();
            url = next;
            continue;
        }
        return Ok(resp);
    }
}

/// Python's `str(sockaddr)` for a connect error.
fn py_sockaddr(a: &SocketAddr) -> String {
    match a {
        SocketAddr::V4(v) => format!("('{}', {})", v.ip(), v.port()),
        SocketAddr::V6(v) => format!(
            "('{}', {}, {}, {})",
            v.ip(),
            v.port(),
            v.flowinfo(),
            v.scope_id()
        ),
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

fn connector_error(kind: &str, host: &str, port: u16, ssl: &str, strerror: &str) -> PyException {
    PyException::new(
        kind,
        format!("Cannot connect to host {host}:{port} ssl:{ssl} [{strerror}]"),
    )
}

/// Connect like aiohttp's TCPConnector (every resolved address in turn).
async fn connect(host: &str, port: u16) -> Result<TcpStream, PyException> {
    let addrs: Vec<SocketAddr> =
        match tokio::net::lookup_host((host.trim_matches(|c| c == '[' || c == ']'), port)).await {
            Ok(a) => a.collect(),
            Err(e) => {
                let msg = e.to_string();
                let strerror = msg
                    .strip_prefix("failed to lookup address information: ")
                    .unwrap_or(&msg)
                    .to_string();
                return Err(connector_error(
                    "ClientConnectorDNSError",
                    host,
                    port,
                    "default",
                    &strerror,
                ));
            }
        };
    let mut errors: Vec<(Option<i32>, String)> = Vec::new();
    for a in &addrs {
        match TcpStream::connect(a).await {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => errors.push((
                e.raw_os_error(),
                format!("Connect call failed {}", py_sockaddr(a)),
            )),
        }
    }
    let strerror = match errors.as_slice() {
        [] => "None".to_string(),
        [(_, m)] => m.clone(),
        many => {
            let shown: Vec<String> = many
                .iter()
                .map(|(n, m)| match n {
                    Some(n) => format!("[Errno {n}] {m}"),
                    None => m.clone(),
                })
                .collect();
            if shown.iter().all(|s| s == &shown[0]) {
                many[0].1.clone()
            } else if many.iter().all(|(n, _)| n.is_some() && *n == many[0].0) {
                format!("Multiple exceptions: {}", shown.join(", "))
            } else {
                "None".to_string()
            }
        }
    };
    Err(connector_error(
        "ClientConnectorError",
        host,
        port,
        "default",
        &strerror,
    ))
}

/// OpenSSL's text for a certificate rustls refused.
fn openssl_verify_text(e: &tokio_rustls::rustls::CertificateError, host: &str) -> String {
    use tokio_rustls::rustls::CertificateError as C;
    match e {
        C::UnknownIssuer => "self-signed certificate".into(),
        C::Expired | C::ExpiredContext { .. } => "certificate has expired".into(),
        C::NotValidYet | C::NotValidYetContext { .. } => "certificate is not yet valid".into(),
        C::NotValidForName | C::NotValidForNameContext { .. } => {
            format!("Hostname mismatch, certificate is not valid for '{host}'.")
        }
        C::Revoked => "certificate revoked".into(),
        other => format!("{other:?}"),
    }
}

fn tls_config() -> Arc<tokio_rustls::rustls::ClientConfig> {
    use std::sync::OnceLock;
    static CONFIG: OnceLock<Arc<tokio_rustls::rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = tokio_rustls::rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            // The tree's only provider (reqwest uses the same one); Python's
            // OpenSSL 3.0 offers no post-quantum groups either.
            #[allow(deprecated)]
            let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
            let cfg = tokio_rustls::rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("ring supports the default protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            Arc::new(cfg)
        })
        .clone()
}

async fn open(url: &url::Url) -> Result<Box<dyn Io>, PyException> {
    let host = url.host_str().unwrap_or("").to_string();
    let port = url.port_or_known_default().unwrap_or(80);
    let tcp = connect(&host, port).await?;
    if url.scheme() != "https" {
        return Ok(Box::new(tcp));
    }
    let bare = host.trim_matches(|c| c == '[' || c == ']');
    let name =
        tokio_rustls::rustls::pki_types::ServerName::try_from(bare.to_string()).map_err(|_| {
            connector_error(
                "ClientConnectorSSLError",
                &host,
                port,
                "default",
                "invalid server name",
            )
        })?;
    let connector = tokio_rustls::TlsConnector::from(tls_config());
    match connector.connect(name, tcp).await {
        Ok(s) => Ok(Box::new(s)),
        Err(e) => {
            let inner = e
                .get_ref()
                .and_then(|i| i.downcast_ref::<tokio_rustls::rustls::Error>())
                .cloned();
            match inner {
                Some(tokio_rustls::rustls::Error::InvalidCertificate(ce)) => {
                    let text = openssl_verify_text(&ce, bare);
                    Err(PyException::new(
                        "ClientConnectorCertificateError",
                        format!(
                            "Cannot connect to host {host}:{port} ssl:True [SSLCertVerificationError: (1, \
                             '[SSL: CERTIFICATE_VERIFY_FAILED] certificate verify failed: {text} (_ssl.c:1000)')]"
                        ),
                    ))
                }
                Some(other) => Err(connector_error(
                    "ClientConnectorSSLError",
                    &host,
                    port,
                    "default",
                    &other.to_string(),
                )),
                None => Err(connector_error(
                    "ClientConnectorSSLError",
                    &host,
                    port,
                    "default",
                    &e.to_string(),
                )),
            }
        }
    }
}

/// One request on a fresh connection.
async fn request_once(
    url: &url::Url,
    url_text: &str,
    ua: Option<&str>,
    cookie: Option<&str>,
) -> Result<HttpResponse, PyException> {
    let mut io = open(url).await?;
    let host = url.host_str().unwrap_or("");
    let host_header = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    let mut target = url.path().to_string();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(q) = url.query() {
        target.push('?');
        target.push_str(q);
    }
    let mut head = format!("GET {target} HTTP/1.1\r\nHost: {host_header}\r\n");
    head.push_str(&format!(
        "User-Agent: {}\r\n",
        ua.unwrap_or(AIOHTTP_USER_AGENT)
    ));
    head.push_str("Accept: */*\r\nAccept-Encoding: gzip, deflate\r\n");
    if let Some(c) = cookie {
        head.push_str(&format!("Cookie: {c}\r\n"));
    }
    head.push_str("\r\n");
    let os_err = |e: std::io::Error| -> PyException {
        match e.raw_os_error() {
            Some(n) => PyException::new(
                "ClientOSError",
                format!("[Errno {n}] {}", strip_os_suffix(&e.to_string())),
            ),
            None => PyException::new("ServerDisconnectedError", "Server disconnected"),
        }
    };
    io.write_all(head.as_bytes()).await.map_err(os_err)?;
    io.flush().await.map_err(os_err)?;

    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);
    // Status line and headers (skipping 1xx answers).
    let (status, headers, mut rest) = loop {
        let (status, headers, consumed) = loop {
            let mut hdrs = [httparse::EMPTY_HEADER; 512];
            let mut parsed = httparse::Response::new(&mut hdrs);
            match parsed.parse(&buf) {
                Ok(httparse::Status::Complete(n)) => {
                    let status = parsed.code.unwrap_or(0);
                    let headers: Vec<(String, String)> = parsed
                        .headers
                        .iter()
                        .map(|h| {
                            (
                                h.name.to_string(),
                                String::from_utf8_lossy(h.value).trim().to_string(),
                            )
                        })
                        .collect();
                    break (status, headers, n);
                }
                Ok(httparse::Status::Partial) => {
                    if buf.len() > MAX_LINE * 16 {
                        return Err(PyException::new(
                            "ClientResponseError",
                            format!("400, message='Got more than {MAX_LINE} bytes when reading Header value is too long.', url={}", pyfmt::py_repr_str(url_text)),
                        ));
                    }
                    let mut chunk = [0u8; 8192];
                    let n = io.read(&mut chunk).await.map_err(os_err)?;
                    if n == 0 {
                        return Err(PyException::new(
                            "ServerDisconnectedError",
                            "Server disconnected",
                        ));
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) => {
                    return Err(PyException::new(
                        "ClientResponseError",
                        format!(
                            "400, message={}, url={}",
                            pyfmt::py_repr_str(&format!("Invalid response: {e}")),
                            pyfmt::py_repr_str(url_text)
                        ),
                    ))
                }
            }
        };
        let rest = buf.split_off(consumed);
        if (100..200).contains(&status) && status != 101 {
            buf = rest;
            continue;
        }
        break (status, headers, rest);
    };
    let find = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    let chunked = find("Transfer-Encoding").is_some_and(|v| v.to_lowercase().contains("chunked"));
    let length = find("Content-Length").and_then(|v| v.trim().parse::<usize>().ok());
    let no_body = status == 204 || status == 304;
    let mut raw = Vec::new();
    if no_body {
    } else if chunked {
        raw = read_chunked(&mut io, &mut rest).await.map_err(|e| match e {
            ChunkErr::Io(e) => os_err(e),
            ChunkErr::Eof => PyException::new(
                "ClientPayloadError",
                "Response payload is not completed: <TransferEncodingError: 400, message='Not enough data to satisfy transfer length header.'>",
            ),
            ChunkErr::Bad => PyException::new(
                "ClientPayloadError",
                "Response payload is not completed: <TransferEncodingError: 400, message='Not enough data to satisfy transfer length header.'>",
            ),
        })?;
    } else if let Some(len) = length {
        raw = rest;
        while raw.len() < len {
            let mut chunk = vec![0u8; (len - raw.len()).min(64 * 1024)];
            let n = io.read(&mut chunk).await.map_err(os_err)?;
            if n == 0 {
                return Err(PyException::new(
                    "ClientPayloadError",
                    "Response payload is not completed: <ContentLengthError: 400, message='Not enough data to satisfy content length header.'>",
                ));
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        raw.truncate(len);
    } else {
        raw = rest;
        let _ = io.read_to_end(&mut raw).await;
    }
    let encoding = find("Content-Encoding").map(|v| v.trim().to_lowercase());
    let body = match encoding.as_deref() {
        Some("gzip") => gunzip(&raw).ok_or_else(|| bad_encoding("gzip"))?,
        Some("deflate") => inflate(&raw).ok_or_else(|| bad_encoding("deflate"))?,
        _ => raw,
    };
    Ok(HttpResponse {
        status,
        url: url_text.to_string(),
        headers,
        body,
    })
}

fn bad_encoding(enc: &str) -> PyException {
    PyException::new(
        "ClientPayloadError",
        format!("400, message='Can not decode content-encoding: {enc}'"),
    )
}

/// `[Errno N] text` without Rust's ` (os error N)` suffix.
fn strip_os_suffix(s: &str) -> String {
    match s.rfind(" (os error ") {
        Some(i) => s[..i].to_string(),
        None => s.to_string(),
    }
}

enum ChunkErr {
    Io(std::io::Error),
    Eof,
    Bad,
}

async fn fill(io: &mut Box<dyn Io>, buf: &mut Vec<u8>) -> Result<(), ChunkErr> {
    let mut chunk = [0u8; 16 * 1024];
    let n = io.read(&mut chunk).await.map_err(ChunkErr::Io)?;
    if n == 0 {
        return Err(ChunkErr::Eof);
    }
    buf.extend_from_slice(&chunk[..n]);
    Ok(())
}

async fn read_chunked(io: &mut Box<dyn Io>, buf: &mut Vec<u8>) -> Result<Vec<u8>, ChunkErr> {
    let mut out = Vec::new();
    loop {
        let line_end = loop {
            if let Some(i) = buf.windows(2).position(|w| w == b"\r\n") {
                break i;
            }
            if buf.len() > MAX_LINE {
                return Err(ChunkErr::Bad);
            }
            fill(io, buf).await?;
        };
        let line = String::from_utf8_lossy(&buf[..line_end]).to_string();
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| ChunkErr::Bad)?;
        buf.drain(..line_end + 2);
        if size == 0 {
            // Trailers up to the blank line; a server closing early is fine.
            loop {
                if let Some(i) = buf.windows(2).position(|w| w == b"\r\n") {
                    let blank = i == 0;
                    buf.drain(..i + 2);
                    if blank {
                        return Ok(out);
                    }
                    continue;
                }
                if fill(io, buf).await.is_err() {
                    return Ok(out);
                }
            }
        }
        while buf.len() < size + 2 {
            fill(io, buf).await?;
        }
        out.extend_from_slice(&buf[..size]);
        buf.drain(..size + 2);
    }
}

/// Inflate the first gzip member.
fn gunzip(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return Some(Vec::new());
    }
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return None;
    }
    let flags = data[3];
    let mut i = 10;
    if flags & 0x04 != 0 {
        let xlen = *data.get(i)? as usize | ((*data.get(i + 1)? as usize) << 8);
        i += 2 + xlen;
    }
    for bit in [0x08, 0x10] {
        if flags & bit != 0 {
            while *data.get(i)? != 0 {
                i += 1;
            }
            i += 1;
        }
    }
    if flags & 0x02 != 0 {
        i += 2;
    }
    let body = data.get(i..)?;
    let (out, _) = inflate_raw_prefix(body)?;
    Some(out)
}

fn inflate_raw_prefix(data: &[u8]) -> Option<(Vec<u8>, usize)> {
    use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
    use miniz_oxide::inflate::TINFLStatus;
    let mut state = Box::<DecompressorOxide>::default();
    let mut out = vec![0u8; data.len().saturating_mul(4).max(1024)];
    let mut in_pos = 0;
    let mut out_pos = 0;
    loop {
        let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
            | if in_pos < data.len() {
                inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
            } else {
                0
            };
        let (status, read, written) =
            decompress(&mut state, &data[in_pos..], &mut out, out_pos, flags);
        in_pos += read;
        out_pos += written;
        match status {
            TINFLStatus::Done => {
                out.truncate(out_pos);
                return Some((out, in_pos));
            }
            TINFLStatus::HasMoreOutput => {
                let n = out.len();
                out.resize(n * 2, 0);
            }
            TINFLStatus::NeedsMoreInput => return None,
            _ => return None,
        }
    }
}

/// aiohttp's deflate: zlib-wrapped when the header says so, raw otherwise.
fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return Some(Vec::new());
    }
    if data[0] & 0x0f == 8 {
        if let Ok(v) = miniz_oxide::inflate::decompress_to_vec_zlib(data) {
            return Some(v);
        }
    }
    miniz_oxide::inflate::decompress_to_vec(data).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_header_like_simplecookie() {
        let mut given = IndexMap::new();
        given.insert("zeta".to_string(), "1".to_string());
        given.insert("alpha".to_string(), "a b;c".to_string());
        given.insert("sid".to_string(), "x\"y\\z".to_string());
        assert_eq!(
            cookie_header(&[], &given).unwrap().unwrap(),
            "alpha=\"a b\\073c\"; sid=\"x\\\"y\\\\z\"; zeta=1"
        );
        assert_eq!(cookie_header(&[], &IndexMap::new()).unwrap(), None);
        let mut bad = IndexMap::new();
        bad.insert("a b".to_string(), "1".to_string());
        assert_eq!(
            cookie_header(&[], &bad).unwrap_err().describe(),
            "CookieError: Illegal key 'a b'"
        );
        assert_eq!(cookie_quote("é"), "\"\\351\"");
        assert_eq!(cookie_quote("日本"), "\"日本\"");
    }

    #[test]
    fn charsets_like_python() {
        let r = |ct: &str, body: &[u8]| HttpResponse {
            status: 200,
            url: String::new(),
            headers: vec![("content-type".into(), ct.into())],
            body: body.to_vec(),
        };
        assert_eq!(
            r("text/html; charset=ISO-8859-1", b"\x80\xe9").text(),
            "\u{80}é"
        );
        assert_eq!(
            r("text/html; charset=us-ascii", b"a\xe9").text(),
            "a\u{fffd}"
        );
        assert_eq!(r("text/html; charset=shift_jis", b"\x93\xfa").text(), "日");
        assert_eq!(r("text/html; charset=bogus", b"\xff").text(), "\u{fffd}");
        assert_eq!(r("text/html", "\u{feff}é".as_bytes()).text(), "\u{feff}é");
    }

    #[test]
    fn deflate_and_gzip_round_trip() {
        let text = b"hello hello hello hello";
        let raw = miniz_oxide::deflate::compress_to_vec(text, 6);
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(text, 6);
        assert_eq!(inflate(&raw).unwrap(), text);
        assert_eq!(inflate(&zlib).unwrap(), text);
        let mut gz = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
        gz.extend_from_slice(&raw);
        gz.extend_from_slice(&[0; 8]);
        assert_eq!(gunzip(&gz).unwrap(), text);
    }

    #[test]
    fn jar_keeps_named_hosts_only() {
        let mut jar = CookieJar::default();
        let u = url::Url::parse("http://app.test/login/form").unwrap();
        jar.update(
            &u,
            &[
                "s=1; Path=/".into(),
                "t=2".into(),
                "d=3; Domain=.test; Path=/".into(),
            ],
        );
        let m = jar.matching(&url::Url::parse("http://app.test/login/x").unwrap());
        assert_eq!(m.len(), 3);
        let other = jar.matching(&url::Url::parse("http://api.test/").unwrap());
        assert_eq!(other, vec![("d".to_string(), "3".to_string())]);
        let mut ipjar = CookieJar::default();
        ipjar.update(
            &url::Url::parse("http://127.0.0.1/").unwrap(),
            &["s=1".into()],
        );
        assert!(ipjar.cookies.is_empty());
    }
}
