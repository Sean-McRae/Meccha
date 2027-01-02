//! Proof of local authorship for Talk records.
//!
//! A record's authority (who wrote it, and so whether it can steer, answer,
//! approve, press or start a run) comes from proof that it was written on
//! this machine for this store, never from the file being there: a
//! repository can commit `.meccha/talk/talk.jsonl`, and a trusted one can
//! still pull a planted record in. Every line Meccha writes is
//! `{"seq":N,"mac":"<hex>","e":<event>}`, with an HMAC-SHA256 over the
//! store's location, the sequence number and the event's exact bytes,
//! keyed by a per-machine key in Meccha's config dir (`talk.key`, `0600`,
//! created on first use). The location binding makes a record copied
//! from another project fail; the MAC makes a record changed in place
//! fail; the sequence (strictly increasing among verified records) makes
//! a record copied again within the same store fail.
//!
//! The key never reaches a model: it is registered as a sealed secret
//! (shown as a stand-in in any output, never put back into a command,
//! refused on the way out), and the OS sandbox hides the file from
//! sandboxed commands.

use ring::hmac;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The key file in Meccha's config dir.
pub const KEY_FILE: &str = "talk.key";

/// Where this machine's key lives (tests use a private one per process,
/// so `cargo test` never writes the user's config dir).
pub fn key_path() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("meccha-talk-test-{}", std::process::id())).join(KEY_FILE);
    }
    crate::config::config_dir().join(KEY_FILE)
}

fn key() -> Option<&'static hmac::Key> {
    static KEY: OnceLock<Option<hmac::Key>> = OnceLock::new();
    KEY.get_or_init(|| {
        let path = key_path();
        let hex = load_or_create(&path)?;
        // Never shown to a model, never put back into a command.
        crate::security::secrets::register_sealed("MECCHA_TALK_KEY", &hex);
        let bytes = decode_hex(&hex)?;
        Some(hmac::Key::new(hmac::HMAC_SHA256, &bytes))
    })
    .as_ref()
}

/// Seal the key if this machine has one (startup; never creates it).
pub fn seal_existing() {
    if key_path().exists() {
        let _ = key();
    }
}

fn load_or_create(path: &Path) -> Option<String> {
    for _ in 0..50 {
        if let Ok(text) = std::fs::read_to_string(path) {
            let text = text.trim().to_string();
            if text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(text);
            }
            // Another process is writing it: read again shortly.
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }
        let dir = path.parent()?;
        std::fs::create_dir_all(dir).ok()?;
        let mut bytes = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes).ok()?;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut options = std::fs::OpenOptions::new();
        meccha_sys::fs::private(options.write(true).create_new(true));
        match options.open(path) {
            Ok(mut file) => {
                use std::io::Write as _;
                file.write_all(hex.as_bytes()).ok()?;
                file.sync_all().ok()?;
                crate::security::paths::make_private(path);
                return Some(hex);
            }
            // Created by another process first: read theirs.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect()
}

/// The store's location as signed into its records: the canonical path of
/// its folder (a moved repository's records stop verifying; see
/// [`super::Store::adopt`]).
pub fn binding(dir: &Path) -> String {
    // The settings of an incognito session are a copy: what the person agreed
    // to in the real ones holds there.
    let real = crate::incognito::from().filter(|_| dir == crate::config::config_dir());
    let dir = real.as_deref().unwrap_or(dir);
    meccha_sys::path::canonicalize(dir).unwrap_or_else(|_| crate::config::normalize_path(dir)).to_string_lossy().to_string()
}

fn message(binding: &str, seq: u64, event: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(binding.len() + event.len() + 32);
    m.extend_from_slice(b"meccha-talk-v1\0");
    m.extend_from_slice(binding.as_bytes());
    m.push(0);
    m.extend_from_slice(seq.to_string().as_bytes());
    m.push(0);
    m.extend_from_slice(event.as_bytes());
    m
}

/// A signed line for `event` (its JSON, exactly as written), or `None`
/// when this machine has no key (nothing is written unsigned).
pub fn sign_line(binding: &str, seq: u64, event: &str) -> Option<String> {
    let tag = hmac::sign(key()?, &message(binding, seq, event));
    let mac: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("{{\"seq\":{seq},\"mac\":\"{mac}\",\"e\":{event}}}"))
}

/// One line of the log, as read.
pub enum Line<'a> {
    /// Written by this version: its sequence, MAC and event text.
    Signed { seq: u64, mac: &'a str, event: &'a str },
    /// Written before records were signed (or by hand): a bare event.
    Bare(&'a str),
}

pub fn parse(line: &str) -> Line<'_> {
    let parsed = (|| {
        let rest = line.strip_prefix("{\"seq\":")?;
        let (seq, rest) = rest.split_once(',')?;
        let rest = rest.strip_prefix("\"mac\":\"")?;
        let (mac, rest) = rest.split_once('"')?;
        let event = rest.strip_prefix(",\"e\":")?.strip_suffix('}')?;
        Some(Line::Signed { seq: seq.parse().ok()?, mac, event })
    })();
    parsed.unwrap_or(Line::Bare(line))
}

/// Whether `mac` proves `event` was written on this machine for the store
/// at `binding` with sequence `seq` (constant-time).
/// A MAC over `text` for a record of kind `what` outside Talk (an approval
/// in the held queue), with the same key.
pub fn seal(what: &str, text: &str) -> Option<String> {
    let tag = hmac::sign(key()?, format!("meccha-{what}-v1\0{text}").as_bytes());
    Some(tag.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

pub fn sealed(what: &str, text: &str, mac: &str) -> bool {
    let (Some(key), Some(tag)) = (key(), decode_hex(mac)) else { return false };
    hmac::verify(key, format!("meccha-{what}-v1\0{text}").as_bytes(), &tag).is_ok()
}

pub fn verify(binding: &str, seq: u64, event: &str, mac: &str) -> bool {
    let (Some(key), Some(tag)) = (key(), decode_hex(mac)) else { return false };
    hmac::verify(key, &message(binding, seq, event), &tag).is_ok()
}
