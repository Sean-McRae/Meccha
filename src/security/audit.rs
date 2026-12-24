//! The audit log (U10): one append-only JSONL file a month under
//! `<config>/audit/`, readable by the user only, each record carrying the
//! SHA-256 of the one before it, so a record removed or edited later
//! breaks the chain (`meccha audit --verify`). It records security events,
//! not the conversation: trust decisions, egress asks and approvals, held
//! actions, canary trips, MCP pin changes, protected-path approvals,
//! refused daemon connections and bypass sessions.
//!
//! The canary token is a credential-shaped value only Meccha knows. It is
//! in every shell environment as `MECCHA_CANARY_TOKEN`; nothing legitimate
//! sends it anywhere, so the egress gate seeing it in a request means
//! injected content is collecting secrets.

use serde_json::{json, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

fn dir_cell() -> &'static Mutex<Option<PathBuf>> {
    static DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    DIR.get_or_init(|| Mutex::new(None))
}

/// Write the audit log to `dir` (real sessions; tests enable a temp dir).
pub fn enable(dir: &Path) {
    *dir_cell().lock().unwrap_or_else(|p| p.into_inner()) = Some(dir.to_path_buf());
}

fn month_file(dir: &Path) -> PathBuf {
    dir.join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m")))
}

/// The hash of the last record in `path` (empty when there is none).
fn last_hash(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else { return String::new() };
    text.lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .and_then(|v| v.get("hash").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

fn chain_hash(prev: &str, body: &Value) -> String {
    crate::evidence::sha256_hex(format!("{prev}\n{body}").as_bytes())
}

/// Append one event: `kind` (`egress-approved`, `canary`, …), the tool or
/// subject, its target, and a short detail. Secrets are redacted first.
pub fn record(kind: &str, subject: &str, target: &str, detail: &str) {
    let guard = dir_cell().lock().unwrap_or_else(|p| p.into_inner());
    let Some(dir) = guard.as_ref() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    super::paths::make_private(dir);
    let path = month_file(dir);
    // Each month's file starts its own chain from the last month's end.
    let prev = {
        let here = last_hash(&path);
        if here.is_empty() {
            latest_other(dir, &path).map(|p| last_hash(&p)).unwrap_or_default()
        } else {
            here
        }
    };
    let body = json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "kind": kind,
        "subject": super::secrets::redact_known(subject),
        "target": super::secrets::redact_known(target),
        "detail": super::secrets::redact_known(detail),
        "pid": std::process::id(),
        "prev": prev,
    });
    let hash = chain_hash(&prev, &body);
    let mut record = body;
    record["hash"] = Value::String(hash);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    if let Ok(mut file) = options.open(&path) {
        let _ = writeln!(file, "{record}");
        let _ = file.sync_data();
    }
}

fn latest_other(dir: &Path, except: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl") && p != except).collect();
    files.sort();
    files.pop()
}

/// The audit files in `dir`, oldest first.
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).map(|d| d.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect()).unwrap_or_default();
    files.sort();
    files
}

/// Check the chain across every file in `dir`: `Ok(records)` or the first
/// broken place.
pub fn verify(dir: &Path) -> Result<usize, String> {
    let mut prev = String::new();
    let mut count = 0;
    for file in files(dir) {
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        for (n, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let mut record: Value = serde_json::from_str(line).map_err(|_| format!("{} line {}: not JSON", file.display(), n + 1))?;
            let hash = record.get("hash").and_then(Value::as_str).unwrap_or("").to_string();
            let claimed_prev = record.get("prev").and_then(Value::as_str).unwrap_or("").to_string();
            if claimed_prev != prev {
                return Err(format!("{} line {}: the record before it was changed or removed", file.display(), n + 1));
            }
            if let Some(map) = record.as_object_mut() {
                map.remove("hash");
            }
            if chain_hash(&prev, &record) != hash {
                return Err(format!("{} line {}: this record was changed", file.display(), n + 1));
            }
            prev = hash;
            count += 1;
        }
    }
    Ok(count)
}

/// A record for a person: when it happened (their clock) and what.
pub fn line(record: &Value) -> (String, String) {
    let field = |k: &str| record.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let when = chrono::DateTime::parse_from_rfc3339(&field("ts"))
        .map(|t| t.with_timezone(&chrono::Local).format("%b %e %H:%M").to_string())
        .unwrap_or_default();
    let what: Vec<String> = [field("subject"), field("target"), field("detail")]
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    (when, format!("{} · {}", field("kind"), what.join(" · ")).trim_end_matches(" · ").to_string())
}

/// The last `n` records in `dir`, newest last.
pub fn recent(dir: &Path, n: usize) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for file in files(dir).into_iter().rev() {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let mut records: Vec<Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        records.append(&mut out);
        out = records;
        if out.len() >= n {
            break;
        }
    }
    let skip = out.len().saturating_sub(n);
    out.split_off(skip)
}

/// This user's canary token, made on first use and kept in `dir/canary`.
pub fn canary_token(dir: &Path) -> Option<String> {
    let path = dir.join("canary");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let token = text.trim().to_string();
        if token.starts_with("mcanary_") {
            return Some(token);
        }
    }
    std::fs::create_dir_all(dir).ok()?;
    super::paths::make_private(dir);
    let token = format!("mcanary_{}{}", uuid::Uuid::new_v4().simple(), &uuid::Uuid::new_v4().simple().to_string()[..8]);
    std::fs::write(&path, &token).ok()?;
    super::paths::make_private(&path);
    Some(token)
}

/// The canary for shell environments, when one is set up.
pub fn canary_value() -> Option<String> {
    super::secrets::list().into_iter().find(|s| s.canary).map(|s| s.value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_as_one_line_in_local_time() {
        let at = chrono::Utc::now();
        let (when, what) = line(&json!({"ts": at.to_rfc3339(), "kind": "held", "subject": "Bash", "target": "git\n push", "detail": ""}));
        assert_eq!(when, at.with_timezone(&chrono::Local).format("%b %e %H:%M").to_string());
        assert_eq!(what, "held · Bash · git push");
        assert_eq!(line(&json!({"kind": "started"})), (String::new(), "started".to_string()));
    }

    #[test]
    fn the_audit_log_is_hash_chained_private_and_tamper_evident() {
        let dir = tempfile::tempdir().unwrap();
        let path = month_file(dir.path());
        // Written directly so the test does not share the process-wide log.
        let write = |kind: &str| {
            let prev = last_hash(&path);
            let body = json!({"ts": "t", "kind": kind, "subject": "s", "target": "t", "detail": "d", "pid": 1, "prev": prev});
            let mut record = body.clone();
            record["hash"] = Value::String(chain_hash(&prev, &body));
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
            writeln!(file, "{record}").unwrap();
        };
        write("trust");
        write("egress-approved");
        write("canary");
        assert_eq!(verify(dir.path()), Ok(3));
        assert_eq!(recent(dir.path(), 2).len(), 2);
        // Editing a record breaks the chain.
        let text = std::fs::read_to_string(&path).unwrap().replace("egress-approved", "egress-denied");
        std::fs::write(&path, text).unwrap();
        assert!(verify(dir.path()).unwrap_err().contains("changed"));
        // The canary is made once and kept.
        let token = canary_token(dir.path()).unwrap();
        assert!(token.starts_with("mcanary_") && canary_token(dir.path()).unwrap() == token);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(dir.path().join("canary")).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
