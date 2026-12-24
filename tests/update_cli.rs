//! `meccha update` as a real process against a local mock release server:
//! a copy of the built binary (run through a `mech` symlink) checks, finds
//! itself current, then downloads, verifies and replaces itself, and explains
//! a rate limit or a missing platform build in one line. Never contacts
//! GitHub, and never touches the real install or config.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A one-file ustar archive, gzipped.
fn tar_gz(path: &str, data: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..path.len()].copy_from_slice(path.as_bytes());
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
    let mut tar = header.to_vec();
    tar.extend_from_slice(data);
    tar.resize(tar.len().div_ceil(512) * 512 + 1024, 0);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}

type Routes = HashMap<String, (u16, Vec<(String, String)>, Vec<u8>)>;

async fn serve(listener: TcpListener, routes: Routes) {
    let routes = Arc::new(routes);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let routes = routes.clone();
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
                let (status, headers, body) = routes.get(&path).cloned().unwrap_or((404, Vec::new(), Vec::new()));
                let mut reply = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                for (k, v) in headers {
                    reply.push_str(&format!("{k}: {v}\r\n"));
                }
                reply.push_str("\r\n");
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
}

/// A mock server publishing release `tag` with one archive per `(target,
/// binary)`, plus a rate-limited endpoint at `/limited`.
async fn release_server(tag: &str, builds: &[(&str, Vec<u8>)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let version = tag.trim_start_matches('v');
    let mut routes = Routes::new();
    let mut assets = Vec::new();
    for (target, binary) in builds {
        let name = format!("meccha-{version}-{target}.tar.gz");
        let archive = tar_gz(&format!("meccha-{version}-{target}/meccha"), binary);
        let sum = format!("{}  {name}\n", meccha::update::sha256_hex(&archive));
        assets.push(serde_json::json!({"name": name, "size": archive.len(), "browser_download_url": format!("{base}/dl/{name}")}));
        assets.push(serde_json::json!({"name": format!("{name}.sha256"), "size": sum.len(), "browser_download_url": format!("{base}/dl/{name}.sha256")}));
        routes.insert(format!("/dl/{name}"), (200, Vec::new(), archive));
        routes.insert(format!("/dl/{name}.sha256"), (200, Vec::new(), sum.into_bytes()));
    }
    let release = serde_json::json!({"tag_name": tag, "assets": assets});
    routes.insert("/latest".into(), (200, Vec::new(), release.to_string().into_bytes()));
    routes.insert(
        "/limited".into(),
        (403, vec![("x-ratelimit-remaining".into(), "0".into())], br#"{"message":"API rate limit exceeded"}"#.to_vec()),
    );
    serve(listener, routes).await;
    base
}

/// A copy of the built binary at `<dir>/meccha` with `<dir>/mech` linking to it.
fn install_copy(dir: &Path) -> (PathBuf, PathBuf) {
    let real = dir.join("meccha");
    std::fs::copy(env!("CARGO_BIN_EXE_meccha"), &real).unwrap();
    let mech = dir.join("mech");
    std::os::unix::fs::symlink(&real, &mech).unwrap();
    (real, mech)
}

async fn update(exe: &Path, url: &str, config: &Path) -> (i32, String, String, Duration) {
    let started = Instant::now();
    let out = tokio::process::Command::new(exe)
        .arg("update")
        .env("MECCHA_UPDATE_URL", url)
        .env("MECCHA_CONFIG_DIR", config)
        .env("NO_COLOR", "1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .output()
        .await
        .expect("run meccha update");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        started.elapsed(),
    )
}

/// Output with wrapping undone (status lines wrap to the terminal width).
/// Output with whitespace collapsed and the ` · ` separators dropped: a
/// status line wraps at its separators to the terminal's width, so the same
/// message reads either way.
fn flat(text: &str) -> String {
    text.split_whitespace().filter(|word| *word != "·").collect::<Vec<_>>().join(" ")
}

fn script(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho \"meccha {version}\"\n").into_bytes()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_checks_downloads_verifies_and_replaces_the_binary() {
    let current = env!("CARGO_PKG_VERSION");
    let target = meccha::update::TARGET;
    let dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let (real, mech) = install_copy(dir.path());

    // Current: says so, downloads nothing, changes nothing.
    let base = release_server(&format!("v{current}"), &[(target, script(current))]).await;
    let (code, stdout, stderr, took) = update(&mech, &format!("{base}/latest"), config.path()).await;
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert_eq!(flat(&stdout), format!("✓ meccha {current} is already the latest release"));
    eprintln!("already-latest check took {took:?}");

    // No build for this platform: one line, offering the source build.
    let base = release_server("v99.0.0", &[("riscv64gc-unknown-none-elf", script("99.0.0"))]).await;
    let (code, stdout, stderr, _) = update(&mech, &format!("{base}/latest"), config.path()).await;
    assert_eq!(code, 1);
    assert_eq!(stdout, "");
    assert_eq!(
        flat(&stderr),
        format!("✗ No prebuilt meccha 99.0.0 for {target} build from source with `meccha update --source`")
    );

    // Rate limited: one line, with the way out.
    let (code, _, stderr, _) = update(&mech, &format!("{base}/limited"), config.path()).await;
    assert_eq!(code, 1);
    let stderr = flat(&stderr);
    assert!(stderr.starts_with("✗ GitHub API rate limit reached"), "{stderr}");
    assert!(stderr.contains("rate limit") && stderr.contains("GITHUB_TOKEN") && stderr.contains("meccha update --source"), "{stderr}");

    // Offline: nothing listening.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = closed.local_addr().unwrap();
    drop(closed);
    let (code, _, stderr, _) = update(&mech, &format!("http://{addr}/latest"), config.path()).await;
    assert_eq!(code, 1);
    assert_eq!(flat(&stderr), format!("✗ Can't reach {addr} (offline?) build from source with `meccha update --source`"));
    assert!(std::fs::read(&real).unwrap().len() > 1_000_000, "still the real binary");

    // Newer: downloaded, verified, run, and swapped in through the symlink.
    let base = release_server("v99.0.0", &[(target, script("99.0.0"))]).await;
    let (code, stdout, stderr, took) = update(&mech, &format!("{base}/latest"), config.path()).await;
    assert_eq!(code, 0, "{stdout}{stderr}");
    let line = flat(stdout.lines().skip_while(|l| !l.contains('✓')).collect::<Vec<_>>().join(" ").as_str());
    assert!(line.starts_with(&format!("✓ Updated meccha {current} → 99.0.0 (downloaded in ")), "{stdout}");
    assert!(stdout.contains(&format!("Downloading meccha-99.0.0-{target}.tar.gz")), "{stdout}");
    assert_eq!(std::fs::read(&real).unwrap(), script("99.0.0"), "the real file was replaced");
    assert!(std::fs::symlink_metadata(&mech).unwrap().file_type().is_symlink(), "mech is still a link");
    let mut left: Vec<String> =
        std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec!["meccha", "mech"], "no staging file left behind");
    eprintln!("update via mock took {took:?}: {line}");
    assert!(took < Duration::from_secs(10), "took {took:?}");
}
