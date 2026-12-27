//! `meccha update` without the network: version and asset rules, checksums,
//! archive formats, and whole updates against a local mock release server
//! (tokio `TcpListener`). Nothing here contacts GitHub.

use super::*;
use base64::Engine as _;
use serde_json::json;
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const GNU: &str = "x86_64-unknown-linux-gnu";
const MUSL: &str = "x86_64-unknown-linux-musl";

fn asset(name: &str) -> Asset {
    Asset { name: name.to_string(), browser_download_url: format!("http://x/{name}"), size: 1, digest: None }
}

fn names(assets: &[&Asset]) -> Vec<String> {
    assets.iter().map(|a| a.name.clone()).collect()
}

// ── Archive builders ────────────────────────────────────────────────────

/// A ustar archive of regular files, gzipped.
fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, data) in files {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000755\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[148..156].copy_from_slice(b"        ");
        let sum: u32 = header.iter().map(|b| *b as u32).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        tar.extend_from_slice(&header);
        tar.extend_from_slice(data);
        tar.resize(tar.len().div_ceil(512) * 512, 0);
    }
    tar.resize(tar.len() + 1024, 0);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}

/// Archives written by Python's tarfile/zipfile (real-world encoders): a GNU
/// tar whose binary path needs a long-name record, a pax tar with a non-ASCII
/// path, and a deflated zip with a directory entry.
const PY_GNU_TGZ: &str = "H4sIAAAAAAAC/+3VvW6DMBwEcM88hasOmfwBxnG7NVKz0aUvUFGwAkr4I0FQ8vhVi9TFylRBKrjfAoIFCd+dVFK9ZC0dspqObBp6dOuqE2N+78fnzlnDeMZmMPTnvOOcrVTji6LKhZbPUovr0/Zjm4qBjtReSJxqGq7iQIMi3599KWa7lHWnGCzk/3+H2ll7M//BvdFx6hi3yP/k5H/o/zQN+9+i/9fd/+/73evbXjYlSnrx/e+C/rcx4xr5n1zn87LxEYKA/b/j/sfh/ifY/3Xv//hlSOjy9z82Sbj/Gvs/h8cH9VmT6qvIF1XLN+N54D/nYRP95S2yBQAAAAAAAAAAcG9fDNj5LgAoAAA=";
const PY_PAX_TGZ: &str = "H4sIAAAAAAAC/+3Vy0rEMBgF4Kz7FBEXs0ryp50240JQcMCNIL6A1DbYMjYjvWAfzp0v5jgFZ1FmJY1zOd8moV20kPznSCXVzWPa39s0tzWbBA32rRTOze9++1xTGBLjPfOga9q03nyenSedGP6etsV1ZbOsSAXJK0miXyTPyVx0buXWH068la7rxavrlLNNa3PhbcnLWnx9qoDBNHwc+89QmzjeO/+jfUQhGcZjzP/k5CHkf0Kj/NcR8t9L/pvkCPL/aXl797CUVY4iOMn8N6P815pxwvxPrt7kfmUxVufqIPp/lw27/jfofz/9Hx1B/w8/h5Q6zf7XUTjuf0L/+3B5oV5Kp5oisFmx5rPhPvDtfZgFf3mL2QIAAAAAAAAAAPhv33jDJMcAKAAA";
const PY_ZIP: &str = "UEsDBBQAAAAIAMs8mF0AAAAAAgAAAAAAAAAkAAAAbWVjY2hhLTAuOS4wLXg4Nl82NC1wYy13aW5kb3dzLW1zdmMvAwBQSwMEFAAAAAgAyzyYXRduE/YMAAAARgAAAC0AAABtZWNjaGEtMC45LjAteDg2XzY0LXBjLXdpbmRvd3MtbXN2Yy9SRUFETUUubWQrSk1MyU3lKqKMAgBQSwMEFAAAAAgAyzyYXcWDYykiAAAAmAMAAC4AAABtZWNjaGEtMC45LjAteDg2XzY0LXBjLXdpbmRvd3MtbXN2Yy9tZWNjaGEuZXhl841SSEvMTlUoz8xLyS8vVkjKzEssquTyHRUeFR4VHjhhAFBLAQIUAxQAAAAIAMs8mF0AAAAAAgAAAAAAAAAkAAAAAAAAAAAAEAD9QQAAAABtZWNjaGEtMC45LjAteDg2XzY0LXBjLXdpbmRvd3MtbXN2Yy9QSwECFAMUAAAACADLPJhdF24T9gwAAABGAAAALQAAAAAAAAAAAAAAgAFEAAAAbWVjY2hhLTAuOS4wLXg4Nl82NC1wYy13aW5kb3dzLW1zdmMvUkVBRE1FLm1kUEsBAhQDFAAAAAgAyzyYXcWDYykiAAAAmAMAAC4AAAAAAAAAAAAAAIABmwAAAG1lY2NoYS0wLjkuMC14ODZfNjQtcGMtd2luZG93cy1tc3ZjL21lY2NoYS5leGVQSwUGAAAAAAMAAwAJAQAACQEAAAAA";

fn b64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(text).unwrap()
}

// ── Pure rules ──────────────────────────────────────────────────────────

#[test]
fn versions_compare_like_semver() {
    use Ordering::*;
    let cmp = |a: &str, b: &str| compare_versions(a, b).unwrap();
    assert_eq!(cmp("0.8.0", "0.9.0"), Less);
    assert_eq!(cmp("0.10.0", "0.9.0"), Greater, "numeric, not lexical");
    assert_eq!(cmp("v0.9.0", "0.9.0"), Equal, "a v prefix is ignored");
    assert_eq!(cmp("1.0", "1.0.0"), Equal, "missing parts count as zero");
    assert_eq!(cmp("1.0.0-rc.1", "1.0.0"), Less, "a release outranks its pre-releases");
    assert_eq!(cmp("1.0.0-rc.2", "1.0.0-rc.10"), Less);
    assert_eq!(cmp("1.0.0-alpha", "1.0.0-beta"), Less);
    assert_eq!(cmp("1.0.0-1", "1.0.0-alpha"), Less, "numeric identifiers sort first");
    assert_eq!(cmp("1.0.0-rc", "1.0.0-rc.1"), Less);
    assert_eq!(cmp("1.2.3+build.9", "1.2.3"), Equal, "build metadata is ignored");
    assert_eq!(cmp("0.9.0-dev", "0.8.0"), Greater);
    assert!(compare_versions("latest", "0.9.0").is_none());
    assert!(compare_versions("", "0.9.0").is_none());
    assert!(compare_versions("1..2", "0.9.0").is_none());
}

#[test]
fn compatible_targets_add_static_musl_for_glibc_linux() {
    assert_eq!(compatible_targets(GNU), vec![GNU.to_string(), MUSL.to_string()]);
    assert_eq!(
        compatible_targets("armv7-unknown-linux-gnueabihf"),
        vec!["armv7-unknown-linux-gnueabihf".to_string(), "armv7-unknown-linux-musleabihf".to_string()]
    );
    assert_eq!(compatible_targets(MUSL), vec![MUSL.to_string()]);
    assert_eq!(compatible_targets("aarch64-apple-darwin"), vec!["aarch64-apple-darwin".to_string()]);
    assert_eq!(exe_name("x86_64-pc-windows-msvc"), "meccha.exe");
    assert_eq!(exe_name("aarch64-apple-darwin"), "meccha");
}

#[test]
fn assets_are_picked_by_target_triple() {
    let release: Vec<Asset> = [
        "meccha-0.9.0-x86_64-unknown-linux-gnu.tar.gz",
        "meccha-0.9.0-x86_64-unknown-linux-gnu.tar.gz.sha256",
        "meccha-0.9.0-x86_64-unknown-linux-gnux32.tar.gz",
        "meccha-0.9.0-x86_64-unknown-linux-musl.tar.gz",
        "meccha-0.9.0-x86_64-unknown-linux-musl.tar.gz.sha256",
        "meccha-0.9.0-aarch64-unknown-linux-gnu.tar.gz",
        "meccha-0.9.0-x86_64-apple-darwin.tar.gz",
        "meccha-0.9.0-aarch64-apple-darwin.tar.gz",
        "meccha-0.9.0-x86_64-pc-windows-msvc.tar.gz",
        "meccha-0.9.0-x86_64-pc-windows-msvc.zip",
        "other-tool-0.9.0-aarch64-apple-darwin.tar.gz",
        "Source code (zip)",
    ]
    .iter()
    .map(|n| asset(n))
    .collect();
    assert_eq!(
        names(&select_assets(&release, GNU)),
        vec!["meccha-0.9.0-x86_64-unknown-linux-gnu.tar.gz", "meccha-0.9.0-x86_64-unknown-linux-musl.tar.gz"],
        "exact triple first, then the static musl build; never gnux32 or a checksum file"
    );
    assert_eq!(names(&select_assets(&release, MUSL)), vec!["meccha-0.9.0-x86_64-unknown-linux-musl.tar.gz"]);
    assert_eq!(names(&select_assets(&release, "aarch64-apple-darwin")), vec!["meccha-0.9.0-aarch64-apple-darwin.tar.gz"]);
    assert_eq!(
        names(&select_assets(&release, "x86_64-pc-windows-msvc")),
        vec!["meccha-0.9.0-x86_64-pc-windows-msvc.zip", "meccha-0.9.0-x86_64-pc-windows-msvc.tar.gz"],
        "the platform's native archive type wins a tie"
    );
    assert!(select_assets(&release, "riscv64gc-unknown-linux-gnu").is_empty());
    assert!(archive_targets(&release).contains(&"meccha-0.9.0-aarch64-apple-darwin".to_string()));
    assert!(!archive_targets(&release).iter().any(|n| n.starts_with("other-tool")));
}

#[test]
fn release_url_follows_the_repository_and_tokens_stay_on_github() {
    assert_eq!(
        default_releases_url("https://github.com/Sean-McRae/Meccha"),
        "https://api.github.com/repos/Sean-McRae/Meccha/releases/latest"
    );
    assert_eq!(
        default_releases_url("https://github.com/someone/fork.git/"),
        "https://api.github.com/repos/someone/fork/releases/latest"
    );
    assert_eq!(default_releases_url(""), "https://api.github.com/repos/Sean-McRae/Meccha/releases/latest");
    assert!(token_allowed_for("https://api.github.com/repos/a/b/releases/latest"));
    assert!(!token_allowed_for("http://api.github.com/repos/a/b/releases/latest"), "never over plain HTTP");
    assert!(!token_allowed_for("https://api.github.com.evil.example/x"));
    assert!(!token_allowed_for("https://github.com/a/b/releases/download/v1/x.tar.gz"));
    assert!(!token_allowed_for("http://127.0.0.1:9/latest"));
}

#[test]
fn sha256_is_computed_parsed_and_verified() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let name = "meccha-0.9.0-x86_64-unknown-linux-gnu.tar.gz";
    // sha256sum, binary-mode sha256sum, shasum with a path, a bare digest,
    // uppercase hex, and a multi-file list.
    assert_eq!(parse_sha256_file(&format!("{abc}  {name}\n"), name).as_deref(), Some(abc));
    assert_eq!(parse_sha256_file(&format!("{abc} *{name}\n"), name).as_deref(), Some(abc));
    assert_eq!(parse_sha256_file(&format!("{abc}  dist/{name}\n"), name).as_deref(), Some(abc));
    assert_eq!(parse_sha256_file(&format!("{abc}\n"), name).as_deref(), Some(abc));
    assert_eq!(parse_sha256_file(&abc.to_uppercase(), name).as_deref(), Some(abc));
    let other = "0".repeat(64);
    assert_eq!(parse_sha256_file(&format!("{other}  other.zip\n{abc}  {name}\n"), name).as_deref(), Some(abc));
    assert_eq!(parse_sha256_file(&format!("{other}  other.zip\n"), name), None, "a digest for another file");
    assert_eq!(parse_sha256_file("not a checksum", name), None);
    assert_eq!(parse_digest_field(&format!("sha256:{abc}")).as_deref(), Some(abc));
    assert_eq!(parse_digest_field("md5:abc"), None);

    assert!(verify_sha256(b"abc", &[abc.to_string()], name).is_ok());
    assert!(verify_sha256(b"abc", &[abc.to_uppercase()], name).is_ok());
    let err = verify_sha256(b"abd", &[abc.to_string()], name).unwrap_err().to_string();
    assert!(err.contains("failed its SHA-256 check"), "{err}");
    assert!(verify_sha256(b"abc", &[abc.to_string(), other.clone()], name).is_err(), "every digest must match");
    let err = verify_sha256(b"abc", &[], name).unwrap_err().to_string();
    assert!(err.contains("refusing to install an unverified binary"), "{err}");
}

#[test]
fn binaries_come_out_of_every_archive_format() {
    let payload = b"#!/bin/sh\necho 'meccha 0.9.0'\n".repeat(3);
    let ours = tar_gz(&[("meccha-0.9.0-x/README.md", &b"readme"[..]), ("meccha-0.9.0-x/meccha", &payload[..])]);
    assert_eq!(extract_binary("a.tar.gz", &ours, "meccha").unwrap(), payload);
    assert_eq!(extract_binary("a.tgz", &ours, "meccha").unwrap(), payload);
    assert_eq!(extract_binary("a.tar.gz", &b64(PY_GNU_TGZ), "meccha").unwrap(), payload, "GNU long name");
    assert_eq!(extract_binary("a.tar.gz", &b64(PY_PAX_TGZ), "meccha").unwrap(), payload, "pax path");
    assert_eq!(
        extract_binary("a.zip", &b64(PY_ZIP), "meccha.exe").unwrap(),
        b"MZ fake windows binary\n".repeat(40),
        "deflated zip"
    );
    // A README is not the binary, and a missing binary is named.
    let err = extract_binary("a.tar.gz", &tar_gz(&[("x/README.md", &b"readme"[..])]), "meccha").unwrap_err();
    assert!(format!("{err:#}").contains("has no meccha"), "{err:#}");
    assert!(extract_binary("a.zip", &b64(PY_ZIP), "meccha").is_err(), "meccha.exe is not meccha");
    assert!(extract_binary("a.tar.gz", b"not gzip at all", "meccha").is_err());
    assert!(extract_binary("a.zip", b"PK nope", "meccha.exe").is_err());
    assert!(extract_binary("a.7z", &ours, "meccha").is_err());
    // A corrupt header is caught by its checksum, not read as an entry.
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(&ours[..]).read_to_end(&mut tar).unwrap();
    tar[10] ^= 0x55;
    assert!(format!("{:#}", extract_binary("a.tar", &tar, "meccha").unwrap_err()).contains("corrupt tar header"));
}

#[test]
fn sizes_and_waits_read_naturally() {
    assert_eq!(format_bytes(812), "812 B");
    assert_eq!(format_bytes(4_200), "4.2 KB");
    assert_eq!(format_bytes(8_412_345), "8.4 MB");
    assert_eq!(format_bytes(999_999_999), "1.0 GB");
    let limited = CheckError::RateLimited { reset: Some(Duration::from_secs(1380)) }.to_string();
    assert_eq!(limited, "GitHub API rate limit reached (resets in 23m); set GITHUB_TOKEN to lift it");
    assert_eq!(CheckError::Offline { host: "api.github.com".into() }.to_string(), "Can't reach api.github.com (offline?)");
}

// ── Mock release server ─────────────────────────────────────────────────

#[derive(Clone)]
struct Route {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn ok(body: impl Into<Vec<u8>>) -> Route {
    Route { status: 200, headers: Vec::new(), body: body.into() }
}

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    authorized: bool,
}

struct Mock {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Mock {
    fn paths(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(|s| s.path.clone()).collect()
    }
}

async fn bind() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (listener, base)
}

/// Serves fixed routes over HTTP/1.1 (one request per connection), recording
/// each request's path and whether it carried an Authorization header.
fn serve(listener: TcpListener, base: String, routes: HashMap<String, Route>) -> Mock {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let routes = Arc::new(routes);
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let routes = routes.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&head).to_string();
                let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
                let authorized = text.lines().any(|l| l.to_ascii_lowercase().starts_with("authorization:"));
                log.lock().unwrap().push(Seen { path: path.clone(), authorized });
                let route = routes.get(&path).cloned().unwrap_or(Route {
                    status: 404,
                    headers: Vec::new(),
                    body: b"{\"message\":\"Not Found\"}".to_vec(),
                });
                let mut reply = format!(
                    "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                    route.status,
                    route.body.len()
                );
                for (k, v) in &route.headers {
                    reply.push_str(&format!("{k}: {v}\r\n"));
                }
                reply.push_str("\r\n");
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.write_all(&route.body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Mock { base, seen }
}

/// One archive in a fake release.
struct Build<'a> {
    target: &'a str,
    binary: Vec<u8>,
    /// Publish a `.sha256` file (`Some(None)` = the right digest,
    /// `Some(Some(d))` = digest `d`).
    sidecar: Option<Option<String>>,
    /// Fill GitHub's `digest` field.
    digest_field: bool,
}

fn build(target: &str, binary: Vec<u8>) -> Build<'_> {
    Build { target, binary, sidecar: Some(None), digest_field: false }
}

/// A release `tag` with these builds at `{base}/repos/o/r/releases/latest`.
async fn release_server(tag: &str, builds: Vec<Build<'_>>) -> Mock {
    let (listener, base) = bind().await;
    let version = tag.trim_start_matches('v');
    let mut routes = HashMap::new();
    let mut assets = Vec::new();
    for b in builds {
        let name = format!("meccha-{version}-{}.tar.gz", b.target);
        let path = format!("meccha-{version}-{}/meccha", b.target);
        let archive = tar_gz(&[(path.as_str(), &b.binary[..])]);
        let digest = sha256_hex(&archive);
        let mut entry = json!({
            "name": name,
            "size": archive.len(),
            "browser_download_url": format!("{base}/dl/{name}"),
        });
        if b.digest_field {
            entry["digest"] = json!(format!("sha256:{digest}"));
        }
        assets.push(entry);
        routes.insert(format!("/dl/{name}"), ok(archive));
        if let Some(sidecar) = b.sidecar {
            let sum = format!("{}  {name}\n", sidecar.unwrap_or(digest));
            let sum_name = format!("{name}.sha256");
            assets.push(json!({"name": sum_name, "size": sum.len(), "browser_download_url": format!("{base}/dl/{sum_name}")}));
            routes.insert(format!("/dl/{sum_name}"), ok(sum));
        }
    }
    let body = json!({"tag_name": tag, "name": tag, "draft": false, "prerelease": false, "assets": assets});
    routes.insert("/repos/o/r/releases/latest".to_string(), ok(body.to_string()));
    serve(listener, base, routes)
}

fn script(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho \"meccha {version} (test build)\"\n").into_bytes()
}

#[cfg(unix)]
fn broken_script() -> Vec<u8> {
    b"#!/bin/sh\necho 'version GLIBC_2.39 not found' >&2\nexit 1\n".to_vec()
}

/// An installed "meccha" (a script reporting `version`) in a temp dir.
fn installed(version: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("meccha");
    std::fs::write(&path, script(version)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (dir, path)
}

fn request(mock: &Mock, current: &str, target: &str, installed: &Path) -> UpdateRequest {
    UpdateRequest {
        client: reqwest::Client::builder().no_proxy().build().unwrap(),
        releases_url: format!("{}/repos/o/r/releases/latest", mock.base),
        // A token is set, but the mock is not api.github.com: never sent.
        token: Some("test-token-not-for-this-host".to_string()),
        current_version: current.to_string(),
        target: target.to_string(),
        installed: installed.to_path_buf(),
    }
}

async fn run(req: &UpdateRequest) -> (Result<Outcome, UpdateError>, Vec<String>) {
    let mut events = Vec::new();
    let result = update_from_release(req, &mut |e| events.push(format!("{e:?}"))).await;
    (result, events)
}

#[cfg(unix)]
fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[tokio::test]
async fn already_latest_answers_without_downloading() {
    let mock = release_server("v0.9.0", vec![build(GNU, script("0.9.0"))]).await;
    let (_dir, path) = installed("0.9.0");
    let (result, events) = run(&request(&mock, "0.9.0", GNU, &path)).await;
    assert_eq!(result.unwrap(), Outcome::UpToDate { current: "0.9.0".into() });
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(mock.paths(), vec!["/repos/o/r/releases/latest"], "only the release metadata was read");
    assert!(mock.seen.lock().unwrap().iter().all(|s| !s.authorized), "the token stays off non-GitHub hosts");

    let (result, _) = run(&request(&mock, "0.10.0-dev", GNU, &path)).await;
    assert_eq!(result.unwrap(), Outcome::Ahead { current: "0.10.0-dev".into(), latest: "0.9.0".into() });
    assert_eq!(std::fs::read(&path).unwrap(), script("0.9.0"), "nothing was touched");
}

#[cfg(unix)]
#[tokio::test]
async fn a_newer_release_is_downloaded_verified_and_swapped_in() {
    let mock = release_server("v0.9.0", vec![build(MUSL, script("0.9.0")), build(GNU, script("0.9.0"))]).await;
    let (dir, path) = installed("0.8.0");
    let started = std::time::Instant::now();
    let (result, events) = run(&request(&mock, "0.8.0", GNU, &path)).await;
    let took = started.elapsed();
    let outcome = result.unwrap();
    assert_eq!(
        outcome,
        Outcome::Installed {
            from: "0.8.0".into(),
            to: "0.9.0".into(),
            asset: format!("meccha-0.9.0-{GNU}.tar.gz"),
            installed: path.clone(),
        }
    );
    assert_eq!(std::fs::read(&path).unwrap(), script("0.9.0"));
    assert_eq!(probe_version(&path).await.unwrap(), "0.9.0", "the swapped-in binary runs");
    assert_eq!(dir_entries(dir.path()), vec!["meccha"], "no staging file left behind");
    assert_eq!(
        mock.paths(),
        vec![
            "/repos/o/r/releases/latest".to_string(),
            format!("/dl/meccha-0.9.0-{GNU}.tar.gz.sha256"),
            format!("/dl/meccha-0.9.0-{GNU}.tar.gz"),
        ],
        "the exact-triple build is fetched, the musl one is not"
    );
    assert!(events[0].starts_with("Downloading"), "{events:?}");
    let last = events.last().unwrap();
    assert!(last.starts_with("Progress") && last.contains("done: ") && !events.iter().any(|e| e.starts_with("Fallback")));
    eprintln!("mock update took {took:?}");
    assert!(took < Duration::from_secs(5), "a local update takes moments, took {took:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn github_digest_field_alone_verifies_but_no_digest_is_refused() {
    let mut with_field = build(GNU, script("0.9.0"));
    with_field.sidecar = None;
    with_field.digest_field = true;
    let mock = release_server("v0.9.0", vec![with_field]).await;
    let (_dir, path) = installed("0.8.0");
    let (result, _) = run(&request(&mock, "0.8.0", GNU, &path)).await;
    assert!(matches!(result, Ok(Outcome::Installed { .. })), "{result:?}");

    let mut bare = build(GNU, script("0.9.0"));
    bare.sidecar = None;
    let mock = release_server("v0.9.0", vec![bare]).await;
    let (dir, path) = installed("0.8.0");
    let (result, _) = run(&request(&mock, "0.8.0", GNU, &path)).await;
    let err = result.unwrap_err().to_string();
    assert!(err.contains("no published SHA-256"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), script("0.8.0"));
    assert_eq!(dir_entries(dir.path()), vec!["meccha"]);
    assert!(!mock.paths().iter().any(|p| p.ends_with(".tar.gz")), "the archive was never fetched: {:?}", mock.paths());
}

#[cfg(unix)]
#[tokio::test]
async fn a_checksum_mismatch_installs_nothing() {
    let mut tampered = build(GNU, script("0.9.0"));
    tampered.sidecar = Some(Some("ab".repeat(32)));
    let mock = release_server("v0.9.0", vec![tampered]).await;
    let (dir, path) = installed("0.8.0");
    let (result, _) = run(&request(&mock, "0.8.0", GNU, &path)).await;
    let err = result.unwrap_err();
    assert!(matches!(err, UpdateError::Failed(_)));
    assert!(err.to_string().contains("failed its SHA-256 check"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), script("0.8.0"), "the installed binary is untouched");
    assert_eq!(dir_entries(dir.path()), vec!["meccha"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_build_that_does_not_run_here_falls_back_to_musl() {
    let mock = release_server("v0.9.0", vec![build(GNU, broken_script()), build(MUSL, script("0.9.0"))]).await;
    let (dir, path) = installed("0.8.0");
    let (result, events) = run(&request(&mock, "0.8.0", GNU, &path)).await;
    match result.unwrap() {
        Outcome::Installed { asset, to, .. } => {
            assert_eq!(asset, format!("meccha-0.9.0-{MUSL}.tar.gz"));
            assert_eq!(to, "0.9.0");
        }
        other => panic!("{other:?}"),
    }
    let fallbacks: Vec<&String> = events.iter().filter(|e| e.starts_with("Fallback")).collect();
    assert_eq!(fallbacks.len(), 1, "{events:?}");
    assert!(fallbacks[0].contains("GLIBC_2.39 not found"), "the reason is the binary's own error: {fallbacks:?}");
    assert_eq!(dir_entries(dir.path()), vec!["meccha"]);

    // With nothing left to fall back to, the failure names the cause.
    let mock = release_server("v0.9.0", vec![build(GNU, broken_script())]).await;
    let (_dir, path) = installed("0.8.0");
    let (result, events) = run(&request(&mock, "0.8.0", GNU, &path)).await;
    let err = result.unwrap_err().to_string();
    assert!(err.contains("does not run here") && err.contains("GLIBC_2.39"), "{err}");
    assert!(!events.iter().any(|e| e.starts_with("Fallback")), "{events:?}");
    assert_eq!(std::fs::read(&path).unwrap(), script("0.8.0"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_binary_reporting_another_version_is_refused() {
    let mock = release_server("v0.9.0", vec![build(GNU, script("0.8.5"))]).await;
    let (dir, path) = installed("0.8.0");
    let (result, _) = run(&request(&mock, "0.8.0", GNU, &path)).await;
    let err = result.unwrap_err().to_string();
    assert!(err.contains("contains meccha 0.8.5, not 0.9.0"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), script("0.8.0"));
    assert_eq!(dir_entries(dir.path()), vec!["meccha"]);
}

#[tokio::test]
async fn no_build_for_this_platform_lists_what_exists() {
    let mock = release_server("v0.9.0", vec![build(GNU, script("0.9.0"))]).await;
    let (_dir, path) = installed("0.8.0");
    let (result, _) = run(&request(&mock, "0.8.0", "riscv64gc-unknown-linux-gnu", &path)).await;
    match result.unwrap_err() {
        err @ UpdateError::NoAsset { .. } => {
            assert_eq!(err.to_string(), "No prebuilt meccha 0.9.0 for riscv64gc-unknown-linux-gnu");
            let UpdateError::NoAsset { available, .. } = err else { unreachable!() };
            assert_eq!(available, vec![format!("meccha-0.9.0-{GNU}")]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.paths().len(), 1, "nothing downloaded");
}

#[tokio::test]
async fn rate_limits_missing_releases_and_offline_are_explained() {
    let (listener, base) = bind().await;
    let reset = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 600;
    let mut routes = HashMap::new();
    routes.insert(
        "/limited".to_string(),
        Route {
            status: 403,
            headers: vec![
                ("x-ratelimit-remaining".into(), "0".into()),
                ("x-ratelimit-reset".into(), reset.to_string()),
            ],
            body: br#"{"message":"API rate limit exceeded"}"#.to_vec(),
        },
    );
    routes.insert("/too-many".to_string(), Route { status: 429, headers: Vec::new(), body: Vec::new() });
    routes.insert("/forbidden".to_string(), Route { status: 403, headers: Vec::new(), body: Vec::new() });
    routes.insert("/garbage".to_string(), ok("<html>captive portal</html>"));
    routes.insert("/bad-tag".to_string(), ok(r#"{"tag_name":"nightly","assets":[]}"#));
    let _mock = serve(listener, base.clone(), routes);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let check = |path: &str| {
        let url = format!("{base}{path}");
        let client = client.clone();
        async move { fetch_latest(&client, &url, None).await.unwrap_err() }
    };

    match check("/limited").await {
        CheckError::RateLimited { reset: Some(wait) } => {
            assert!(wait <= Duration::from_secs(600) && wait >= Duration::from_secs(590), "{wait:?}")
        }
        other => panic!("{other:?}"),
    }
    assert!(check("/limited").await.to_string().starts_with("GitHub API rate limit reached (resets in 10m)"));
    assert!(matches!(check("/too-many").await, CheckError::RateLimited { reset: None }));
    assert!(matches!(check("/forbidden").await, CheckError::Status(403)));
    assert!(matches!(check("/nowhere").await, CheckError::NoRelease));
    assert!(matches!(check("/garbage").await, CheckError::BadResponse(_)));
    assert!(matches!(check("/bad-tag").await, CheckError::BadResponse(_)));

    // A port with nothing listening: offline, named by host.
    let (closed, closed_base) = bind().await;
    drop(closed);
    let err = fetch_latest(&client, &format!("{closed_base}/latest"), None).await.unwrap_err();
    assert!(matches!(err, CheckError::Offline { .. }), "{err:?}");
    assert_eq!(err.to_string(), format!("Can't reach {} (offline?)", closed_base.trim_start_matches("http://")));
}

#[cfg(unix)]
#[tokio::test]
async fn staging_and_swap_replace_the_file_atomically() {
    let (dir, path) = installed("0.8.0");
    let staged = write_staged(&path, &script("0.9.0")).unwrap();
    assert!(staged.file_name().unwrap().to_string_lossy().starts_with(".meccha-update-"));
    assert_eq!(staged.parent(), path.parent(), "staged beside the target, on the same filesystem");
    assert_eq!(probe_version(&staged).await.unwrap(), "0.9.0");
    swap_in(&staged, &path).unwrap();
    assert_eq!(probe_version(&path).await.unwrap(), "0.9.0");
    assert_eq!(dir_entries(dir.path()), vec!["meccha"]);
    // A failed swap removes the staged file.
    let staged = write_staged(&path, b"x").unwrap();
    assert!(swap_in(&staged, &dir.path().join("missing-dir").join("meccha")).is_err());
    assert!(!staged.exists());
    assert_eq!(moved_aside_path(Path::new("/x/meccha.exe")), Path::new("/x/meccha.exe.old"));
    // A non-Meccha program fails the probe.
    let other = dir.path().join("other");
    std::fs::write(&other, b"#!/bin/sh\necho hello world\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(probe_version(&other).await.unwrap_err().to_string().contains("not Meccha's"));
}
