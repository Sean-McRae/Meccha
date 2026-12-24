//! Files kept for days: torn and damaged session logs, journals, ledgers,
//! mission records and configs; concurrent writers; a full disk (through
//! `durable::inject`); files written by older versions.

use super::Rng;
use crate::config::{load_app_config_at, save_app_config_at, update_app_config_at, AppConfigFile};
use crate::daemon::journal::{open_intents, Record};
use crate::durable::inject;
use crate::harness::{state_path, Mission, SessionState};
use crate::provider::{Block, Message};
use crate::sessions::{append_log_record, close_dangling_tool_calls, read_message_log, SessionRecord};
use serde_json::json;
use std::path::Path;

fn record(message: Message) -> SessionRecord {
    SessionRecord::Message { message, timestamp: "2026-12-23T00:00:00Z".into() }
}

fn call(id: &str) -> Message {
    Message::assistant_blocks(vec![
        Block::Text { text: format!("calling {id}") },
        Block::ToolUse { id: id.into(), name: "Bash".into(), input: json!({"command": "ls"}) },
    ])
}

fn result(id: &str) -> Message {
    Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: format!("out {id}"), is_error: false }])
}

/// The history can be sent: every call is answered by the next message,
/// and every result answers a call in the message before it, once.
fn assert_sendable(messages: &[Message], context: &str) {
    for (i, message) in messages.iter().enumerate() {
        let calls: Vec<&String> = message
            .content
            .iter()
            .filter_map(|b| match b {
                Block::ToolUse { id, .. } => Some(id),
                _ => None,
            })
            .collect();
        if message.role == "assistant" && !calls.is_empty() {
            let next = messages.get(i + 1).unwrap_or_else(|| panic!("{context}: calls at {i} have no answer"));
            assert_eq!(next.role, "user", "{context}: message after calls at {i}");
            for id in &calls {
                assert!(
                    next.content.iter().any(|b| matches!(b, Block::ToolResult { tool_use_id, .. } if tool_use_id == *id)),
                    "{context}: call {id} unanswered"
                );
            }
        }
        if message.role == "user" {
            let before: Vec<String> = i
                .checked_sub(1)
                .and_then(|p| messages.get(p))
                .filter(|p| p.role == "assistant")
                .map(|p| {
                    p.content
                        .iter()
                        .filter_map(|b| match b {
                            Block::ToolUse { id, .. } => Some(id.clone()),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut seen = Vec::new();
            for block in &message.content {
                if let Block::ToolResult { tool_use_id, .. } = block {
                    assert!(before.contains(tool_use_id), "{context}: result {tool_use_id} at {i} answers no call");
                    assert!(!seen.contains(tool_use_id), "{context}: second result for {tool_use_id}");
                    seen.push(tool_use_id.clone());
                }
            }
            assert!(!message.content.is_empty(), "{context}: empty message at {i}");
        }
    }
}

#[test]
fn a_record_torn_by_a_crash_does_not_swallow_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("transcript.jsonl");
    append_log_record(&log, &record(Message::user_text("first"))).unwrap();
    // The process died mid-write: half a record, no newline.
    let torn = serde_json::to_string(&record(call("t1"))).unwrap();
    let mut bytes = std::fs::read(&log).unwrap();
    bytes.extend_from_slice(&torn.as_bytes()[..torn.len() / 2]);
    std::fs::write(&log, bytes).unwrap();
    // The next run appends: that record must survive.
    append_log_record(&log, &record(Message::user_text("after the restart"))).unwrap();
    let messages = read_message_log(&log).unwrap();
    let texts: Vec<String> = messages.iter().map(|m| m.text()).collect();
    assert_eq!(texts, vec!["first", "after the restart"]);
}

#[test]
fn a_lost_call_line_never_leaves_results_that_no_provider_accepts() {
    // The assistant line with the calls was lost; its results survived.
    let mut messages = vec![Message::user_text("go"), result("lost"), call("c2"), result("c2"), result("c2")];
    close_dangling_tool_calls(&mut messages);
    assert_sendable(&messages, "lost call");
    assert!(messages.iter().any(|m| m.text().contains("out lost")), "what it said is kept as text");
}

#[test]
fn any_damage_to_a_session_log_still_loads_a_sendable_history() {
    // A long session: prompts, calls (some several at once), results, a
    // compaction snapshot. Then lines are dropped, duplicated, truncated
    // and corrupted at random.
    let mut lines: Vec<String> = Vec::new();
    let push = |lines: &mut Vec<String>, r: SessionRecord| lines.push(serde_json::to_string(&r).unwrap());
    for turn in 0..12 {
        push(&mut lines, record(Message::user_text(format!("prompt {turn} é🦀"))));
        let ids: Vec<String> = (0..(turn % 3) + 1).map(|k| format!("t{turn}_{k}")).collect();
        let calls = ids.iter().map(|id| Block::ToolUse { id: id.clone(), name: "Read".into(), input: json!({"file_path": id}) }).collect();
        push(&mut lines, record(Message::assistant_blocks(calls)));
        let results = ids.iter().map(|id| Block::ToolResult { tool_use_id: id.clone(), content: format!("out {id}"), is_error: false }).collect();
        push(&mut lines, record(Message::user_blocks(results)));
        push(&mut lines, record(Message::assistant_text(format!("done {turn}"))));
        if turn == 6 {
            push(&mut lines, SessionRecord::Snapshot { messages: vec![Message::user_text("summary of turns 0-6")] });
        }
    }
    let mut rng = Rng::new(3);
    let dir = tempfile::tempdir().unwrap();
    for round in 0..400 {
        let mut damaged: Vec<Vec<u8>> = lines.iter().map(|l| l.clone().into_bytes()).collect();
        for _ in 0..=rng.below(5) {
            let at = rng.below(damaged.len());
            match rng.below(5) {
                0 => {
                    damaged.remove(at);
                }
                1 => {
                    let copy = damaged[at].clone();
                    damaged.insert(at, copy);
                }
                2 => {
                    let keep = rng.below(damaged[at].len().max(1));
                    damaged[at].truncate(keep);
                }
                3 => {
                    let i = rng.below(damaged[at].len().max(1));
                    if let Some(b) = damaged[at].get_mut(i) {
                        *b = rng.next() as u8;
                    }
                }
                _ => damaged[at].insert(0, b'\xff'),
            }
            if damaged.is_empty() {
                break;
            }
        }
        let path = dir.path().join(format!("log-{round}.jsonl"));
        let mut bytes = damaged.join(&b'\n');
        if rng.chance(50) {
            bytes.push(b'\n');
        }
        std::fs::write(&path, bytes).unwrap();
        let messages = read_message_log(&path).unwrap();
        assert_sendable(&messages, &format!("round {round}"));
    }
}

#[test]
fn records_from_newer_and_older_versions_are_read_around() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("transcript.jsonl");
    let lines = [
        // An older version's message: no timestamp.
        r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"old"}]}}"#.to_string(),
        // A newer version's record type, and a message with extra fields.
        r#"{"type":"bookmark","at":3}"#.to_string(),
        r#"{"type":"message","timestamp":"x","future":true,"message":{"role":"assistant","content":[{"type":"text","text":"new"}]}}"#.to_string(),
    ];
    std::fs::write(&log, lines.join("\n")).unwrap();
    let texts: Vec<String> = read_message_log(&log).unwrap().iter().map(|m| m.text()).collect();
    assert!(texts.contains(&"new".to_string()), "{texts:?}");
}

// ── Journal ────────────────────────────────────────────────────────────────

#[test]
fn a_journal_torn_mid_record_still_knows_which_calls_started() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::daemon::journal::journal_path(dir.path());
    let intent = |id: &str| Record::Intent { call_id: id.into(), tool: "Bash".into(), args_hash: "h".into(), ts: "t".into() };
    let outcome = |id: &str| Record::Outcome { call_id: id.into(), is_error: false, ts: "t".into(), recovered: None };
    crate::daemon::append_jsonl_synced(&path, &intent("a")).unwrap();
    // Crash while writing a's outcome: half a line.
    {
        let _full = inject::fail_writes_under(dir.path());
        assert!(crate::daemon::append_jsonl_synced(&path, &outcome("a")).is_err());
    }
    // After the restart: b starts. Its intent must not be lost, or a
    // recovery would call it "never started" and run it a second time.
    crate::daemon::append_jsonl_synced(&path, &intent("b")).unwrap();
    // A stray invalid byte elsewhere costs that line only.
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"\xc3\n");
    std::fs::write(&path, bytes).unwrap();
    crate::daemon::append_jsonl_synced(&path, &intent("c")).unwrap();
    let records = crate::daemon::journal::read(dir.path());
    let open = open_intents(&records);
    let mut ids: Vec<&String> = open.keys().collect();
    ids.sort();
    assert_eq!(ids, vec!["a", "b", "c"]);
}

#[test]
fn a_damaged_record_never_replaces_its_good_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missions/m1.json");
    crate::daemon::write_durable(&path, br#"{"v": 1}"#).unwrap();
    crate::daemon::write_durable(&path, br#"{"v": 2}"#).unwrap();
    // The file is damaged (a bad disk, a crash in an older version).
    std::fs::write(&path, br#"{"v": 2, "trunc"#).unwrap();
    // The next save must not copy the damage over the good backup…
    crate::daemon::write_durable(&path, br#"{"v": 3}"#).unwrap();
    // …so when the file is damaged again, a good copy is still there.
    std::fs::write(&path, br#"{"v": "#).unwrap();
    let value: Option<serde_json::Value> = crate::daemon::read_durable(&path);
    assert_eq!(value, Some(json!({"v": 1})));
}

// ── Ledger (state.json) ────────────────────────────────────────────────────

fn ledger(goal: &str) -> SessionState {
    SessionState { mission: Some(Mission::new(goal)), next_task_id: 1, ..SessionState::default() }
}

#[test]
fn a_full_disk_while_saving_the_ledger_keeps_the_old_one_whole() {
    let dir = tempfile::tempdir().unwrap();
    ledger("first goal").save(dir.path()).unwrap();
    {
        let _full = inject::fail_writes_under(dir.path());
        assert!(ledger(&"second goal ".repeat(500)).save(dir.path()).is_err());
    }
    let (loaded, notice) = SessionState::load_reporting(dir.path());
    assert!(notice.is_none(), "{notice:?}");
    assert_eq!(loaded.mission.unwrap().goal, "first goal");
}

#[test]
fn a_ledger_with_an_invalid_byte_is_recovered_not_silently_emptied() {
    let dir = tempfile::tempdir().unwrap();
    ledger("ship the parser").save(dir.path()).unwrap();
    ledger("ship the parser v2").save(dir.path()).unwrap();
    // One damaged byte inside a string: not valid UTF-8 any more.
    let path = state_path(dir.path());
    let mut bytes = std::fs::read(&path).unwrap();
    let at = bytes.windows(4).position(|w| w == b"ship").unwrap();
    bytes[at] = 0xff;
    std::fs::write(&path, bytes).unwrap();
    let (loaded, notice) = SessionState::load_reporting(dir.path());
    assert!(notice.is_some_and(|n| n.contains("restored the previous good copy")));
    assert_eq!(loaded.mission.unwrap().goal, "ship the parser");
}

#[test]
fn concurrent_ledger_saves_always_leave_a_readable_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let writers: Vec<_> = (0..6)
        .map(|w| {
            let root = root.clone();
            std::thread::spawn(move || {
                for i in 0..40 {
                    ledger(&format!("writer {w} save {i} {}", "x".repeat(2000 * w))).save(&root).unwrap();
                    let (state, notice) = SessionState::load_reporting(&root);
                    assert!(notice.is_none(), "{notice:?}");
                    assert!(state.mission.is_some());
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
}

#[test]
fn a_damaged_sealed_check_file_does_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let sealed = crate::harness::sealed_dir(dir.path());
    std::fs::create_dir_all(&sealed).unwrap();
    std::fs::write(sealed.join("checks.json"), r#"[{"name":"a","command_hex":"aéa0"},{"name":"b","command_hex":"6c73"}]"#).unwrap();
    let checks = crate::harness::load_sealed(dir.path());
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].command, "ls");
}

// ── Config ─────────────────────────────────────────────────────────────────

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_config_that_does_not_parse_is_never_replaced_by_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    // The user is halfway through editing it by hand.
    let text = "{\"provider\": {\"base_url\": \"http://10.0.0.5:8000\", \"api_key\": \"secret\",";
    std::fs::write(&path, text).unwrap();
    let err = update_app_config_at(&path, |app| app.theme = Some("light".into())).unwrap_err();
    assert!(format!("{err:#}").contains("left unchanged"), "{err:#}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn concurrent_config_updates_lose_nothing_and_stay_private() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    save_app_config_at(&path, &AppConfigFile { fallback_model: Some("keep-me".into()), ..AppConfigFile::default() }).unwrap();
    assert_eq!(mode(&path), 0o600);
    let threads: Vec<_> = (0..2)
        .map(|t| {
            let path = path.clone();
            std::thread::spawn(move || {
                for i in 0..60 {
                    update_app_config_at(&path, |app| {
                        if t == 0 {
                            app.theme = Some(format!("theme-{i}"));
                        } else {
                            app.max_turns = Some(i);
                        }
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let app = load_app_config_at(&path).unwrap();
    assert_eq!(app.theme.as_deref(), Some("theme-59"));
    assert_eq!(app.max_turns, Some(59));
    assert_eq!(app.fallback_model.as_deref(), Some("keep-me"));
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn a_full_disk_while_saving_the_config_keeps_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    save_app_config_at(&path, &AppConfigFile { theme: Some("dark".into()), ..AppConfigFile::default() }).unwrap();
    {
        let _full = inject::fail_writes_under(dir.path());
        assert!(update_app_config_at(&path, |app| app.theme = Some("light".into())).is_err());
    }
    assert_eq!(load_app_config_at(&path).unwrap().theme.as_deref(), Some("dark"));
}
