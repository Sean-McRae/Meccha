//! Known-good oracles named at charter time.
//!
//! Many tasks have a free oracle: the pre-change program (refactors,
//! speed-ups), an external reference tool, golden output files. When a
//! mission has a charter, the agent is asked once to name its oracles
//! (GoalUpdate `oracles`, possibly empty), in three kinds:
//!
//! - **differential**: the same command on the pre-mission code (a
//!   baseline worktree, built once) and on the current tree; outputs must
//!   match after normalizing timestamps, durations, addresses and paths;
//! - **reference**: an external tool's verdict (exit 0 passes);
//! - **golden**: the command's output must match a file.
//!
//! The harness validates each one by running it when it is named, and runs
//! the valid ones itself at every audit, as checks. To make one sealed, the
//! user adds it with `/mission seal <command>`.

use super::{clip, now_iso};
use crate::harness::{CheckRun, Mission};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OracleKind {
    #[default]
    Differential,
    Reference,
    Golden,
}

impl OracleKind {
    pub fn parse(raw: &str) -> Option<OracleKind> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "differential" | "diff" | "baseline" | "old-vs-new" => Some(OracleKind::Differential),
            "reference" | "ref" | "external" => Some(OracleKind::Reference),
            "golden" | "golden-file" | "snapshot" => Some(OracleKind::Golden),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            OracleKind::Differential => "differential",
            OracleKind::Reference => "reference",
            OracleKind::Golden => "golden",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OracleSpec {
    pub id: String,
    pub kind: OracleKind,
    pub command: String,
    /// The golden file (golden oracles), relative to the workspace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub golden: String,
    /// unvalidated, valid, invalid.
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub at: String,
}

impl OracleSpec {
    pub fn label(&self) -> String {
        format!("oracle {} ({})", self.id, self.kind.label())
    }
}

/// Read GoalUpdate `oracles`: `[{"kind": "differential", "command": "…"},
/// {"kind": "golden", "command": "…", "golden": "tests/golden/out.txt"}]`,
/// or `[]` for "none here". Replaces the list.
pub fn apply(mission: &mut Mission, input: &Value) -> Result<Option<String>> {
    let Some(value) = input.get("oracles").filter(|v| !v.is_null()) else { return Ok(None) };
    let array = value.as_array().ok_or_else(|| anyhow!("'oracles' must be an array of {{\"kind\": \"differential|reference|golden\", \"command\": \"…\", \"golden\": \"<file>\"}} (or [] when there is none)"))?;
    let mut next = Vec::new();
    for (i, item) in array.iter().enumerate() {
        let field = |k: &str| item.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let kind = OracleKind::parse(&field("kind")).ok_or_else(|| anyhow!("oracles[{i}] needs a kind: differential, reference or golden"))?;
        let command = field("command");
        if command.is_empty() {
            bail!("oracles[{i}] needs a command");
        }
        let golden = field("golden");
        if kind == OracleKind::Golden && golden.is_empty() {
            bail!("oracles[{i}] is golden: name the file its output must match in 'golden'");
        }
        let existing = mission.autonomy.oracles.iter().find(|o| o.command == command && o.kind == kind && o.golden == golden).cloned();
        next.push(existing.unwrap_or(OracleSpec { id: String::new(), kind, command, golden, status: "unvalidated".into(), note: String::new(), at: String::new() }));
    }
    for (i, o) in next.iter_mut().enumerate() {
        o.id = format!("O{}", i + 1);
    }
    let summary = if next.is_empty() {
        "no known-good oracle for this mission".to_string()
    } else {
        format!("{} oracle(s): {}", next.len(), next.iter().map(|o| format!("{} {} `{}`", o.id, o.kind.label(), clip(&o.command, 60))).collect::<Vec<_>>().join("; "))
    };
    mission.autonomy.oracles = next;
    mission.autonomy.oracles_declared = true;
    mission.ext.record("oracles", "agent", &summary);
    Ok(Some(format!("{summary} (Meccha validates each by running it)")))
}

/// Turn-context lines: the one-time ask at charter time, then the oracles.
pub fn prompt_lines(mission: &Mission) -> String {
    let mut out = String::new();
    if mission.ext.charter.is_some() && !mission.autonomy.oracles_declared {
        out.push_str("Known-good oracles: name any you have with GoalUpdate `oracles` (once; [] if none): differential (the pre-mission code vs now on the same command; Meccha builds the old code itself), reference (an external tool that judges the output) or golden (output must match a file). Meccha validates each by running it and runs the valid ones at the audit.\n");
    }
    for o in &mission.autonomy.oracles {
        out.push_str(&format!("- {} `{}`{} · {}{}\n", o.label(), clip(&o.command, 100), if o.golden.is_empty() { String::new() } else { format!(" vs {}", o.golden) }, o.status, if o.note.is_empty() { String::new() } else { format!(": {}", clip(&o.note, 120)) }));
    }
    out
}

/// Remove what varies between two runs of the same program: timestamps,
/// durations, addresses, the two trees' paths, trailing whitespace.
pub fn normalize(text: &str, roots: &[&Path]) -> String {
    use std::sync::OnceLock;
    static PATTERNS: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            (r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:?\d{2})?", "<time>"),
            (r"\b\d{1,2}:\d{2}:\d{2}(\.\d+)?\b", "<time>"),
            (r"\b\d+(\.\d+)?\s?(ns|us|µs|ms|s|sec|secs|seconds)\b", "<dur>"),
            (r"0x[0-9a-fA-F]{6,}", "<addr>"),
        ]
        .into_iter()
        .filter_map(|(p, r)| regex::Regex::new(p).ok().map(|re| (re, r)))
        .collect()
    });
    let mut out = text.to_string();
    for root in roots {
        let r = root.to_string_lossy();
        if !r.is_empty() {
            out = out.replace(r.as_ref(), "<root>");
        }
    }
    for (re, with) in patterns {
        out = re.replace_all(&out, *with).to_string();
    }
    out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim_end().to_string()
}

/// Run `command` in `dir` and capture its exit code and whole output
/// (stdout then stderr, capped at 1 MiB).
pub async fn capture(dir: &Path, command: &str, timeout_secs: u64) -> (Option<i32>, String) {
    use std::process::Stdio;
    let mut cmd = tokio::process::Command::new("bash");
    cmd.arg("-lc").arg(command).current_dir(dir).env("MECCHA", "1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let Ok(child) = cmd.spawn() else { return (None, "could not start".into()) };
    let pid = child.id();
    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).to_string();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            if text.len() > 1 << 20 {
                let mut cut = 1 << 20;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
            }
            (out.status.code(), text)
        }
        Ok(Err(err)) => (None, format!("failed while running: {err}")),
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = pid {
                // SAFETY: signals the process group this call created.
                unsafe {
                    libc::killpg(pid as i32, libc::SIGKILL);
                }
            }
            (None, format!("timed out after {timeout_secs}s"))
        }
    }
}

/// The first line where two outputs differ, for the report.
fn first_difference(a: &str, b: &str) -> String {
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    for i in 0..la.len().max(lb.len()) {
        let (x, y) = (la.get(i).copied().unwrap_or("<end>"), lb.get(i).copied().unwrap_or("<end>"));
        if x != y {
            return format!("line {}: before {:?} · now {:?}", i + 1, clip(x, 100), clip(y, 100));
        }
    }
    String::new()
}

/// Run one oracle: (passed, ran, note). `ran` is false when it could not
/// run at all (the oracle is invalid).
pub async fn run(cwd: &Path, session_dir: &Path, base: &str, oracle: &OracleSpec, timeout_secs: u64) -> (bool, bool, String) {
    match oracle.kind {
        OracleKind::Reference => {
            let (code, out) = capture(cwd, &oracle.command, timeout_secs).await;
            (code == Some(0), code.is_some(), crate::evidence::tail_excerpt(&out, 300))
        }
        OracleKind::Golden => {
            let path = crate::evidence::resolve_path(cwd, &oracle.golden);
            let Ok(expected) = std::fs::read_to_string(&path) else {
                return (false, false, format!("golden file {} is missing", oracle.golden));
            };
            let (code, out) = capture(cwd, &oracle.command, timeout_secs).await;
            if code.is_none() {
                return (false, false, clip(&out, 200));
            }
            let (got, want) = (normalize(&out, &[cwd]), normalize(&expected, &[cwd]));
            if got == want {
                (true, true, String::new())
            } else {
                (false, true, first_difference(&want, &got))
            }
        }
        OracleKind::Differential => {
            let baseline = match super::proof::ensure_baseline(cwd, session_dir, base) {
                Ok(p) => p,
                Err(err) => return (false, false, format!("the pre-mission code could not be checked out: {err:#}")),
            };
            let root = super::git(cwd, &["rev-parse", "--show-toplevel"]).map(std::path::PathBuf::from).unwrap_or_else(|| cwd.to_path_buf());
            let sub_dir = cwd.strip_prefix(&root).unwrap_or(Path::new(""));
            let old_dir = baseline.join(sub_dir);
            let old_cmd = oracle.command.replace(cwd.to_string_lossy().as_ref(), old_dir.to_string_lossy().as_ref());
            let (old_code, old_out) = capture(&old_dir, &old_cmd, timeout_secs).await;
            let (new_code, new_out) = capture(cwd, &oracle.command, timeout_secs).await;
            if old_code.is_none() || new_code.is_none() {
                return (false, false, format!("could not run on {}", if old_code.is_none() { "the pre-mission code" } else { "the current tree" }));
            }
            let roots = [cwd, old_dir.as_path(), root.as_path(), baseline.as_path()];
            let (a, b) = (normalize(&old_out, &roots), normalize(&new_out, &roots));
            if old_code != new_code {
                return (false, true, format!("exit {} before, {} now", old_code.unwrap_or(-1), new_code.unwrap_or(-1)));
            }
            if a == b {
                (true, true, String::new())
            } else {
                (false, true, first_difference(&a, &b))
            }
        }
    }
}

/// Validate a freshly named oracle by running it.
pub async fn validate(cwd: &Path, session_dir: &Path, base: &str, oracle: &mut OracleSpec, timeout_secs: u64) {
    let (passed, ran, note) = run(cwd, session_dir, base, oracle, timeout_secs).await;
    oracle.status = if ran { "valid".into() } else { "invalid".into() };
    oracle.at = now_iso();
    oracle.note = if !ran {
        note
    } else if passed {
        "ran; agrees now".into()
    } else {
        format!("ran; disagrees now: {}", clip(&note, 160))
    };
}

/// Run the valid oracles as audit checks.
pub async fn audit_runs(cwd: &Path, session_dir: &Path, base: &str, oracles: &[OracleSpec], timeout_secs: u64) -> Vec<CheckRun> {
    let mut out = Vec::new();
    for o in oracles.iter().filter(|o| o.status == "valid") {
        let (passed, ran, note) = run(cwd, session_dir, base, o, timeout_secs).await;
        out.push(CheckRun {
            label: o.label(),
            command: o.command.clone(),
            exit_code: Some(if passed { 0 } else { 1 }),
            passed,
            excerpt: note.clone(),
            at: now_iso(),
            sealed: false,
            skipped: if ran { String::new() } else { format!("could not run: {}", clip(&note, 160)) },
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oracles_are_named_once_with_a_kind_and_replace_the_list() {
        let mut m = Mission::new("Speed up the renderer");
        m.ext.charter = Some(Default::default());
        assert!(prompt_lines(&m).contains("Known-good oracles: name any"));
        let err = apply(&mut m, &serde_json::json!({"oracles": [{"kind": "magic", "command": "x"}]})).unwrap_err().to_string();
        assert!(err.contains("differential, reference or golden"), "{err}");
        assert!(apply(&mut m, &serde_json::json!({"oracles": [{"kind": "golden", "command": "x"}]})).is_err());
        let note = apply(&mut m, &serde_json::json!({"oracles": [{"kind": "differential", "command": "./render scene.txt"}, {"kind": "golden", "command": "./render a", "golden": "golden/a.txt"}]})).unwrap().unwrap();
        assert!(note.contains("2 oracle(s): O1 differential"), "{note}");
        let lines = prompt_lines(&m);
        assert!(!lines.contains("name any") && lines.contains("oracle O2 (golden) `./render a` vs golden/a.txt · unvalidated"), "{lines}");
        apply(&mut m, &serde_json::json!({"oracles": []})).unwrap();
        assert!(m.autonomy.oracles.is_empty() && m.autonomy.oracles_declared);
    }

    #[test]
    fn normalizing_drops_what_varies_between_runs() {
        let root = Path::new("/tmp/work-123");
        let a = normalize("built in 1.25s at 2026-12-23T10:00:01Z\nptr 0x7ffde4a1b2c0 /tmp/work-123/out  \n", &[root]);
        let b = normalize("built in 980ms at 2026-12-24T11:30:00Z\nptr 0x7ffde4ffffff <root>/out\n", &[]);
        assert_eq!(a, b);
        assert_ne!(normalize("total 41", &[]), normalize("total 42", &[]));
    }

    #[tokio::test]
    async fn a_differential_oracle_compares_the_old_and_new_program() {
        let repo = super::super::proof::tests::repo_with(&[("sum.sh", "echo $(( $1 + $2 ))\n")]);
        let cwd = repo.path();
        let base = super::super::git(cwd, &["rev-parse", "HEAD"]).unwrap();
        let session = tempfile::tempdir().unwrap();
        let mut o = OracleSpec { id: "O1".into(), kind: OracleKind::Differential, command: "bash sum.sh 2 3; echo took 12ms".into(), status: "unvalidated".into(), ..Default::default() };
        // A behaviour-preserving rewrite agrees.
        std::fs::write(cwd.join("sum.sh"), "a=$1; b=$2; echo $((a+b))\n").unwrap();
        validate(cwd, session.path(), &base, &mut o, 30).await;
        assert_eq!((o.status.as_str(), o.note.as_str()), ("valid", "ran; agrees now"));
        // A regression is caught.
        std::fs::write(cwd.join("sum.sh"), "echo $(( $1 * $2 ))\n").unwrap();
        let runs = audit_runs(cwd, session.path(), &base, &[o.clone()], 30).await;
        assert!(!runs[0].passed && runs[0].excerpt.contains("before \"5\" · now \"6\""), "{:?}", runs[0]);
        // Golden and reference oracles.
        std::fs::write(cwd.join("want.txt"), "6\n").unwrap();
        let g = OracleSpec { id: "O2".into(), kind: OracleKind::Golden, command: "bash sum.sh 2 3".into(), golden: "want.txt".into(), status: "valid".into(), ..Default::default() };
        let r = OracleSpec { id: "O3".into(), kind: OracleKind::Reference, command: "test $(bash sum.sh 2 3) -gt 5".into(), status: "valid".into(), ..Default::default() };
        let runs = audit_runs(cwd, session.path(), &base, &[g, r], 30).await;
        assert!(runs.iter().all(|r| r.passed), "{runs:?}");
        let mut missing = OracleSpec { id: "O4".into(), kind: OracleKind::Golden, command: "true".into(), golden: "nope.txt".into(), ..Default::default() };
        validate(cwd, session.path(), &base, &mut missing, 30).await;
        assert_eq!(missing.status, "invalid");
        super::super::proof::remove_baseline(cwd, session.path());
    }
}
